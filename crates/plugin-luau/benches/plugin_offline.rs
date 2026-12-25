use criterion::{Criterion, criterion_group, criterion_main};
use rigpanel_plugin_api::{CapabilityId, Setting, Value};
use rigpanel_plugin_luau::{
    DEVICE_BUDGET, LuauControl, MockExchange, MockHidTransport,
    diagnostics::{DiagnosticCollector, LogLevel},
};
use rigpanel_plugin_package::loader::{self, PackageFormat};
use std::{
    fs::File,
    hint::black_box,
    io::Write,
    path::{Path, PathBuf},
    time::Instant,
};
use zip::{CompressionMethod, write::SimpleFileOptions};

fn pseudo_random_bytes(seed: u64, len: usize) -> Vec<u8> {
    let mut state = seed.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut out = Vec::with_capacity(len);
    for _ in 0..len {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        out.push((state >> 24) as u8);
    }
    out
}

fn compressible_bytes(seed: u64, len: usize) -> Vec<u8> {
    let mut out = vec![0u8; len];
    let marker = (seed as u8).wrapping_mul(31);
    for (i, byte) in out.iter_mut().enumerate() {
        *byte = marker.wrapping_add((i % 64) as u8);
    }
    out
}

fn write_synthetic_rgp(path: &Path, index: usize, compressed: bool, asset_len: usize) {
    let id = format!("bench.synth-{index:02}");
    let vid = 0x1000 + index as u16;
    let manifest = format!(
        r#"schema_version = 2
grant_version = 1
version = "0.1.0"
plugin_id = "{id}"
device = "Bench Synthetic {index:02}"
short_name = "Bench{index:02}"
category = "dac_amp"
power_source = "wired_only"
device_image = "assets/device.webp"
capabilities = [
  {{ id = "device.firmware_version", type = "firmware_version", access = "read", readback = "exact" }},
]
[match]
vid = 0x{vid:04x}
pid = 0x0001
connection = "usb"
[hid]
interface = 0
usage_page = 0xff00
usage = 1
input_bytes = 64
output_bytes = 64
input_report_id = 1
output_report_id = 1
"#
    );
    let script = r#"return {
  read = function(_hid, _key)
    return "0.1", nil
  end,
  encode = function(_key, _value, _ctx)
    return rigpanel.err("unsupported_capability")
  end,
}
"#;
    let payload = if compressed {
        compressible_bytes(index as u64, asset_len)
    } else {
        pseudo_random_bytes(index as u64, asset_len)
    };
    let mut zip = zip::ZipWriter::new(File::create(path).expect("create synthetic rgp"));
    let text_opts = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    zip.start_file("manifest.toml", text_opts)
        .expect("start manifest");
    zip.write_all(manifest.as_bytes()).expect("write manifest");
    zip.start_file("plugin.luau", text_opts)
        .expect("start script");
    zip.write_all(script.as_bytes()).expect("write script");
    let asset_opts = SimpleFileOptions::default().compression_method(if compressed {
        CompressionMethod::Deflated
    } else {
        CompressionMethod::Stored
    });
    zip.start_file("assets/device.webp", asset_opts)
        .expect("start asset");
    zip.write_all(&payload).expect("write asset");
    zip.finish().expect("finish zip");
}

fn build_synthetic_dir() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("create bench tempdir");
    let mut single_path = PathBuf::new();
    for i in 0..16 {
        let path = dir.path().join(format!("bench.synth-{i:02}.rgp"));
        let compressed = i % 2 == 1;
        // 512 KiB..=1024 KiB asset payload per package.
        let asset_len = if compressed {
            768 * 1024 + (i % 4) * 64 * 1024
        } else {
            512 * 1024 + (i % 4) * 128 * 1024
        };
        write_synthetic_rgp(&path, i, compressed, asset_len);
        if i == 0 {
            single_path = path;
        }
    }
    (dir, single_path)
}

