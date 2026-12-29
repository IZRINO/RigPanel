use rigpanel_platform::plugin_sources::protocol::{
    Artifact, HttpResponse, HttpTransport, Incompatibility, IndexResponse, IndexUrl,
    MAX_INDEX_BYTES, MAX_INDEX_ENTRIES, OfficialKeys, ProtocolError, Version, fetch_index,
    parse_index, stream_artifact,
};
use rigpanel_plugin_package::loader::PackageFormat;
use serde_json::{Value, json};
use std::{collections::VecDeque, io::Cursor, sync::Mutex};
use url::Url;

const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
const DIGEST: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

#[test]
fn repository_urls_expand_and_explicit_indexes_keep_their_queries() {
    let expected = "https://owner.github.io/Example-Repo/index.json";
    for source in [
        "https://github.com/Owner/Example-Repo",
        "https://github.com/Owner/Example-Repo/",
        "https://github.com/Owner/Example-Repo.git/",
    ] {
        assert_eq!(IndexUrl::parse(source).unwrap().as_str(), expected);
    }

    let custom = IndexUrl::parse("HTTPS://Mirror.Example:443/a/../catalog?edition=stable").unwrap();
    assert_eq!(
        custom.as_str(),
        "https://mirror.example/catalog?edition=stable"
    );
    assert_eq!(
        custom,
        IndexUrl::parse("https://mirror.example/catalog?edition=stable").unwrap()
    );
    assert_eq!(
        IndexUrl::parse("https://mirror.example/%63atalog%2fv1?edition=%73table")
            .unwrap()
            .as_str(),
        "https://mirror.example/catalog%2Fv1?edition=%73table"
    );
    assert_eq!(
        IndexUrl::parse("https://github.com/Owner/Repo?view=index")
            .unwrap()
            .as_str(),
        "https://github.com/Owner/Repo?view=index"
    );

    for source in [
        "http://mirror.example/index.json",
        "https://person:pass@mirror.example/index.json",
        "https://@mirror.example/index.json",
        "https://mirror.example/index.json#",
        r"https://mirror.example\index.json",
        "https:///mirror.example/index.json",
        "https://mirror.example/\tindex.json",
        "https://mirror.example/%GG/index.json",
    ] {
        assert!(IndexUrl::parse(source).is_err(), "{source}");
    }
}

