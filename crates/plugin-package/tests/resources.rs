use rigpanel_plugin_package::loader::{
    Package, PackageFormat, ResourceError, ResourcePreflightError, parse,
};
use serde_json::json;
use std::{
    alloc::{GlobalAlloc, Layout, System},
    cell::Cell,
    io::{Cursor, Write},
    time::{Duration, Instant},
};
use zip::{ZipWriter, write::SimpleFileOptions};

const MIB: usize = 1024 * 1024;
const RGBA8_FRAME_BYTES: usize = 8 * MIB;

#[derive(Clone, Copy, Default)]
struct Allocations {
    frame: isize,
    scratch: isize,
    peak_frame: isize,
    peak_scratch: isize,
}

thread_local! {
    // Each test uses its own thread. The system allocator calls this with no
    // allocations of its own, and tracking is disabled outside the measured call.
    static ALLOCATIONS: Cell<Option<Allocations>> = const { Cell::new(None) };
}

struct TrackingAllocator;

fn record(bytes: usize, change: isize) {
    let _ = ALLOCATIONS.try_with(|state| {
        let Some(mut measured) = state.get() else {
            return;
        };
        if bytes == RGBA8_FRAME_BYTES {
            measured.frame += change;
            measured.peak_frame = measured.peak_frame.max(measured.frame);
        } else {
            measured.scratch += change * bytes as isize;
            measured.peak_scratch = measured.peak_scratch.max(measured.scratch);
        }
        state.set(Some(measured));
    });
}

// SAFETY: The test allocator forwards layouts and pointers unchanged to System.
unsafe impl GlobalAlloc for TrackingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: GlobalAlloc gives us a valid layout.
        let ptr = unsafe { System.alloc(layout) };
        if !ptr.is_null() {
            record(layout.size(), 1);
        }
        ptr
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        // SAFETY: GlobalAlloc gives us a valid layout.
        let ptr = unsafe { System.alloc_zeroed(layout) };
        if !ptr.is_null() {
            record(layout.size(), 1);
        }
        ptr
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        record(layout.size(), -1);
        // SAFETY: The pointer still belongs to System and matches the layout.
        unsafe { System.dealloc(ptr, layout) };
    }
}

#[global_allocator]
static ALLOCATOR: TrackingAllocator = TrackingAllocator;

fn measure_preflight(package: &Package) -> (Result<(), ResourcePreflightError>, Allocations) {
    ALLOCATIONS.with(|state| state.set(Some(Allocations::default())));
    let result = preflight(package);
    let memory = ALLOCATIONS.with(|state| state.replace(None).unwrap());
    (result, memory)
}

fn preflight(package: &Package) -> Result<(), ResourcePreflightError> {
    package.preflight_resources(Instant::now() + Duration::from_secs(5))
}

const MANIFEST: &str = r#"
schema_version = 2
version = "1.0.0"
grant_version = 1
plugin_id = "test.dac"
device = "Test DAC"
short_name = "DAC"
category = "dac_amp"
power_source = "wired_only"

[match]
vid = 0x1234
pid = 0x1122
connection = "usb"

[hid]
interface = 0
usage_page = 12
usage = 1
input_bytes = 64
output_bytes = 64
input_report_id = 1
output_report_id = 1

[[capabilities]]
id = "device.firmware_version"
type = "firmware_version"
access = "read"
readback = "exact"
"#;

