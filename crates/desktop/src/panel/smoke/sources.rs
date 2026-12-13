use std::{
    collections::HashMap,
    env, fs,
    io::{Cursor, Write},
    path::{Path, PathBuf},
    sync::Arc,
    thread,
    time::Duration,
};

use rigpanel_platform::plugin_sources::{
    PluginSources, SourceError, artifact_metadata, fixture_sign_index,
    protocol::{HttpResponse, HttpTransport, ProtocolError, Url},
};
use serde_json::{Value, json};

pub(super) const DEVICE: (u16, u16) = (0xfa61, 0x0071);
const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";

fn root() -> PathBuf {
    PathBuf::from(env::var_os("LOCALAPPDATA").expect("isolated smoke data"))
        .join("plugin-source-smoke")
}

pub(super) fn device_connected() -> bool {
    root().join("connected").is_file()
}

pub(super) fn refresh_failed() -> bool {
    root().join("refresh-failed").is_file()
}

pub(super) fn initial_scan_hold() -> bool {
    root().join("initial-scan-hold").is_file()
}

pub(super) fn connected_counts() -> HashMap<String, usize> {
    let Ok(text) = fs::read_to_string(root().join("connected-counts")) else {
        return HashMap::new();
    };
    let mut counts = HashMap::new();
    for line in text.lines() {
        let Some((id, count)) = line.trim().split_once('=') else {
            continue;
        };
        if let Ok(parsed) = count.trim().parse::<usize>() {
            counts.insert(id.trim().to_owned(), parsed);
        }
    }
    counts
}

fn package(version: &str, marker: &str) -> Vec<u8> {
    format!(
        r#"--[[rigpanel
schema_version = 3
grant_version = 1
version = "{version}"
plugin_id = "smoke.sources"
device = "合成插件源设备"
short_name = "插件源烟测"
category = "dac_amp"
power_source = "wired_only"

[match]
vid = 0xfa61
pid = 0x0071
connection = "usb"

[hid]
interface = 0
usage_page = 0xff01
usage = 1
input_bytes = 64
output_bytes = 64
input_report_id = 1
output_report_id = 1

[[settings]]
id = "status_code"
label = "合成状态"
group = "设备信息"
type = "integer"
min = 0
max = 255
step = 1
access = "read"
readback = "exact"
]]
-- {marker}
error("Viewing or importing a source package must not execute it")
"#
    )
    .into_bytes()
}

fn entry(base: &Path, version: &str, marker: &str) -> Result<(Value, Vec<u8>), SourceError> {
    let bytes = package(version, marker);
    let name = "synthetic.rgp.luau";
    let staged = base.join(name);
    fs::write(&staged, &bytes).map_err(|_| SourceError::Storage)?;
    let m = artifact_metadata(&staged)?;
    Ok((
        json!({
            "plugin_id": m.plugin_id,
            "version": m.version,
            "device": m.device,
            "short_name": m.short_name,
            "category": m.category,
            "match": m.device_match,
            "format": m.format.suffix(),
            "download_url": format!("artifacts/{COMMIT}/{}/{name}", m.raw_sha256),
            "size_bytes": m.size_bytes,
            "content_sha256": m.content_sha256,
            "raw_sha256": m.raw_sha256,
            "schema_version": m.schema_version,
            "min_rigpanel_version": "0.1.0",
            "verification_status": "source_declared",
        }),
        bytes,
    ))
}

fn index(entries: &[Value], sequence: Option<u64>) -> Vec<u8> {
    match sequence {
        Some(sequence) => fixture_sign_index(
            &serde_json::to_vec(&json!({
                "index_schema_version": 1,
                "source_id": "rigpanel",
                "sequence": sequence,
                "plugins": entries,
            }))
            .expect("synthetic signed payload"),
        ),
        None => serde_json::to_vec(&json!({
            "payload": { "index_schema_version": 1, "plugins": entries },
        }))
        .expect("synthetic third-party payload"),
    }
}

struct Fixtures {
    journal: PathBuf,
    source: PathBuf,
    community_index: Vec<u8>,
    community_artifact: (String, Vec<u8>),
    mirror_index: Vec<u8>,
    withdrawn_index: Vec<u8>,
    mirror_artifact: (String, Vec<u8>),
    empty_index: Vec<u8>,
    bad_signature_index: Vec<u8>,
}