#[test]
fn official_signature_covers_the_exact_payload_and_never_grants_third_party_trust() {
    // RFC 8032 test 1 public key. The index vector was signed independently
    // with OpenSSL; spaces and field order are intentionally part of the vector.
    const KEY: &str = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a";
    const PAYLOAD: &str =
        r#"{ "index_schema_version": 1, "source_id": "rigpanel", "sequence": 7, "plugins": [] }"#;
    const SIGNATURE: &str = concat!(
        "e496fd4c636864067819566a769f7279684d7ffb4c7f5b3591f5ff8a1a46565058",
        "aadb9f1c2b4d747a411860889e7fbfb19c9f6a6aa1d633f877b49d8a41e000"
    );
    let signed = format!(
        r#"{{"payload":  {PAYLOAD}  ,"signature":{{"key_id":"rfc8032","ed25519":"{SIGNATURE}"}}}}"#
    );
    let url = IndexUrl::parse("https://mirror.example/catalog/index.json").unwrap();
    let public = hex::decode(KEY).unwrap().try_into().unwrap();
    let keys = OfficialKeys::new([("rfc8032".to_owned(), public)]);

    let stamp = parse_index(signed.as_bytes(), &url, Some(&keys))
        .unwrap()
        .official
        .unwrap();
    assert_eq!(stamp.sequence, 7);
    assert_eq!(
        stamp.message_sha256,
        "ee24701251985e20908577ec071c763e2e263c0e065fa7519854e981325a72a6"
    );
    assert!(
        parse_index(signed.as_bytes(), &url, None)
            .unwrap()
            .official
            .is_none()
    );
    let rotated = OfficialKeys::from_release_keyset(
        &json!([
            {"key_id":"rfc8032","public_key":KEY},
            {"key_id":"next","public_key":KEY},
        ])
        .to_string(),
    )
    .unwrap();
    for envelope in [
        signed.clone(),
        signed.replacen("\"rfc8032\"", "\"next\"", 1),
    ] {
        assert_eq!(
            parse_index(envelope.as_bytes(), &url, Some(&rotated))
                .unwrap()
                .official
                .unwrap(),
            stamp
        );
    }
    for malformed in [
        json!([
            {"key_id":"k","public_key":KEY},
            {"key_id":"k","public_key":KEY},
        ]),
        json!([{"key_id":"", "public_key":KEY}]),
        json!([{"key_id":"k", "public_key":KEY.to_uppercase()}]),
        json!([{"key_id":"k", "public_key":KEY, "new_field":true}]),
    ] {
        assert!(OfficialKeys::from_release_keyset(&malformed.to_string()).is_err());
    }
    for modified in [
        signed.replacen("\"sequence\": 7", "\"sequence\": 8", 1),
        signed.replacen("\"plugins\": []", "\"plugins\":[]", 1),
        signed.replacen(SIGNATURE, &"0".repeat(128), 1),
    ] {
        assert_eq!(
            parse_index(modified.as_bytes(), &url, Some(&keys)).unwrap_err(),
            ProtocolError::InvalidSignature
        );
    }

    assert_eq!(
        parse_index(
            signed.as_bytes(),
            &url,
            Some(&OfficialKeys::new([("other-key".to_owned(), public)]))
        )
        .unwrap_err(),
        ProtocolError::UnknownSigningKey
    );
    assert_eq!(
        parse_index(
            signed.as_bytes(),
            &url,
            Some(&OfficialKeys::new([("rfc8032".to_owned(), [0; 32])]))
        )
        .unwrap_err(),
        ProtocolError::InvalidSignature
    );
    assert_eq!(
        parse_index(signed.as_bytes(), &url, Some(&OfficialKeys::default())).unwrap_err(),
        ProtocolError::UnknownSigningKey
    );
    assert_eq!(
        parse_index(
            format!("{{\"payload\": {PAYLOAD}}}").as_bytes(),
            &url,
            Some(&keys)
        )
        .unwrap_err(),
        ProtocolError::MissingSignature
    );
    for modified in [
        signed.replacen("\"sequence\": 7", "\"sequence\": 0", 1),
        signed.replacen("\"sequence\": 7", "\"sequence\": 9007199254740992", 1),
        signed.replacen(
            "\"source_id\": \"rigpanel\"",
            "\"source_id\": \"custom\"",
            1,
        ),
    ] {
        assert_eq!(
            parse_index(modified.as_bytes(), &url, Some(&keys)).unwrap_err(),
            ProtocolError::InvalidOfficialPayload
        );
    }
}