const PNG: &str = concat!(
    "89504e470d0a1a0a0000000d4948445200000002000000030806000000b9eade81",
    "0000001549444154789c63940eb9b58f818181810944a0300030e0020d18ba0a7a",
    "0000000049454e44ae426082",
);
// Valid PNG chunk layout and CRC, but an invalid deflate block inside IDAT.
const DAMAGED_PNG: &str = concat!(
    "89504e470d0a1a0a0000000d4948445200000002000000030806000000b9eade81",
    "0000000549444154789c07000100f08ac8",
    "0000000049454e44ae426082",
);
// The stream produces all three rows, but its mandatory Adler-32 trailer is missing.
const TRUNCATED_PNG_STREAM: &str = concat!(
    "89504e470d0a1a0a0000000d4948445200000002000000030806000000b9eade81",
    "0000001149444154789c63940eb9b58f818181810944a0300061dfb2e0",
    "0000000049454e44ae426082",
);
const ADAM7_PNG: &str = concat!(
    "89504e470d0a1a0a0000000d49484452000000050000000310060000017ca1292d0000003e49444154",
    "789c358c410d003008031b322148410a52e6bc035678704d380a1235b3ef86d8009c0a640cdbf884cb",
    "c8355d975c03b079f561779a045355f301c44227bb0597e4d90000000049454e44ae426082",
);
const ANIMATED_PNG: &str = concat!(
    "89504e470d0a1a0a0000000d4948445200000002000000030806000000b9eade81000000086163544c00",
    "00000200000000f38d93700000001a6663544c0000000000000002000000030000000000000000000300",
    "190000350f49a10000001549444154789c63940eb9fd9f818181810944a0300036cf024ff5d2ff510000",
    "001a6663544c0000000100000002000000030000000000000000000300140000a6a43026000000196664",
    "415400000002789c6314f7283fcec0c0c0c0042250180026d301a390efdf820000000049454e44ae426082",
);
const WEBP: &str = "524946461e000000574542505650384c110000002f018000100750aa6e54bbbe8188e87f0000";
const OPAQUE_WEBP: &str = concat!(
    "524946463c000000574542505650382030000000f001009d012a02000300014026",
    "25a00274ba01f80005f40000fef14daffdc1c7b071ec1c7ef5bffcc12bf20dca800000",
);
const ALPHA_WEBP: &str = concat!(
    "524946465e00000057454250565038580a00000010000000010000020000414c50480700000000bebebebebebe00",
    "5650382030000000f001009d012a0200030001402625a00274ba01f80005f40000fef14daffdc1c7b071ec",
    "1c7ef5bffcc12bf20dca800000",
);
// Valid RIFF and VP8L headers, no coded pixels after the VP8L header.
const DAMAGED_WEBP: &str = "5249464612000000574542505650384c050000002f0180001000";
const ANIMATED_WEBP: &str = concat!(
    "524946468800000057454250565038580a00000012000000010000020000414e494d06000000000000000000",
    "414e4d462a000000000000000000010000020000780000025650384c110000002f018000000750aa6e74bbff",
    "8188e87f0000414e4d462a000000000000000000010000020000960000025650384c110000002f0180001007",
    "50a45ef4aec78188e87f0000",
);

fn from_hex(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|start| u8::from_str_radix(&hex[start..start + 2], 16).unwrap())
        .collect()
}

fn zip_package(manifest: &str, resource: (&str, &[u8])) -> Package {
    let mut zip = ZipWriter::new(Cursor::new(Vec::new()));
    for (name, data) in [
        ("manifest.toml", manifest.as_bytes()),
        ("plugin.luau", &b"return {}"[..]),
        resource,
    ] {
        zip.start_file(name, SimpleFileOptions::default()).unwrap();
        zip.write_all(data).unwrap();
    }
    let bytes = zip.finish().unwrap().into_inner();
    parse(PackageFormat::Zip, &bytes).expect("static loading accepts the same resource bytes")
}

fn image_package(extension: &str, bytes: &[u8]) -> Package {
    let path = format!("assets/device.{extension}");
    let manifest = format!("device_image = \"{path}\"\n{MANIFEST}");
    zip_package(&manifest, (&path, bytes))
}

#[test]
fn offline_preflight_decodes_png_pixels_before_accepting_declared_image() {
    for source in [PNG, ADAM7_PNG] {
        assert_eq!(preflight(&image_package("png", &from_hex(source))), Ok(()));
    }
    assert_eq!(
        preflight(&image_package("png", &from_hex(DAMAGED_PNG))),
        Err(ResourcePreflightError::ImageDecode)
    );
}