impl HttpTransport for Fixtures {
    fn get(&self, url: &Url, etag: Option<&str>) -> Result<HttpResponse, ProtocolError> {
        if let Ok(mut journal) = fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.journal)
        {
            let _ = writeln!(journal, "GET {}", url.path());
        }
        if url.host_str() == Some("mirror.example") && self.source.join("mirror-offline").is_file()
        {
            return Err(ProtocolError::Network);
        }
        let withdrawn = self.source.join("withdrawn").is_file();
        let body = match (url.host_str(), url.path()) {
            (Some("community.example"), "/index.json") => &self.community_index,
            (Some("mirror.example"), "/index.json") if withdrawn => &self.withdrawn_index,
            (Some("mirror.example"), "/index.json") => &self.mirror_index,
            (Some("empty.example"), "/index.json") => &self.empty_index,
            (Some("bad-signature.example"), "/index.json") => &self.bad_signature_index,
            (Some("community.example"), path) if path == self.community_artifact.0 => {
                &self.community_artifact.1
            }
            (Some("mirror.example"), path) if path == self.mirror_artifact.0 => {
                for _ in 0..160 {
                    if !self.source.join("slow-artifact").is_file() {
                        break;
                    }
                    thread::sleep(Duration::from_millis(25));
                }
                &self.mirror_artifact.1
            }
            _ => return Err(ProtocolError::Network),
        };
        let index = url.path().ends_with("/index.json");
        let tag = if withdrawn && url.host_str() == Some("mirror.example") {
            "\"withdrawn\""
        } else {
            "\"synthetic\""
        };
        let unchanged = index && etag == Some(tag);
        Ok(HttpResponse {
            status: if unchanged { 304 } else { 200 },
            etag: index.then(|| tag.into()),
            location: None,
            content_encoding: None,
            body: Box::new(Cursor::new(if unchanged {
                Vec::new()
            } else {
                body.clone()
            })),
        })
    }
}

fn bad_signature_index() -> Vec<u8> {
    let mut envelope: Value =
        serde_json::from_slice(&index(&[], Some(1))).expect("valid signed envelope");
    let sig = envelope["signature"]["ed25519"]
        .as_str()
        .expect("signature hex");
    let first = if sig.starts_with('0') { '1' } else { '0' };
    envelope["signature"]["ed25519"] = json!(format!("{first}{}", &sig[1..]));
    serde_json::to_vec(&envelope).expect("tampered signed envelope")
}

pub(super) fn open() -> Result<PluginSources, SourceError> {
    let base = root();
    fs::create_dir_all(&base).map_err(|_| SourceError::Storage)?;
    let staging = tempfile::tempdir_in(&base).map_err(|_| SourceError::Storage)?;
    let (mut old, old_bytes) = entry(staging.path(), "1.0.0", "official snapshot")?;
    old["verification_status"] = json!("hardware_validated");
    old["evidence_url"] =
        json!("https://github.com/IZRINO/RigPanel/blob/main/docs/pureaural-development.md");
    let (competing, competing_bytes) = entry(staging.path(), "1.0.0", "third-party alternative")?;
    let (mut new, new_bytes) = entry(staging.path(), "2.0.0", "official mirror")?;
    new["verification_status"] = json!("offline_checked");
    let (mut unsupported, _) = entry(staging.path(), "3.0.0", "incompatible host version")?;
    unsupported["min_rigpanel_version"] = json!("99.0.0");
    let relative = |entry: &Value| {
        entry["download_url"]
            .as_str()
            .expect("validated synthetic relative artifact")
            .to_owned()
    };
    let no_snapshot =
        env::var_os("RIGPANEL_SMOKE_NO_SNAPSHOT").as_deref() == Some(std::ffi::OsStr::new("1"));
    let snapshot = if no_snapshot {
        base.join("missing-snapshot")
    } else {
        base.join("snapshot")
    };
    let selected = snapshot.join(relative(&old));
    if !no_snapshot && !selected.exists() {
        fs::create_dir_all(selected.parent().expect("synthetic artifact parent"))
            .map_err(|_| SourceError::Storage)?;
        fs::write(&selected, old_bytes).map_err(|_| SourceError::Storage)?;
        fs::write(snapshot.join("index.json"), index(&[old], Some(1)))
            .map_err(|_| SourceError::Storage)?;
        for path in [selected, snapshot.join("index.json")] {
            let mut permissions = fs::metadata(&path)
                .map_err(|_| SourceError::Storage)?
                .permissions();
            permissions.set_readonly(true);
            fs::set_permissions(path, permissions).map_err(|_| SourceError::Storage)?;
        }
    }
    let fixtures = Fixtures {
        journal: base.join("requests.log"),
        source: base,
        community_index: index(std::slice::from_ref(&competing), None),
        community_artifact: (format!("/{}", relative(&competing)), competing_bytes),
        mirror_artifact: (format!("/{}", relative(&new)), new_bytes),
        mirror_index: index(&[new, unsupported], Some(2)),
        withdrawn_index: index(&[], Some(3)),
        empty_index: index(&[], None),
        bad_signature_index: bad_signature_index(),
    };
    let withdrawn = root().join("withdrawn");
    let stale_clock = root().join("stale-clock");
    PluginSources::fixture_with(&snapshot, Arc::new(fixtures), move || {
        if withdrawn.is_file() || stale_clock.is_file() {
            100_000
        } else {
            10_000
        }
    })
}