#[test]
fn mirrored_artifacts_resolve_without_index_queries_or_unsafe_paths() {
    let path = format!("artifacts/{COMMIT}/{DIGEST}/demo.rgp.luau");
    let entry =
        |url: &str, host: &IndexUrl| Artifact::parse(url, host, DIGEST, PackageFormat::SingleFile);
    let mirror = IndexUrl::parse("https://mirror.example/catalog/v1/index.json?edition=a").unwrap();
    let other = IndexUrl::parse("https://cdn.example/plugins").unwrap();
    assert_eq!(
        entry(&path, &mirror).unwrap().url().as_str(),
        format!("https://mirror.example/catalog/v1/{path}")
    );
    assert_eq!(
        entry(&path, &other).unwrap().url().as_str(),
        format!("https://cdn.example/{path}")
    );
    assert_eq!(
        entry(&path, &mirror).unwrap().relative_path(),
        Some(path.as_str())
    );
    for rejected in [
        format!("/{path}"),
        format!("//elsewhere.example/{path}"),
        format!("../{path}"),
        format!(".%2e/{path}"),
        format!("artifacts/{COMMIT}/{DIGEST}/../demo.rgp.luau"),
        format!("artifacts/{COMMIT}/{DIGEST}/a%2fb.rgp.luau"),
        format!("artifacts/{COMMIT}/{DIGEST}/a%5cb.rgp.luau"),
        format!("artifacts/{COMMIT}/{DIGEST}/%252e%252e.rgp.luau"),
        format!("artifacts/{COMMIT}/{DIGEST}/demo.rgp.luau%00"),
        format!("artifacts/{COMMIT}/{DIGEST}/a%3ab.rgp.luau"),
        format!("artifacts/{COMMIT}/{DIGEST}/nul.rgp.luau"),
        format!(r"artifacts\{COMMIT}\{DIGEST}\demo.rgp.luau"),
        format!("artifacts/{COMMIT}/{}/demo.rgp.luau", "a".repeat(64)),
        format!("artifacts/{COMMIT}/{DIGEST}/other.rgp"),
        format!("{path}?variant=other"),
    ] {
        assert!(entry(&rejected, &mirror).is_err(), "{rejected}");
    }

    for allowed in [
        format!("https://raw.githubusercontent.com/Owner/Repo/{COMMIT}/dist/demo.rgp.luau"),
        String::from("https://github.com/Owner/Repo/releases/download/v1.0.0/demo.rgp.luau"),
        format!("https://static.example/rigpanel/{path}?token=fixture%2fother"),
    ] {
        assert_eq!(entry(&allowed, &mirror).unwrap().url().as_str(), allowed);
    }
    for rejected in [
        "https://raw.githubusercontent.com/Owner/Repo/main/package.rgp.luau".to_string(),
        format!("https://raw.githubusercontent.com/Owner/Repo/{COMMIT}/%2e%2e/demo.rgp.luau"),
        "https://github.com/Owner/Repo/releases/latest/download/demo.rgp.luau".to_string(),
        "https://github.com/Owner/Repo/releases/download/latest/demo.rgp.luau".to_string(),
        "https://github.com/Owner/Repo/releases/download/HEAD/demo.rgp.luau".to_string(),
        format!("https://github.com/Owner/Repo/archive/{COMMIT}.zip"),
        format!("https://codeload.github.com/Owner/Repo/zip/{COMMIT}"),
        format!("https://static.example/rigpanel/../{path}"),
        format!("https://name@static.example/{path}"),
        format!("https://static.example/{path}#other"),
        format!("http://static.example/{path}"),
    ] {
        assert!(entry(&rejected, &mirror).is_err(), "{rejected}");
    }
}

fn example_entry() -> Value {
    json!({
        "plugin_id": "example.static",
        "version": "2.0.10",
        "device": "Example DAC",
        "short_name": "Example",
        "category": "dac_amp",
        "match": {"vid": 99, "pid": 42, "connection": "usb_type_c"},
        "format": ".rgp.luau",
        "download_url": format!("artifacts/{COMMIT}/{DIGEST}/demo.rgp.luau"),
        "size_bytes": 64,
        "content_sha256": DIGEST,
        "raw_sha256": DIGEST,
        "schema_version": 2,
        "min_rigpanel_version": "0.1.0",
        "verification_status": "offline_checked",
    })
}

fn index_json(entries: &[Value]) -> Vec<u8> {
    serde_json::to_vec(&json!({
        "payload": {"index_schema_version": 1, "plugins": entries}
    }))
    .unwrap()
}