#[test]
fn offline_preflight_honors_the_shared_deadline_before_decoding() {
    let package = image_package("png", &from_hex(PNG));
    assert_eq!(
        package.preflight_resources(Instant::now()),
        Err(ResourcePreflightError::TimedOut)
    );
}

#[test]
fn offline_preflight_rejects_png_pixels_outside_their_palette() {
    // A single PLTE entry. Both streams have valid CRCs and differ only in
    // whether the pixel refers to that entry or one past the end.
    let valid = concat!(
        "89504e470d0a1a0a0000000d494844520000000100000001080300000028cb34bb",
        "00000003504c5445112233a2fcd3ab0000000a49444154789c636000000002000148afa471",
        "0000000049454e44ae426082",
    );
    let invalid = concat!(
        "89504e470d0a1a0a0000000d494844520000000100000001080300000028cb34bb",
        "00000003504c5445112233a2fcd3ab0000000a49444154789c63600400000300024bf5ddea",
        "0000000049454e44ae426082",
    );
    assert_eq!(preflight(&image_package("png", &from_hex(valid))), Ok(()));
    assert_eq!(
        preflight(&image_package("png", &from_hex(invalid))),
        Err(ResourcePreflightError::ImageDecode)
    );
}

#[test]
fn offline_preflight_checks_only_active_indices_in_packed_adam7_png() {
    // A 5 × 3 two-bit Adam7 frame with three palette entries, two explicit
    // alpha values and Sub filtering. The valid image uses 3 only in padding.
    let valid = concat!(
        "89504e470d0a1a0a0000000d4948445200000005000000030203000001515f1dfd",
        "00000009504c5445050a0f14191e23282dc9845f1a0000000274524e5300809b2b4e18",
        "0000001749444154789c63b467ac67dccf3899d19f519f31310e0019780355973d26f8",
        "0000000049454e44ae426082",
    );
    // In the otherwise identical frame, the pixel at (4, 1) also uses index 3.
    let invalid = concat!(
        "89504e470d0a1a0a0000000d4948445200000005000000030203000001515f1dfd",
        "00000009504c5445050a0f14191e23282dc9845f1a0000000274524e5300809b2b4e18",
        "0000001749444154789c63b467ac67dccf3899d19f519f31711e0019b80395da2b05ea",
        "0000000049454e44ae426082",
    );
    assert_eq!(preflight(&image_package("png", &from_hex(valid))), Ok(()));
    assert_eq!(
        preflight(&image_package("png", &from_hex(invalid))),
        Err(ResourcePreflightError::ImageDecode)
    );
}

#[test]
fn offline_preflight_rejects_animated_or_oversized_device_images() {
    for (extension, source) in [("png", ANIMATED_PNG), ("webp", ANIMATED_WEBP)] {
        assert_eq!(
            preflight(&image_package(extension, &from_hex(source))),
            Err(ResourcePreflightError::InvalidImage)
        );
    }

    let mut png = from_hex(PNG);
    // Reject the dimensions before passing this header to the pixel decoder.
    png[16..20].copy_from_slice(&2049_u32.to_be_bytes());
    assert_eq!(
        preflight(&image_package("png", &png)),
        Err(ResourcePreflightError::InvalidImage)
    );
    let mut webp = from_hex(WEBP);
    let size = (2047_u32 | (2047 << 14) | (1 << 28)).to_le_bytes();
    webp[21..25].copy_from_slice(&size); // 2048 by 2048, exceeding the area cap.
    assert_eq!(
        preflight(&image_package("webp", &webp)),
        Err(ResourcePreflightError::InvalidImage)
    );
}

#[test]
fn offline_preflight_rejects_a_png_missing_the_pixel_stream_trailer() {
    assert_eq!(
        preflight(&image_package("png", &from_hex(TRUNCATED_PNG_STREAM))),
        Err(ResourcePreflightError::ImageDecode)
    );
}

