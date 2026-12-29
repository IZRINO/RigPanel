//! Offline publisher operations. Never reads installed plugins or opens devices.
use rigpanel_platform::plugin_sources::{
    artifact_metadata, installation_snapshot_path,
    protocol::{IndexUrl, MAX_INDEX_BYTES, OfficialKeys, official_message, parse_index},
    verify_snapshot,
};
use ring::signature::{Ed25519KeyPair, KeyPair};
use serde_json::json;
use std::{
    ffi::{OsStr, OsString},
    fmt::Write as _,
    fs::File,
    io::{self, Read, Write},
    path::Path,
};

const USAGE: &str = "用法：\n\
    plugin source describe <包>\n\
    plugin source verify-index <index.json> <索引 HTTPS URL> [--official | --verify-key <key_id> <公钥十六进制>]\n\
    plugin source sign <payload.json> <索引 HTTPS URL> <key_id> <PKCS#8 DER 私钥路径>\n\
    plugin source verify-snapshot [快照目录]";

pub(super) fn run(args: &[OsString]) -> Result<(), String> {
    match args {
        [arg] if arg == "--help" => output(USAGE.as_bytes()),
        [arg, path] if arg == "describe" => describe(Path::new(path)),
        [arg, path, url, trust @ ..] if arg == "verify-index" => {
            let keys = match trust {
                [] => None,
                [flag] if flag == "--official" => Some(OfficialKeys::builtin()),
                [flag, id, key] if flag == "--verify-key" => {
                    let mut public = [0; 32];
                    let hex = utf8(key)?;
                    if hex.len() != 64
                        || !hex
                            .bytes()
                            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
                    {
                        return Err("公钥须为 64 位小写十六进制".into());
                    }
                    hex::decode_to_slice(hex, &mut public).map_err(|error| error.to_string())?;
                    Some(OfficialKeys::new([(utf8(id)?.to_owned(), public)]))
                }
                _ => return Err(USAGE.into()),
            };
            let index = parse_index(
                &read_limited(Path::new(path), MAX_INDEX_BYTES)?,
                &index_url(url)?,
                keys.as_ref(),
            )
            .map_err(|error| error.to_string())?;
            output(&serde_json::to_vec(&index.official).map_err(|error| error.to_string())?)
        }
        [arg, payload, url, id, private] if arg == "sign" => sign(
            Path::new(payload),
            &index_url(url)?,
            utf8(id)?,
            Path::new(private),
        ),
        [arg] if arg == "verify-snapshot" => {
            snapshot_paths(&installation_snapshot_path().map_err(|error| error.to_string())?)
        }
        [arg, root] if arg == "verify-snapshot" => snapshot_paths(Path::new(root)),
        _ => Err(USAGE.into()),
    }
}

fn snapshot_paths(root: &Path) -> Result<(), String> {
    let paths =
        verify_snapshot(root, &OfficialKeys::builtin()).map_err(|error| error.to_string())?;
    // PowerShell 5.1 can decode native stdout in a legacy code page.
    let json = serde_json::to_string(&paths).map_err(|error| error.to_string())?;
    let mut escaped = String::new();
    for unit in json.encode_utf16() {
        if unit <= 0x7f {
            escaped.push(char::from(unit as u8));
        } else {
            write!(escaped, "\\u{unit:04x}").expect("write to string");
        }
    }
    output(escaped.as_bytes())
}

fn utf8(arg: &OsStr) -> Result<&str, String> {
    arg.to_str().ok_or_else(|| "参数须为 UTF-8".into())
}

fn index_url(arg: &OsStr) -> Result<IndexUrl, String> {
    IndexUrl::parse(utf8(arg)?).map_err(|error| error.to_string())
}

fn read_limited(path: &Path, limit: usize) -> Result<Vec<u8>, String> {
    let file = File::open(path).map_err(|error| error.to_string())?;
    let mut bytes = Vec::new();
    file.take(limit as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| error.to_string())?;
    if bytes.len() > limit {
        return Err("输入超过字节上限".into());
    }
    Ok(bytes)
}

fn output(bytes: &[u8]) -> Result<(), String> {
    let mut stdout = io::stdout().lock();
    stdout
        .write_all(bytes)
        .and_then(|()| stdout.write_all(b"\n"))
        .and_then(|()| stdout.flush())
        .map_err(|error| error.to_string())
}

fn describe(path: &Path) -> Result<(), String> {
    let metadata = artifact_metadata(path).map_err(|error| error.to_string())?;
    let mut fields = json!({
        "plugin_id": metadata.plugin_id,
        "version": metadata.version,
        "device": metadata.device,
        "short_name": metadata.short_name,
        "category": metadata.category,
        "match": metadata.device_match,
        "format": metadata.format.suffix(),
        "size_bytes": metadata.size_bytes,
        "content_sha256": metadata.content_sha256,
        "raw_sha256": metadata.raw_sha256,
        "schema_version": metadata.schema_version,
    });
    if !metadata.extra_matches.is_empty() {
        fields["extra_matches"] = json!(metadata.extra_matches);
    }
    output(&serde_json::to_vec(&fields).map_err(|error| error.to_string())?)
}

fn sign(payload: &Path, url: &IndexUrl, id: &str, private: &Path) -> Result<(), String> {
    let bytes = read_limited(payload, MAX_INDEX_BYTES)?;
    let payload = bytes.trim_ascii();
    // PKCS#8 v1 has no public component; ring derives it from the private seed.
    let key = Ed25519KeyPair::from_pkcs8_maybe_unchecked(&read_limited(private, 4096)?)
        .map_err(|_| "需要 Ed25519 PKCS#8 DER 私钥")?;
    let signature = json!({
        "key_id": id,
        "ed25519": hex::encode(key.sign(&official_message(payload)).as_ref()),
    });
    let mut index = b"{\"payload\":".to_vec();
    index.extend_from_slice(payload);
    index.extend_from_slice(b",\"signature\":");
    index.extend_from_slice(&serde_json::to_vec(&signature).map_err(|error| error.to_string())?);
    index.push(b'}');
    let public = key
        .public_key()
        .as_ref()
        .try_into()
        .expect("Ed25519 key size");
    parse_index(
        &index,
        url,
        Some(&OfficialKeys::new([(id.to_owned(), public)])),
    )
    .map_err(|error| error.to_string())?;
    output(&index)
}