#[test]
fn index_refresh_is_conditional_and_limits_the_actual_body_and_entry_count() {
    let url = IndexUrl::parse("https://mirror.example/catalog?edition=stable").unwrap();
    let etag = r#"W/"revision-1""#;
    let good = HttpScripts::new([
        Reply {
            etag: Some(etag.to_owned()),
            body: vec![b' '; MAX_INDEX_BYTES],
            ..Reply::ok()
        },
        Reply {
            status: 304,
            ..Reply::ok()
        },
    ]);
    assert_eq!(
        fetch_index(&good, &url, None).unwrap(),
        IndexResponse::Modified {
            bytes: vec![b' '; MAX_INDEX_BYTES],
            etag: Some(etag.to_owned()),
        }
    );
    assert_eq!(
        fetch_index(&good, &url, Some(etag)).unwrap(),
        IndexResponse::NotModified
    );
    assert_eq!(
        *good.calls.lock().unwrap(),
        vec![
            (url.as_str().to_owned(), None),
            (url.as_str().to_owned(), Some(etag.to_owned())),
        ]
    );
    let over = HttpScripts::new([Reply {
        body: vec![b' '; MAX_INDEX_BYTES + 1],
        ..Reply::ok()
    }]);
    assert_eq!(
        fetch_index(&over, &url, None).unwrap_err(),
        ProtocolError::IndexTooLarge
    );
    let mut entries = (0..=MAX_INDEX_ENTRIES)
        .map(|number| {
            let mut entry = example_entry();
            entry["plugin_id"] = json!(format!("example.p{number}"));
            entry
        })
        .collect::<Vec<_>>();
    assert_eq!(
        parse_index(&index_json(&entries), &url, None).unwrap_err(),
        ProtocolError::TooManyEntries
    );
    entries.pop();
    assert_eq!(
        parse_index(&index_json(&entries), &url, None)
            .unwrap()
            .entries
            .len(),
        MAX_INDEX_ENTRIES
    );
}

#[test]
fn only_fixed_release_downloads_follow_one_redirect_to_the_exact_cdn() {
    let index = IndexUrl::parse("https://mirror.example/catalog?secret=fixture").unwrap();
    let release_url = "https://github.com/Test/Repo/releases/download/v1.0/example.rgp";
    let cdn = "https://release-assets.githubusercontent.com/file?release-signature=fixture";
    let release = Artifact::parse(release_url, &index, DIGEST, PackageFormat::Zip).unwrap();
    let valid = HttpScripts::new([
        Reply::redirect(cdn),
        Reply {
            body: b"artifact".to_vec(),
            ..Reply::ok()
        },
    ]);
    let mut output = Vec::new();
    assert_eq!(
        stream_artifact(&valid, &release, 8, &mut output).unwrap(),
        8
    );
    assert_eq!(output, b"artifact");
    assert_eq!(
        *valid.calls.lock().unwrap(),
        vec![(release_url.to_owned(), None), (cdn.to_owned(), None)]
    );

    for location in [
        "http://release-assets.githubusercontent.com/file",
        "https://release-assets.githubusercontent.com.example.test/file",
        "https://release-assets.githubusercontent.com./file",
        "https://release-assets.githubusercontent.com:444/file",
        "https://user@release-assets.githubusercontent.com/file",
        "https://release-assets.githubusercontent.com/file#fragment",
        "/elsewhere",
    ] {
        let invalid = HttpScripts::new([Reply::redirect(location)]);
        output.clear();
        assert_eq!(
            stream_artifact(&invalid, &release, 8, &mut output).unwrap_err(),
            ProtocolError::InvalidRedirect
        );
        assert_eq!(invalid.calls.lock().unwrap().len(), 1);
        assert!(output.is_empty());
    }

    let another = HttpScripts::new([Reply::redirect(cdn), Reply::redirect(cdn)]);
    assert_eq!(
        stream_artifact(&another, &release, 8, &mut Vec::new()).unwrap_err(),
        ProtocolError::UnexpectedRedirect
    );
    let normal = Artifact::parse(
        &format!("artifacts/{COMMIT}/{DIGEST}/demo.rgp"),
        &index,
        DIGEST,
        PackageFormat::Zip,
    )
    .unwrap();
    assert_eq!(
        stream_artifact(
            &HttpScripts::new([Reply::redirect(cdn)]),
            &normal,
            8,
            &mut Vec::new(),
        )
        .unwrap_err(),
        ProtocolError::UnexpectedRedirect
    );
    assert_eq!(
        fetch_index(&HttpScripts::new([Reply::redirect(cdn)]), &index, None).unwrap_err(),
        ProtocolError::UnexpectedRedirect
    );
    assert_eq!(
        stream_artifact(
            &HttpScripts::new([Reply {
                status: 206,
                ..Reply::ok()
            }]),
            &normal,
            8,
            &mut Vec::new(),
        )
        .unwrap_err(),
        ProtocolError::HttpStatus(206)
    );
    assert_eq!(
        stream_artifact(
            &HttpScripts::new([Reply {
                body: b"oversized".to_vec(),
                ..Reply::ok()
            }]),
            &normal,
            8,
            &mut Vec::new(),
        )
        .unwrap_err(),
        ProtocolError::ArtifactTooLarge
    );
}