#[test]
fn offline_preflight_decodes_lossless_lossy_and_alpha_webp() {
    for source in [WEBP, OPAQUE_WEBP, ALPHA_WEBP] {
        assert_eq!(preflight(&image_package("webp", &from_hex(source))), Ok(()));
    }
    assert_eq!(
        preflight(&image_package("webp", &from_hex(DAMAGED_WEBP))),
        Err(ResourcePreflightError::ImageDecode)
    );
}

#[test]
fn offline_preflight_decodes_maximum_16_bit_png_and_releases_frame_and_scratch() {
    // Exactly 2,097,152 pixels and 8 MiB of RGBA8. Build the PNG with a streaming
    // writer so the fixture itself does not retain a 16 MiB input-frame buffer.
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, 2048, 1024);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Sixteen);
    let mut writer = encoder.write_header().unwrap();
    {
        let mut pixels = writer.stream_writer().unwrap();
        let row: Vec<u8> = [0, 0, 255, 255, 0, 1, 255, 254].repeat(2048);
        for _ in 0..1024 {
            pixels.write_all(&row).unwrap();
        }
        pixels.finish().unwrap();
    }
    writer.finish().unwrap();
    let package = image_package("png", &bytes);
    let (result, memory) = measure_preflight(&package);

    assert_eq!(result, Ok(()));
    assert_eq!(memory.peak_frame, 1, "one full RGBA8 allocation");
    assert!(
        memory.peak_scratch > 0,
        "decoder working allocations observed"
    );
    assert!(
        memory.peak_scratch <= 8 * MIB as isize,
        "independent PNG scratch cap, observed {} bytes",
        memory.peak_scratch
    );
    assert_eq!((memory.frame, memory.scratch), (0, 0));
}

#[test]
fn offline_preflight_decodes_maximum_webp_and_releases_frame_and_scratch() {
    let mut bytes = Vec::new();
    let pixels = [5, 19, 45, 127].repeat(2048 * 1024);
    image_webp::WebPEncoder::new(&mut bytes)
        .encode(&pixels, 2048, 1024, image_webp::ColorType::Rgba8)
        .unwrap();
    let (result, memory) = measure_preflight(&image_package("webp", &bytes));
    assert_eq!(result, Ok(()));
    assert_eq!(memory.peak_frame, 1, "one full RGBA8 allocation");
    assert!(
        memory.peak_scratch > 0,
        "decoder working allocations observed"
    );
    assert!(memory.peak_scratch <= 32 * MIB as isize);
    assert_eq!((memory.frame, memory.scratch), (0, 0));
}

#[test]
fn offline_preflight_skips_resources_without_a_declaration() {
    let manifest = MANIFEST
        .replace("schema_version = 2", "schema_version = 1")
        .replace("version = \"1.0.0\"\n", "");
    let package = zip_package(&manifest, ("assets/device.png", b"legacy image payload"));
    assert_eq!(package.image_asset(), Some("assets/device.png"));
    assert_eq!(preflight(&package), Ok(()));
}

#[test]
fn offline_preflight_preserves_the_precise_preset_validation_reason() {
    let manifest = format!(
        "eq_presets = \"presets/curves.json\"\neq_sample_rate_hz = 24000\n{MANIFEST}\n\
         [[capabilities]]\nid = \"audio.eq.peq\"\ntype = \"peq\"\naccess = \"onboard\"\nreadback = \"exact\""
    );
    let presets = |frequency_hz| {
        let bands = vec![json!({"frequency_hz": frequency_hz, "gain_cdb": 0, "q_centi": 70}); 10];
        json!({
            "version": 1,
            "sample_rate_hz": 24000,
            "presets": [{"name": "Reference", "curve": {"preamp_db": 0, "bands": bands }}],
        })
        .to_string()
    };
    for (frequency, expected) in [
        (100, Ok(())),
        (
            12_000,
            Err(ResourcePreflightError::EqPresets(
                ResourceError::InvalidCurve,
            )),
        ),
    ] {
        let package = zip_package(
            &manifest,
            ("presets/curves.json", presets(frequency).as_bytes()),
        );
        assert_eq!(preflight(&package), expected);
    }
}