fn demo_volume_exchanges() -> Vec<MockExchange> {
    let mut before = vec![0u8; 64];
    before[..5].copy_from_slice(&[0x4b, 0x80, 0x85, 0x02, 20]);
    let mut fw = vec![0u8; 64];
    fw[..7].copy_from_slice(&[0x4b, 0x80, 0x0c, 0x00, b'0', b'.', b'5']);
    let mut after = vec![0u8; 64];
    after[..5].copy_from_slice(&[0x4b, 0x80, 0x85, 0x02, 25]);
    vec![
        MockExchange::Query {
            request: vec![0x4b, 0x80, 0x85],
            replies: vec![before],
        },
        MockExchange::Query {
            request: vec![0x4b, 0x80, 0x0c],
            replies: vec![fw],
        },
        MockExchange::Send {
            request: vec![0x4b, 0x01, 0x85, 0x01, 25],
        },
        MockExchange::Query {
            request: vec![0x4b, 0x80, 0x85],
            replies: vec![after],
        },
    ]
}

fn bench_plugin_offline(c: &mut Criterion) {
    let (dir, single_rgp) = build_synthetic_dir();
    let demo_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins/examples/pureaural-demo.rgp.luau");
    let demo_bytes = std::fs::read(&demo_path).expect("read pureaural demo");
    let demo_package =
        loader::parse(PackageFormat::SingleFile, &demo_bytes).expect("parse pureaural demo");
    let exchanges = demo_volume_exchanges();

    let mut group = c.benchmark_group("plugin_offline");
    group.sample_size(20);

    group.bench_function("scan_16_synthetic_rgp", |b| {
        b.iter(|| {
            let scan = loader::scan(black_box(dir.path())).expect("scan 16 packages");
            assert_eq!(scan.packages.len(), 16);
            black_box(scan);
        });
    });

    group.bench_function("scan_16_synthetic_rgp_control_plane", |b| {
        b.iter(|| {
            let scan =
                loader::scan_control_plane(black_box(dir.path())).expect("scan 16 control plane");
            assert_eq!(scan.packages.len(), 16);
            assert!(scan.packages.iter().all(|p| !p.assets_loaded()));
            black_box(scan);
        });
    });

    let index = loader::PackageIndex::from_scan(
        loader::scan_control_plane(dir.path()).expect("build 16-package index"),
    );
    assert_eq!(index.len(), 16);
    group.bench_function("cached_index_lookup_for_id_16_rgp", |b| {
        b.iter(|| {
            let pkg = index
                .find(black_box("bench.synth-09"))
                .expect("cache hit for bench.synth-09");
            black_box(pkg.content_sha256());
        });
    });

    group.bench_function("load_single_rgp_and_hash", |b| {
        b.iter(|| {
            let pkg = loader::load(black_box(&single_rgp)).expect("load single rgp");
            black_box(pkg.content_sha256().len());
            black_box(pkg);
        });
    });

    group.bench_function("rgp0_mock_hid_roundtrip", |b| {
        b.iter(|| {
            let deadline = Instant::now() + DEVICE_BUDGET;
            let diagnostics = DiagnosticCollector::new(LogLevel::Error, false);
            let transport = MockHidTransport::new([1; 8], exchanges.clone());
            let mut control = LuauControl::new_offline(
                black_box(&demo_package),
                transport,
                deadline,
                diagnostics,
            )
            .expect("init offline control");
            let before = control
                .read_value(CapabilityId::AudioDeviceVolume)
                .expect("read volume");
            assert_eq!(before, Value::Integer(20));
            let before = Setting::DeviceVolume(20);
            let desired = Setting::DeviceVolume(25);
            use rigpanel_plugin_api::DeviceControl;
            control
                .check_write_encoding(&before)
                .expect("encode before");
            control
                .check_write_encoding(&desired)
                .expect("encode desired");
            control.prepare_write(&before).expect("prepare before");
            control.prepare_write(&desired).expect("prepare desired");
            control.write(&desired).expect("write desired");
            let observed = control
                .read_after_write(CapabilityId::AudioDeviceVolume)
                .expect("readback");
            assert_eq!(observed, desired);
            assert!(control.into_transport().is_complete());
        });
    });

    group.finish();
}

criterion_group!(benches, bench_plugin_offline);
criterion_main!(benches);