struct Reply {
    status: u16,
    etag: Option<String>,
    location: Option<String>,
    content_encoding: Option<String>,
    body: Vec<u8>,
}

impl Reply {
    fn ok() -> Self {
        Self {
            status: 200,
            etag: None,
            location: None,
            content_encoding: None,
            body: Vec::new(),
        }
    }

    fn redirect(location: &str) -> Self {
        Self {
            status: 302,
            location: Some(location.to_owned()),
            ..Self::ok()
        }
    }
}

struct HttpScripts {
    pending: Mutex<VecDeque<Reply>>,
    calls: Mutex<Vec<(String, Option<String>)>>,
}

impl HttpScripts {
    fn new(replies: impl IntoIterator<Item = Reply>) -> Self {
        Self {
            pending: Mutex::new(replies.into_iter().collect()),
            calls: Mutex::new(Vec::new()),
        }
    }
}

impl HttpTransport for HttpScripts {
    fn get(&self, url: &Url, etag: Option<&str>) -> Result<HttpResponse, ProtocolError> {
        self.calls
            .lock()
            .unwrap()
            .push((url.as_str().to_owned(), etag.map(str::to_owned)));
        let reply = self
            .pending
            .lock()
            .unwrap()
            .pop_front()
            .expect("no unscripted requests expected");
        Ok(HttpResponse {
            status: reply.status,
            etag: reply.etag,
            location: reply.location,
            content_encoding: reply.content_encoding,
            body: Box::new(Cursor::new(reply.body)),
        })
    }
}

