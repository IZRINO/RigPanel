//! Synthetic trust and packages; not compiled into release executables.
use super::protocol;
#[cfg(feature = "test-fixtures")]
use super::{PluginSources, SourceError};
use ring::signature::{Ed25519KeyPair, KeyPair};
#[cfg(feature = "test-fixtures")]
use std::{path::Path, sync::Arc};

const KEY_ID: &str = "rigpanel-fixture";

fn test_key() -> Ed25519KeyPair {
    let seed = hex::decode(concat!(
        "9d61b19deffd5a60ba844af492ec2cc4",
        "4449c5697b326919703bac031cae7f60",
    ))
    .expect("RFC 8032 test seed");
    Ed25519KeyPair::from_seed_unchecked(&seed).expect("fixture key")
}

pub(super) fn keys() -> protocol::OfficialKeys {
    protocol::OfficialKeys::new([(
        KEY_ID.to_string(),
        test_key()
            .public_key()
            .as_ref()
            .try_into()
            .expect("Ed25519 public key"),
    )])
}

pub fn fixture_sign_index(payload: &[u8]) -> Vec<u8> {
    let signature = test_key().sign(&protocol::official_message(payload));
    let mut index = b"{\"payload\":".to_vec();
    index.extend_from_slice(payload);
    index.extend_from_slice(
        format!(
            ",\"signature\":{{\"key_id\":\"{KEY_ID}\",\"ed25519\":\"{}\"}}}}",
            hex::encode(signature.as_ref())
        )
        .as_bytes(),
    );
    index
}

#[cfg(feature = "test-fixtures")]
impl PluginSources {
    #[doc(hidden)]
    pub fn fixture_with(
        snapshot_dir: &Path,
        https: Arc<dyn protocol::HttpTransport>,
        clock: impl Fn() -> u64 + Send + Sync + 'static,
    ) -> Result<Self, SourceError> {
        let grants = crate::grant_root().map_err(|_| SourceError::LocalData)?;
        Self::open_at(grants, Some(snapshot_dir), keys(), https, Arc::new(clock))
    }

    #[doc(hidden)]
    pub fn fixture_with_data_dir(
        data_dir: &crate::DataDir,
        snapshot_dir: &Path,
        https: Arc<dyn protocol::HttpTransport>,
        clock: impl Fn() -> u64 + Send + Sync + 'static,
    ) -> Result<Self, SourceError> {
        Self::open_at(
            data_dir.grants(),
            Some(snapshot_dir),
            keys(),
            https,
            Arc::new(clock),
        )
    }
}

#[cfg(test)]
pub(super) use cases::*;

#[cfg(test)]
mod cases {
    use super::fixture_sign_index;
    use rigpanel_plugin_package::loader::{self, PackageFormat};
    use serde_json::{Value, json};
    use std::path::Path;

    pub fn package_bytes(version: &str) -> Vec<u8> {
        format!(
            r#"--[[rigpanel
schema_version = 2
version = "{version}"
grant_version = 1
plugin_id = "fixture.source-demo"
device = "Synthetic standalone device"
short_name = "Synthetic"
category = "dac_amp"
power_source = "wired_only"
capabilities = [
    {{ id = "device.firmware_version", type = "firmware_version", access = "read", readback = "exact" }},
]

[match]
vid = 0x7f01
pid = 0x0038
connection = "usb"

[hid]
interface = 0
usage_page = 0x000c
usage = 0x0001
input_bytes = 64
output_bytes = 64
input_report_id = 0x4b
output_report_id = 0x4b
]]
return {{ }}
"#
        )
        .into_bytes()
    }

    pub fn entry_json(bytes: &[u8], filename: &str) -> Value {
        let format = PackageFormat::from_path(Path::new(filename)).unwrap();
        let parsed = loader::parse(format, bytes).unwrap();
        let manifest = parsed.manifest();
        let raw = loader::raw_sha256(bytes);
        let mut obj = json!({
            "plugin_id": manifest.plugin_id,
            "version": manifest.version,
            "device": manifest.device,
            "short_name": manifest.short_name,
            "category": manifest.category,
            "match": manifest.primary_match(),
            "format": format.suffix(),
            "download_url": format!("artifacts/{}/{raw}/{filename}", "aa01".repeat(10)),
            "size_bytes": bytes.len(),
            "content_sha256": parsed.content_sha256(),
            "raw_sha256": raw,
            "schema_version": manifest.schema_version,
            "min_rigpanel_version": "0.1.0",
            "verification_status": "offline_checked",
        });
        if manifest.all_matches().len() > 1 {
            obj["extra_matches"] = json!(&manifest.all_matches()[1..]);
        }
        obj
    }

    pub fn index_bytes(entries: &[Value], seq: Option<u64>) -> Vec<u8> {
        if let Some(seq) = seq {
            let payload = json!({
                "index_schema_version": 1,
                "plugins": entries,
                "source_id": "rigpanel",
                "sequence": seq,
            });
            fixture_sign_index(&serde_json::to_vec(&payload).unwrap())
        } else {
            serde_json::to_vec(&json!({
                "payload": { "index_schema_version": 1, "plugins": entries }
            }))
            .unwrap()
        }
    }
}