#[test]
fn v1_index_rejects_bad_wire_fields_but_lists_incompatible_packages() {
    let url = IndexUrl::parse("https://mirror.example/catalog/index.json").unwrap();
    let current = Version::parse("0.1.0").unwrap();
    let mut unknown_schema = example_entry();
    unknown_schema["version"] = json!("2.0.9");
    unknown_schema["schema_version"] = json!(99);
    let mut old_schema = example_entry();
    old_schema["version"] = json!("2.0.8");
    old_schema["schema_version"] = json!(1);
    let mut newer_host = example_entry();
    newer_host["version"] = json!("2.0.11");
    newer_host["min_rigpanel_version"] = json!("1.0.0");
    let index = parse_index(
        &index_json(&[example_entry(), unknown_schema, old_schema, newer_host]),
        &url,
        None,
    )
    .unwrap();
    assert!(index.official.is_none());
    assert_eq!(index.entries[0].compatibility(current), Ok(()));
    assert_eq!(
        index.entries[1].compatibility(current),
        Err(Incompatibility::UnsupportedManifest)
    );
    assert_eq!(
        index.entries[2].compatibility(current),
        Err(Incompatibility::MissingManifestVersion)
    );
    assert_eq!(
        index.entries[3].compatibility(current),
        Err(Incompatibility::RequiresNewerHost)
    );
    assert!(index.entries[0].version > index.entries[1].version);
    assert_eq!(
        parse_index(
            br#"{"payload":{"index_schema_version":2,"new_field":true,"plugins":[]}}"#,
            &url,
            None
        )
        .unwrap_err(),
        ProtocolError::UnsupportedIndexVersion
    );

    for (field, invalid_values) in [
        (
            "version",
            vec![
                json!("01.0.0"),
                json!("1.0.0-preview"),
                json!("1.0.0+build"),
                json!("18446744073709551616.0.0"),
            ],
        ),
        ("schema_version", vec![json!(0), json!(65536)]),
        (
            "size_bytes",
            vec![json!(0), json!(4 * 1024 * 1024 + 1), json!(1.0)],
        ),
        (
            "device",
            vec![json!("Control\nCharacter"), json!("測".repeat(43))],
        ),
        ("plugin_id", vec![json!("con.rgp"), json!("UPPER")]),
        (
            "match",
            vec![
                json!({"vid": 0, "pid": 1, "connection": "usb"}),
                json!({"vid": 1, "pid": 65536, "connection": "usb"}),
                json!({"vid": 1, "pid": 1, "connection": "bluetooth"}),
            ],
        ),
        (
            "content_sha256",
            vec![json!("A".repeat(64)), json!("0".repeat(63))],
        ),
        (
            "evidence_url",
            vec![Value::Null, json!("http://example.test/evidence")],
        ),
        ("format", vec![json!("rgp.luau")]),
        ("unknown", vec![json!(true)]),
    ] {
        for invalid in invalid_values {
            let mut candidate = example_entry();
            candidate[field] = invalid;
            assert!(
                parse_index(&index_json(&[candidate]), &url, None).is_err(),
                "{field}"
            );
        }
    }

    let mut hardware = example_entry();
    hardware["verification_status"] = json!("hardware_validated");
    assert!(parse_index(&index_json(&[hardware.clone()]), &url, None).is_err());
    hardware["evidence_url"] = json!("https://example.test/evidence");
    assert!(parse_index(&index_json(&[hardware]), &url, None).is_ok());
    assert!(parse_index(&index_json(&[example_entry(), example_entry()]), &url, None).is_err());

    let valid = String::from_utf8(index_json(&[example_entry()])).unwrap();
    let duplicate_entry = valid.replacen("\"vid\":99", "\"vid\":99,\"\\u0076id\":99", 1);
    assert_ne!(valid, duplicate_entry);
    for malformed in [
        duplicate_entry.as_bytes(),
        br#"{"payload":{},"payload":{"index_schema_version":1,"plugins":[]}}"#,
        br#"{"payload":{"index_schema_version":1,"index_schema_version":1,"plugins":[]}}"#,
        br#"{"payload":{"index_schema_version":1,"plugins":[]},"signature":null}"#,
        br#"{"payload":{"index_schema_version":1,"plugins":[]},"signature":{"key_id":"k","key_id":"k","ed25519":"x"}}"#,
        b"\xff",
    ] {
        assert!(parse_index(malformed, &url, None).is_err());
    }
}

#[test]
fn v1_structured_fields_require_objects_not_positional_arrays() {
    let url = IndexUrl::parse("https://mirror.example/catalog/index.json").unwrap();
    let mut array_match = example_entry();
    array_match["match"] = json!([99, 42, "usb_type_c"]);
    for malformed in [
        br#"[{"index_schema_version":1,"plugins":[]}]"#.to_vec(),
        br#"{"payload":[1,[]]}"#.to_vec(),
        format!(
            r#"{{"payload":{{"index_schema_version":1,"plugins":[]}},"signature":["key","{}"]}}"#,
            "0".repeat(128)
        )
        .into_bytes(),
        index_json(&[array_match]),
    ] {
        assert_eq!(
            parse_index(&malformed, &url, None).unwrap_err(),
            ProtocolError::InvalidIndex,
            "{}",
            String::from_utf8_lossy(&malformed)
        );
    }
}

#[test]
fn official_cutover_entry_enforces_0_2_0_host_gate_for_old_and_prerelease_hosts() {
    let url = IndexUrl::parse("https://izrino.github.io/RigPanel-Plugins/index.json").unwrap();
    let cutover = json!({
        "plugin_id": "nicehck.pureaural",
        "version": "1.1.0",
        "device": "NICEHCK PureAural",
        "short_name": "PureAural",
        "category": "dac_amp",
        "match": {"vid": 0x3302, "pid": 0x4322, "connection": "usb_type_c"},
        "format": ".rgp",
        "download_url": format!("artifacts/{COMMIT}/{DIGEST}/nicehck-pureaural.rgp"),
        "size_bytes": 18663,
        "content_sha256": DIGEST,
        "raw_sha256": DIGEST,
        "schema_version": 3,
        "min_rigpanel_version": "0.2.0",
        "verification_status": "offline_checked",
    });
    let payload = serde_json::to_vec(&json!({
        "payload": {
            "index_schema_version": 1,
            "source_id": "rigpanel",
            "sequence": 2,
            "plugins": [cutover],
        }
    }))
    .unwrap();
    let index = parse_index(&payload, &url, None).unwrap();
    let entry = &index.entries[0];
    assert_eq!(entry.plugin_id, "nicehck.pureaural");
    assert_eq!(entry.version, Version::parse("1.1.0").unwrap());
    assert_eq!(entry.schema_version, 3);
    assert_eq!(entry.min_rigpanel_version, Version::parse("0.2.0").unwrap());

    for rejected in [
        "0.1.0",
        "0.1.9",
        "0.2.0-alpha.1",
        "0.2.0-rc.1",
        "0.2.0-rc.1+windows",
        "not-a-version",
    ] {
        assert_eq!(
            entry.host_compatibility(rejected),
            Err(Incompatibility::RequiresNewerHost),
            "{rejected}"
        );
    }
    for allowed in [
        "0.2.0",
        "0.2.0+windows",
        "0.2.0+build-1",
        "0.2.1-alpha.1",
        "0.2.1",
        "1.0.0",
    ] {
        assert_eq!(entry.host_compatibility(allowed), Ok(()), "{allowed}");
    }

    let mut legacy_manifest = cutover.clone();
    legacy_manifest["version"] = json!("1.0.9");
    legacy_manifest["schema_version"] = json!(1);
    let mut future_manifest = cutover;
    future_manifest["version"] = json!("1.2.0");
    future_manifest["schema_version"] = json!(99);
    let incompat =
        parse_index(&index_json(&[legacy_manifest, future_manifest]), &url, None).unwrap();
    assert_eq!(
        incompat.entries[0].host_compatibility("0.2.0"),
        Err(Incompatibility::MissingManifestVersion)
    );
    assert_eq!(
        incompat.entries[1].host_compatibility("0.2.0"),
        Err(Incompatibility::UnsupportedManifest)
    );
}

#[test]
fn v3_source_index_rejects_v4_match_fields_in_primary_match() {
    let url = IndexUrl::parse("https://mirror.example/catalog/index.json").unwrap();
    for bad_match in [
        json!({"vid": 0x373B, "pid": 0x11D8, "connection": "wireless_24g"}),
        json!({"vid": 0x373B, "pid": 0x11FF, "connection": "ble"}),
        json!({"vid": 0x373B, "pid": 0x11D8, "connection": "usb", "role": "receiver"}),
        json!({"vid": 0x373B, "pid": 0x11D8, "connection": "usb", "control_report_id": 8}),
    ] {
        let mut entry = example_entry();
        entry["schema_version"] = json!(3);
        entry["match"] = bad_match.clone();
        assert_eq!(
            parse_index(&index_json(&[entry]), &url, None).unwrap_err(),
            ProtocolError::InvalidIndex,
            "expected v3 primary match rejection for {bad_match}"
        );
    }

    let mut valid_v4 = example_entry();
    valid_v4["schema_version"] = json!(4);
    valid_v4["match"] = json!({
        "vid": 0x373B,
        "pid": 0x11D8,
        "connection": "wireless_24g",
        "role": "receiver"
    });
    valid_v4["extra_matches"] = json!([
        {"vid": 0x373B, "pid": 0x11E3, "connection": "usb"}
    ]);
    assert!(parse_index(&index_json(&[valid_v4]), &url, None).is_ok());
}
