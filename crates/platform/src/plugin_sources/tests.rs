use super::protocol::Version;
use super::*;
use protocol::HttpResponse;
use std::collections::VecDeque;
use std::fs;
use std::io::{self, Cursor, Read};
use std::slice::from_ref;
use std::sync::atomic::{AtomicU64, Ordering};

#[derive(Default)]
struct ScriptedHttps {
    replies: Mutex<VecDeque<TestReply>>,
    requests: Mutex<Vec<(String, Option<String>)>>,
}

type TestReply = Result<(u16, Vec<u8>, Option<String>), ProtocolError>;

impl ScriptedHttps {
    fn push_index(&self, bytes: &[u8], etag: Option<&str>) {
        self.replies
            .lock()
            .unwrap()
            .push_back(Ok((200, bytes.into(), etag.map(str::to_owned))));
    }

    fn push_status(&self, status: u16) {
        self.replies
            .lock()
            .unwrap()
            .push_back(Ok((status, Vec::new(), None)));
    }

    fn push_failure(&self) {
        self.replies
            .lock()
            .unwrap()
            .push_back(Err(ProtocolError::Network));
    }

    fn requests(&self) -> Vec<(String, Option<String>)> {
        self.requests.lock().unwrap().clone()
    }
}

impl HttpTransport for ScriptedHttps {
    fn get(&self, url: &url::Url, etag: Option<&str>) -> Result<HttpResponse, ProtocolError> {
        self.requests
            .lock()
            .unwrap()
            .push((url.to_string(), etag.map(str::to_owned)));
        let (status, body, etag) = self
            .replies
            .lock()
            .unwrap()
            .pop_front()
            .expect("one controlled HTTP reply per request")?;
        Ok(HttpResponse {
            status,
            etag,
            location: None,
            content_encoding: None,
            body: Box::new(Cursor::new(body)),
        })
    }
}

fn open_with(
    temp: &tempfile::TempDir,
    snapshot: Option<&Path>,
    https: Arc<dyn HttpTransport>,
    clock: Arc<AtomicU64>,
    keys: OfficialKeys,
) -> PluginSources {
    PluginSources::open_at(
        temp.path().join("grants"),
        snapshot,
        keys,
        https,
        Arc::new(move || clock.load(Ordering::SeqCst)),
    )
    .unwrap()
}

fn open_test(
    temp: &tempfile::TempDir,
    https: Arc<dyn HttpTransport>,
    clock: Arc<AtomicU64>,
) -> PluginSources {
    let sources = open_with(temp, None, https, clock, fixture::keys());
    sources
        .change(SourceAction::SetEnabled {
            id: OFFICIAL,
            enabled: false,
        })
        .unwrap();
    sources
}

fn add_kind(sources: &PluginSources, url: &str, official_mirror: bool) -> SourceId {
    sources
        .change(SourceAction::Add {
            url: url.into(),
            official_mirror,
        })
        .unwrap();
    let normalized = IndexUrl::parse(url).unwrap();
    sources
        .catalog()
        .unwrap()
        .sources
        .into_iter()
        .find(|row| row.url.as_deref() == Some(normalized.as_str()))
        .unwrap()
        .id
}

fn add(sources: &PluginSources, url: &str) -> SourceId {
    add_kind(sources, url, false)
}

fn source(sources: &PluginSources, id: SourceId) -> SourceRow {
    sources
        .catalog()
        .unwrap()
        .sources
        .into_iter()
        .find(|row| row.id == id)
        .unwrap()
}

fn installed_package<'a>(
    registry: &'a crate::Registry,
    id: &str,
) -> &'a rigpanel_plugin_package::loader::Package {
    registry.find(id).unwrap()
}

fn clock() -> Arc<AtomicU64> {
    Arc::new(AtomicU64::new(10_000))
}

fn select(sources: &PluginSources, id: SourceId, version: &str) -> Candidate {
    sources
        .catalog()
        .unwrap()
        .candidates
        .into_iter()
        .find(|candidate| {
            candidate.source.id == id
                && candidate.entry().version == Version::parse(version).unwrap()
        })
        .expect("listed candidate")
}

fn entry(version: &str) -> (Vec<u8>, serde_json::Value) {
    let bytes = fixture::package_bytes(version);
    let entry = fixture::entry_json(&bytes, "sample.rgp.luau");
    (bytes, entry)
}

fn serve_index(
    sources: &PluginSources,
    https: &ScriptedHttps,
    id: SourceId,
    entries: &[serde_json::Value],
    seq: Option<u64>,
) -> Result<(), SourceError> {
    https.push_index(&fixture::index_bytes(entries, seq), Some("\"index-etag\""));
    sources.refresh(id)
}

#[test]
fn host_prerelease_stays_below_its_final_version_but_build_metadata_is_ignored() {
    let index = fixture::index_bytes(&[entry("1.0.0").1], None);
    let url = IndexUrl::parse("https://test.example/index.json").unwrap();
    let index = parse_index(&index, &url, None).unwrap();
    let plugin = &index.entries[0]; // requires RigPanel 0.1.0
    assert_eq!(
        host_compatibility(plugin, "0.1.0-rc.1+windows"),
        Err(Incompatibility::RequiresNewerHost)
    );
    assert_eq!(host_compatibility(plugin, "0.1.0+windows"), Ok(()));
    assert_eq!(host_compatibility(plugin, "0.1.1-rc.1"), Ok(()));
}

fn stage_snapshot(folder: &Path, sequence: u64, bytes: &[u8], entry: &serde_json::Value) {
    fs::create_dir_all(folder).unwrap();
    fs::write(
        folder.join("index.json"),
        fixture::index_bytes(from_ref(entry), Some(sequence)),
    )
    .unwrap();
    let path = folder.join(entry["download_url"].as_str().unwrap());
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

#[test]
fn colliding_snapshot_sequence_requires_newer_online_index_even_after_snapshot_upgrade() {
    let temp = tempfile::tempdir().unwrap();
    let https = Arc::new(ScriptedHttps::default());
    let t = clock();
    let snapshot = temp.path().join("app").join("plugin-snapshot");
    let (bytes, local) = entry("1.0.0");
    let (_, online) = entry("2.0.0");
    {
        let sources = open_with(&temp, None, https.clone(), t.clone(), fixture::keys());
        serve_index(&sources, &https, OFFICIAL, from_ref(&online), Some(20)).unwrap();
    }
    stage_snapshot(&snapshot, 20, &bytes, &local);
    {
        let sources = open_with(
            &temp,
            Some(&snapshot),
            https.clone(),
            t.clone(),
            fixture::keys(),
        );
        assert_eq!(
            source(&sources, OFFICIAL).status,
            SourceStatus::Failed(SourceError::Equivocation)
        );
        assert_eq!(select(&sources, SNAPSHOT, "1.0.0").problem, None);
        assert_eq!(
            serve_index(&sources, &https, OFFICIAL, from_ref(&online), Some(20)),
            Err(SourceError::Equivocation),
        );
    }
    // A later installer can legitimately bring an older snapshot, or no
    // snapshot at all. It cannot reset a detected online sequence collision.
    stage_snapshot(&snapshot, 10, &bytes, &local);
    let sources = open_with(&temp, Some(&snapshot), https.clone(), t, fixture::keys());
    assert_eq!(
        serve_index(&sources, &https, OFFICIAL, from_ref(&online), Some(20)),
        Err(SourceError::Equivocation),
    );
    serve_index(&sources, &https, OFFICIAL, &[online], Some(21)).unwrap();
    assert!(sources.is_current(&select(&sources, SNAPSHOT, "1.0.0").selection));
}

#[test]
fn current_snapshot_sets_the_online_floor_without_faking_an_accepted_network_release() {
    let temp = tempfile::tempdir().unwrap();
    let https = Arc::new(ScriptedHttps::default());
    let t = clock();
    let snapshot = temp.path().join("app").join("plugin-snapshot");
    let (bytes, local) = entry("1.0.0");
    stage_snapshot(&snapshot, 20, &bytes, &local);
    {
        let sources = open_with(
            &temp,
            Some(&snapshot),
            https.clone(),
            t.clone(),
            fixture::keys(),
        );
        assert_eq!(
            serve_index(&sources, &https, OFFICIAL, from_ref(&local), Some(19)),
            Err(SourceError::Rollback),
        );
    }
    stage_snapshot(&snapshot, 10, &bytes, &local);
    let sources = open_with(&temp, Some(&snapshot), https.clone(), t, fixture::keys());
    // Nothing was accepted online while the first snapshot set the floor.
    serve_index(&sources, &https, OFFICIAL, &[local], Some(19)).unwrap();
}

#[test]
fn mirrors_share_the_signed_watermark_and_below_floor_cached_entries_are_not_choices() {
    let temp = tempfile::tempdir().unwrap();
    let https = Arc::new(ScriptedHttps::default());
    let t = clock();
    let snapshot = temp.path().join("plugin-snapshot");
    let (bytes, first) = entry("1.0.0");
    let (_, second) = entry("2.0.0");
    stage_snapshot(&snapshot, 3, &bytes, &first);
    let sources = open_with(
        &temp,
        Some(&snapshot),
        https.clone(),
        t.clone(),
        fixture::keys(),
    );
    let mirror = add_kind(
        &sources,
        "https://mirror.example/catalog/index.json?scope=public",
        true,
    );
    assert_eq!(
        serve_index(&sources, &https, mirror, from_ref(&first), Some(2)),
        Err(SourceError::Rollback),
    );
    serve_index(&sources, &https, mirror, from_ref(&first), Some(3)).unwrap();
    assert_eq!(
        select(&sources, mirror, "1.0.0")
            .entry()
            .artifact
            .url()
            .host_str(),
        Some("mirror.example")
    );
    assert_eq!(
        select(&sources, mirror, "1.0.0")
            .entry()
            .artifact
            .url()
            .query(),
        None
    );
    serve_index(&sources, &https, OFFICIAL, from_ref(&second), Some(4)).unwrap();
    assert_eq!(
        source(&sources, mirror).status,
        SourceStatus::Failed(SourceError::Rollback)
    );
    assert!(
        sources
            .catalog()
            .unwrap()
            .candidates
            .iter()
            .all(|candidate| candidate.source.id != mirror)
    );
    assert_eq!(
        serve_index(&sources, &https, mirror, from_ref(&first), Some(4)),
        Err(SourceError::Equivocation),
    );
    serve_index(&sources, &https, mirror, from_ref(&second), Some(4)).unwrap();
    assert_eq!(select(&sources, mirror, "2.0.0").problem, None);
    drop(sources);

    let sources = open_with(&temp, None, https.clone(), t.clone(), fixture::keys());
    assert_eq!(select(&sources, mirror, "2.0.0").problem, None);
    assert_eq!(
        serve_index(&sources, &https, mirror, &[first], Some(3)),
        Err(SourceError::Rollback)
    );
    assert_eq!(select(&sources, mirror, "2.0.0").problem, None);
    drop(sources);

    let no_key = open_with(&temp, None, https, t, OfficialKeys::new([]));
    assert!(no_key.catalog().unwrap().candidates.is_empty());
    assert_eq!(
        source(&no_key, mirror).status,
        SourceStatus::Failed(ProtocolError::UnknownSigningKey.into())
    );
}

#[test]
fn mismatched_raw_content_and_static_metadata_do_not_publish() {
    let single = fixture::package_bytes("1.2.3");
    let zip = include_bytes!("../../../../plugins/examples/pureaural-peq-direct.rgp");
    for (bytes, filename) in [
        (single.as_slice(), "sample.rgp.luau"),
        (zip.as_slice(), "sample.rgp"),
    ] {
        assert_download_checks(bytes, filename);
    }
}

fn assert_download_checks(bytes: &[u8], filename: &str) {
    let temp = tempfile::tempdir().unwrap();
    let https = Arc::new(ScriptedHttps::default());
    let sources = open_test(&temp, https.clone(), clock());
    let id = add(&sources, "https://plugins.example/index.json");
    let metadata = fixture::entry_json(bytes, filename);
    for (field, value, expected) in [
        (
            "size_bytes",
            serde_json::json!(bytes.len() + 1),
            SourceError::ArtifactLength,
        ),
        (
            "content_sha256",
            serde_json::json!("e".repeat(64)),
            SourceError::ArtifactContentDigest,
        ),
        (
            "device",
            serde_json::json!("Not the claimed model"),
            SourceError::ArtifactMetadata,
        ),
    ] {
        let mut mismatch = metadata.clone();
        mismatch[field] = value;
        let index = fixture::index_bytes(&[mismatch], None);
        let candidate_id = add(&sources, &format!("https://{field}.example/index.json"));
        https.push_index(&index, None);
        sources.refresh(candidate_id).unwrap();
        let selected = sources
            .catalog()
            .unwrap()
            .candidates
            .into_iter()
            .find(|candidate| candidate.source.id == candidate_id)
            .unwrap();
        https.push_index(bytes, None);
        assert_eq!(sources.preview(&selected.selection).err(), Some(expected));
        assert!(!temp.path().join("plugins").exists());
    }

    https.push_index(&fixture::index_bytes(&[metadata], None), None);
    sources.refresh(id).unwrap();
    let selected = sources
        .catalog()
        .unwrap()
        .candidates
        .into_iter()
        .find(|candidate| candidate.source.id == id)
        .unwrap();
    let mut corrupted = bytes.to_vec();
    *corrupted.last_mut().unwrap() ^= 1;
    https.push_index(&corrupted, None);
    assert_eq!(
        sources.preview(&selected.selection).err(),
        Some(SourceError::ArtifactRawDigest)
    );
    let mut oversized = bytes.to_vec();
    oversized.push(0);
    https.push_index(&oversized, None);
    assert_eq!(
        sources.preview(&selected.selection).err(),
        Some(ProtocolError::ArtifactTooLarge.into())
    );
    https.push_index(bytes, None);
    let preview = sources.preview(&selected.selection).unwrap();
    assert_eq!(preview.import().disposition(), &ImportDisposition::New);
    assert!(!temp.path().join("plugins").exists());
    drop(preview);
    assert!(!temp.path().join("plugins").exists());
}

#[test]
fn offline_import_and_cross_source_or_older_replacement_require_independent_consent() {
    let temp = tempfile::tempdir().unwrap();
    let https = Arc::new(ScriptedHttps::default());
    let t = clock();
    let app = temp.path().join("app").join("plugin-snapshot");
    let (old, first) = entry("1.0.0");
    let (new, second) = entry("2.0.0");
    let (_, mut newer) = entry("9.0.0");
    newer["min_rigpanel_version"] = serde_json::json!("2.0.0");
    stage_snapshot(&app, 2, &old, &first);
    let verified = verify_snapshot(&app, &fixture::keys()).unwrap();
    assert_eq!(verified.len(), 2);
    let sources = open_with(&temp, Some(&app), https.clone(), t.clone(), fixture::keys());
    sources
        .change(SourceAction::SetEnabled {
            id: OFFICIAL,
            enabled: false,
        })
        .unwrap();
    let snapshot = select(&sources, SNAPSHOT, "1.0.0");
    let preview = sources.preview(&snapshot.selection).unwrap();
    assert!(https.requests().is_empty());
    assert!(!temp.path().join("plugins").exists());
    assert_eq!(sources.confirm(&preview).unwrap(), ImportDisposition::New);
    let grants = temp.path().join("grants");
    let grant_inspect = |package: &rigpanel_plugin_package::loader::Package| {
        let (generation, _) = crate::direct_grants::current(&grants, package).unwrap();
        crate::direct_grants::save(
            &grants,
            package,
            generation,
            crate::plugin_management::PluginPermissions {
                inspect: true,
                ..Default::default()
            },
        )
        .unwrap();
    };
    let is_inspect_granted = |package: &rigpanel_plugin_package::loader::Package| {
        crate::direct_grants::current(&grants, package)
            .unwrap()
            .1
            .inspect
    };
    let registry = crate::Registry::scan(&crate::plugin_dir(&grants));
    let id = &snapshot.entry().plugin_id;
    let first_package = installed_package(&registry, id);
    assert!(!is_inspect_granted(first_package));
    assert_eq!(
        installed_source(&grants, first_package),
        Some(SourceKind::Snapshot)
    );
    // Same local grant primitive as the manager, no device checks or I/O.
    grant_inspect(first_package);
    assert!(is_inspect_granted(first_package));

    let third = add(&sources, "https://community.example/index.json");
    let mut variant = old.clone();
    variant.extend_from_slice(b"-- alternative contents\n");
    let alternative = fixture::entry_json(&variant, "sample.rgp.luau");
    serve_index(
        &sources,
        &https,
        third,
        &[alternative, second.clone()],
        None,
    )
    .unwrap();
    let third_old = select(&sources, third, "1.0.0");
    assert!(third_old.conflict && third_old.problem.is_none());
    assert!(!select(&sources, third, "2.0.0").update);

    let mirror = add_kind(&sources, "https://official-mirror.example/index.json", true);
    serve_index(
        &sources,
        &https,
        mirror,
        &[first.clone(), second.clone(), newer],
        Some(3),
    )
    .unwrap();
    assert!(select(&sources, mirror, "2.0.0").update);
    assert!(!select(&sources, mirror, "9.0.0").update);
    https.push_index(&old, None);
    let same = sources
        .preview(&select(&sources, mirror, "1.0.0").selection)
        .unwrap();
    assert_eq!(
        sources.confirm(&same).unwrap(),
        ImportDisposition::AlreadyImported
    );
    assert!(is_inspect_granted(first_package));
    assert_eq!(
        installed_source(&grants, first_package),
        Some(SourceKind::Snapshot)
    );

    https.push_index(&new, None);
    let update = sources
        .preview(&select(&sources, mirror, "2.0.0").selection)
        .unwrap();
    let back = sources.preview(&snapshot.selection).unwrap();
    assert_eq!(
        back.import().disposition(),
        &ImportDisposition::AlreadyImported
    );
    assert!(matches!(
        sources.confirm(&update),
        Ok(ImportDisposition::Replace { .. })
    ));
    assert!(matches!(
        sources.confirm(&back),
        Err(SourceError::Plugin(ManagementError::Changed))
    ));
    let registry_after = crate::Registry::scan(&crate::plugin_dir(&grants));
    let second_package = installed_package(&registry_after, id);
    assert!(!is_inspect_granted(second_package));
    assert_eq!(
        installed_source(&grants, second_package),
        Some(SourceKind::OfficialMirror)
    );
    drop(sources);

    // Simulate updating just the app-owned directory. Leave the user directory
    // alone; it must retain the exact installed bytes and any current consent.
    grant_inspect(second_package);
    stage_snapshot(&app, 1, &old, &first);
    let sources = open_with(&temp, Some(&app), https.clone(), t, fixture::keys());
    assert!(is_inspect_granted(second_package));
    assert_eq!(source(&sources, OFFICIAL).status, SourceStatus::Disabled);
    let snapshot = select(&sources, SNAPSHOT, "1.0.0");
    let back = sources.preview(&snapshot.selection).unwrap();
    assert!(matches!(
        sources.confirm(&back),
        Ok(ImportDisposition::Replace { .. })
    ));
    assert!(!is_inspect_granted(first_package));
}

#[test]
fn source_edits_and_official_withdrawal_invalidate_unconfirmed_choices() {
    let temp = tempfile::tempdir().unwrap();
    let https = Arc::new(ScriptedHttps::default());
    let sources = open_with(&temp, None, https.clone(), clock(), fixture::keys());
    let (bytes, plugin) = entry("1.0.0");
    serve_index(&sources, &https, OFFICIAL, from_ref(&plugin), Some(1)).unwrap();
    https.push_index(&bytes, None);
    let previous = sources
        .preview(&select(&sources, OFFICIAL, "1.0.0").selection)
        .unwrap();
    serve_index(&sources, &https, OFFICIAL, from_ref(&plugin), Some(2)).unwrap();
    assert!(sources.is_current(previous.selection()));
    serve_index(&sources, &https, OFFICIAL, &[], Some(3)).unwrap();
    assert_eq!(sources.confirm(&previous), Err(SourceError::Changed));

    let id = add(&sources, "https://community.example/index.json");
    serve_index(&sources, &https, id, from_ref(&plugin), None).unwrap();
    https.push_index(&bytes, None);
    let disabled = sources
        .preview(&select(&sources, id, "1.0.0").selection)
        .unwrap();
    sources
        .change(SourceAction::SetEnabled { id, enabled: false })
        .unwrap();
    sources
        .change(SourceAction::SetEnabled { id, enabled: true })
        .unwrap();
    assert_eq!(sources.confirm(&disabled), Err(SourceError::Changed));
    let mut different = bytes.clone();
    different.extend_from_slice(b"\n-- unrelated bytes");
    let changed = fixture::entry_json(&different, "sample.rgp.luau");
    assert_eq!(
        serve_index(&sources, &https, id, &[changed], None),
        Err(SourceError::VersionChanged)
    );
    assert!(sources.is_current(&select(&sources, id, "1.0.0").selection));
    sources
        .change(SourceAction::Edit {
            id,
            url: "https://elsewhere.example/index.json".into(),
            official_mirror: false,
        })
        .unwrap();
    assert!(sources.catalog().unwrap().candidates.is_empty());
    assert!(!temp.path().join("plugins").exists());
}

#[test]
fn cancelling_after_headers_drops_the_response_without_a_body_read_or_publish() {
    let temp = tempfile::tempdir().unwrap();
    let (send, requests) = std::sync::mpsc::channel();
    let sources = open_test(&temp, Arc::new(ControlledHttps(send)), clock());
    let id = add(&sources, "https://third-party.example/index.json");
    let (_, entry) = entry("1.0.0");
    let receive = || {
        requests
            .recv_timeout(std::time::Duration::from_secs(3))
            .unwrap()
    };
    std::thread::scope(|scope| {
        let task = scope.spawn(|| sources.refresh(id));
        let (_, reply) = receive();
        reply
            .send(Box::new(Cursor::new(fixture::index_bytes(&[entry], None))))
            .unwrap();
        task.join().unwrap().unwrap();
    });
    let selection = select(&sources, id, "1.0.0").selection;
    let cancellation = DownloadCancellation::default();
    std::thread::scope(|scope| {
        let task = scope.spawn(|| sources.preview_cancellable(&selection, &cancellation));
        let (url, reply) = receive();
        assert!(url.path().ends_with(".rgp.luau"));
        cancellation.cancel();
        reply.send(Box::new(UnreadBody)).unwrap();
        assert_eq!(
            task.join().unwrap().err(),
            Some(ProtocolError::Cancelled.into())
        );
    });
    assert!(!temp.path().join("plugins").exists());
}

#[test]
fn third_party_cache_survives_304_recovery_bad_json_oversize_and_restart() {
    let temp = tempfile::tempdir().unwrap();
    let https = Arc::new(ScriptedHttps::default());
    let t = clock();
    let sources = open_test(&temp, https.clone(), t.clone());
    let third = add(&sources, "https://community.example/index.json");
    let (_, plugin) = entry("1.0.0");
    https.push_status(304);
    serve_index(&sources, &https, third, &[plugin], None).unwrap();
    assert_eq!(
        https
            .requests()
            .iter()
            .map(|request| request.1.as_deref())
            .collect::<Vec<_>>(),
        [None, None]
    );
    let original = select(&sources, third, "1.0.0").selection;
    drop(sources);

    let sources = open_test(&temp, https.clone(), t.clone());
    assert_eq!(select(&sources, third, "1.0.0").selection, original);
    t.fetch_add(NORMAL_REFRESH, Ordering::SeqCst);
    assert_eq!(source(&sources, third).status, SourceStatus::Stale);
    for (body, error) in [
        (b"{".to_vec(), ProtocolError::InvalidIndex),
        (
            br#"{"payload":{"index_schema_version":1,"plugins":[],"plugins":[]}}"#.to_vec(),
            ProtocolError::InvalidIndex,
        ),
        (
            br#"{"payload":{"index_schema_version":8,"plugins":[]}}"#.to_vec(),
            ProtocolError::UnsupportedIndexVersion,
        ),
        (
            vec![b' '; protocol::MAX_INDEX_BYTES + 1],
            ProtocolError::IndexTooLarge,
        ),
    ] {
        https.push_index(&body, None);
        assert_eq!(sources.refresh(third), Err(error.into()));
        assert!(sources.is_current(&original));
    }
    https.push_status(304);
    sources.refresh(third).unwrap(); // Manual refresh bypasses failure wait.
    assert_eq!(
        https.requests().last().unwrap().1.as_deref(),
        Some("\"index-etag\"")
    );
    let empty = add(&sources, "https://empty.example/index.json");
    https.push_status(304);
    https.push_status(304);
    assert_eq!(
        sources.refresh(empty),
        Err(SourceError::UnusableNotModified)
    );
    assert_eq!(source(&sources, empty).last_verified, None);
}

struct UnreadBody;

impl Read for UnreadBody {
    fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
        panic!("cancelled response body must not be read");
    }
}

type ControlledResponse = (url::Url, std::sync::mpsc::Sender<Box<dyn Read + Send>>);

struct ControlledHttps(std::sync::mpsc::Sender<ControlledResponse>);

impl HttpTransport for ControlledHttps {
    fn get(&self, url: &url::Url, _: Option<&str>) -> Result<HttpResponse, ProtocolError> {
        let (send, wait) = std::sync::mpsc::channel();
        self.0.send((url.clone(), send)).unwrap();
        let body = wait
            .recv_timeout(std::time::Duration::from_secs(3))
            .unwrap();
        Ok(HttpResponse {
            status: 200,
            etag: None,
            location: None,
            content_encoding: None,
            body,
        })
    }
}

#[test]
fn two_refresh_slots_dedupe_and_discard_late_results_after_edit_disable_or_remove() {
    let temp = tempfile::tempdir().unwrap();
    let (send, requests) = std::sync::mpsc::channel();
    let sources = open_test(&temp, Arc::new(ControlledHttps(send)), clock());
    let a = add(&sources, "https://a.example/index.json");
    let b = add(&sources, "https://b.example/index.json");
    let c = add(&sources, "https://c.example/index.json");
    let old = fixture::index_bytes(&[entry("1.0.0").1], None);
    let receive = || {
        requests
            .recv_timeout(std::time::Duration::from_secs(3))
            .unwrap()
    };
    std::thread::scope(|scope| {
        let due = scope.spawn(|| sources.refresh_due());
        let mut pending = [receive(), receive()];
        pending.sort_by(|(a, _), (b, _)| a.cmp(b));
        let [(a_url, a_reply), (b_url, b_reply)] = pending;
        assert_eq!(a_url.host_str(), Some("a.example"));
        assert_eq!(b_url.host_str(), Some("b.example"));
        assert_eq!(sources.refresh(c), Err(SourceError::Busy));
        assert_eq!(sources.refresh(a), Ok(()));
        assert_eq!(source(&sources, a).status, SourceStatus::Refreshing);
        assert_eq!(sources.refresh_due(), 0);
        assert!(requests.try_recv().is_err());
        sources
            .change(SourceAction::SetEnabled {
                id: a,
                enabled: false,
            })
            .unwrap();
        sources
            .change(SourceAction::Edit {
                id: b,
                url: "https://edited.example/index.json".into(),
                official_mirror: false,
            })
            .unwrap();
        // Reverse completion order relative to the selected source order.
        b_reply.send(Box::new(Cursor::new(old.clone()))).unwrap();
        a_reply.send(Box::new(Cursor::new(old.clone()))).unwrap();
        assert_eq!(due.join().unwrap(), 2);
    });
    assert!(sources.catalog().unwrap().candidates.is_empty());
    assert_eq!(source(&sources, a).status, SourceStatus::Disabled);
    assert_eq!(source(&sources, b).status, SourceStatus::NeverRefreshed);
    std::thread::scope(|scope| {
        let run = scope.spawn(|| sources.refresh(c));
        let (_, reply) = receive();
        sources.change(SourceAction::Remove { id: c }).unwrap();
        reply.send(Box::new(Cursor::new(old))).unwrap();
        assert_eq!(run.join().unwrap(), Err(SourceError::Changed));
    });
    assert!(sources.catalog().unwrap().candidates.is_empty());
}

#[test]
fn normalized_duplicate_and_network_source_cap_include_the_builtin_source() {
    let temp = tempfile::tempdir().unwrap();
    let sources = open_test(&temp, Arc::new(ScriptedHttps::default()), clock());
    add(&sources, "https://github.com/TestOrg/Plugins.git/");
    assert_eq!(
        sources.change(SourceAction::Add {
            url: "https://testorg.github.io/Plugins/index.json".into(),
            official_mirror: false
        }),
        Err(SourceError::DuplicateAddress),
    );
    for i in 0..14 {
        add(&sources, &format!("https://example.org/{i}/index.json"));
    }
    assert_eq!(sources.catalog().unwrap().sources.len(), 16);
    assert_eq!(
        sources.change(SourceAction::Add {
            url: "https://overflow.example/index.json".into(),
            official_mirror: false
        }),
        Err(SourceError::TooManySources),
    );
}

#[test]
fn different_local_usb_sets_only_change_local_matches_not_the_requests() {
    let mut recorded = Vec::new();
    for models in [
        vec![(0x7f01, 0x0038), (0x1234, 5678)],
        vec![(0x7f01, 0x0039)],
    ] {
        let temp = tempfile::tempdir().unwrap();
        let https = Arc::new(ScriptedHttps::default());
        let sources = open_test(&temp, https.clone(), clock());
        let id = add(
            &sources,
            "https://public.example/catalog/index.json?scope=public",
        );
        serve_index(&sources, &https, id, &[entry("1.0.0").1], None).unwrap();
        let candidate = select(&sources, id, "1.0.0");
        assert_eq!(candidate.matches(&models), models.len() == 2);
        assert!(!candidate.matches(&[]));
        https.push_status(304);
        sources.refresh(id).unwrap();
        assert!(!temp.path().join("plugins").exists());
        recorded.push(https.requests());
    }
    assert_eq!(recorded[0], recorded[1]);
    assert_eq!(recorded[0].len(), 2); // Just index requests, never an artifact.
    assert_eq!(
        recorded[0][0],
        (
            "https://public.example/catalog/index.json?scope=public".into(),
            None
        )
    );
}

#[test]
fn dual_mode_candidate_matches_second_usb_id_and_excludes_ble() {
    let temp = tempfile::tempdir().unwrap();
    let https = Arc::new(ScriptedHttps::default());
    let sources = open_test(&temp, https.clone(), clock());
    let id = add(
        &sources,
        "https://public.example/catalog/index.json?scope=dual",
    );
    let source = r#"--[[rigpanel
schema_version = 4
version = "0.1.0"
grant_version = 1
plugin_id = "atk.f1-extreme-2"
device = "ATK F1 EXTREME 2.0"
short_name = "F1 Extreme 2.0"
category = "mouse"
power_source = "battery"
[[matches]]
vid = 0x373B
pid = 0x11D8
connection = "wireless_24g"
role = "receiver"
[[matches]]
vid = 0x373B
pid = 0x11E3
connection = "usb"
[[matches]]
vid = 0x373B
pid = 0x11FF
connection = "ble"
[[hid_collections]]
alias = "control"
role = "control"
interface = 1
usage_page = 0xFF02
usage = 0x0002
input_bytes = 17
output_bytes = 17
input_report_id = 0x08
output_report_id = 0x08
[[capabilities]]
id = "device.firmware_version"
type = "firmware_version"
access = "read"
readback = "exact"
]]
return { read = function() return nil end }
"#;
    let entry_json = fixture::entry_json(source.as_bytes(), "atk.rgp.luau");
    serve_index(&sources, &https, id, &[entry_json], None).unwrap();
    let candidate = select(&sources, id, "0.1.0");
    assert!(candidate.matches(&[(0x373B, 0x11E3)]));
    assert!(candidate.matches(&[(0x373B, 0x11D8)]));
    assert!(!candidate.matches(&[(0x373B, 0x11FF)]));
}

#[test]
fn background_refresh_uses_daily_success_and_half_hour_failure_deadlines() {
    let clock = Arc::new(AtomicU64::new(1_000));
    let temp = tempfile::tempdir().unwrap();
    let https = Arc::new(ScriptedHttps::default());
    https.push_index(
        b"{\"payload\":{\"index_schema_version\":1,\"plugins\":[]}}",
        Some("\"v1\""),
    );
    let sources = open_test(&temp, https.clone(), clock.clone());
    sources.refresh_due();
    let id = add(&sources, "https://plugins.example/index.json");
    sources.refresh_due();
    assert_eq!(source(&sources, id).status, SourceStatus::Current);
    assert_eq!(https.requests().len(), 1);
    clock.fetch_add(24 * 60 * 60 - 1, Ordering::SeqCst);
    sources.refresh_due();
    assert_eq!(https.requests().len(), 1);
    clock.fetch_add(1, Ordering::SeqCst);
    https.push_failure();
    sources.refresh_due();
    assert!(matches!(
        source(&sources, id).status,
        SourceStatus::Failed(_)
    ));
    assert_eq!(source(&sources, id).last_verified, Some(1_000));
    clock.fetch_add(30 * 60 - 1, Ordering::SeqCst);
    sources.refresh_due();
    assert_eq!(https.requests().len(), 2);
    clock.fetch_add(1, Ordering::SeqCst);
    https.push_status(304);
    sources.refresh_due();
    assert_eq!(source(&sources, id).status, SourceStatus::Current);
    assert_eq!(https.requests()[2].1.as_deref(), Some("\"v1\""));
}

fn open_with_version(
    temp: &tempfile::TempDir,
    snapshot: Option<&Path>,
    https: Arc<dyn HttpTransport>,
    clock: Arc<AtomicU64>,
    keys: OfficialKeys,
    host_version: &'static str,
) -> PluginSources {
    PluginSources::open_at_version(
        temp.path().join("grants"),
        snapshot,
        keys,
        https,
        Arc::new(move || clock.load(Ordering::SeqCst)),
        host_version,
    )
    .unwrap()
}

fn v3_package_bytes(plugin_id: &str, version: &str) -> Vec<u8> {
    format!(
        r#"--[[rigpanel
schema_version = 3
version = "{version}"
grant_version = 1
plugin_id = "{plugin_id}"
device = "Synthetic Cutover Device"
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
input_bytes = 4
output_bytes = 4
input_report_id = 0x4b
output_report_id = 0x4b

[[settings]]
id = "indicator"
label = "Indicator"
group = "Panel"
type = "bool"
access = "read"
readback = "exact"
]]
return {{ read = function() return true end }}
"#
    )
    .into_bytes()
}

#[test]
fn cutover_0_2_0_host_gate_blocks_old_and_prerelease_hosts_and_allows_cutover_hosts() {
    let demo_bytes = v3_package_bytes("fixture.source-demo", "1.1.0");
    let mut demo_entry = fixture::entry_json(&demo_bytes, "sample.rgp.luau");
    demo_entry["min_rigpanel_version"] = serde_json::json!("0.2.0");

    let pureaural_bytes =
        include_bytes!("../../../../plugins/nicehck-pureaural/candidate/nicehck.pureaural.rgp");
    let mut pureaural_entry = fixture::entry_json(pureaural_bytes, "nicehck.pureaural.rgp");
    pureaural_entry["min_rigpanel_version"] = serde_json::json!("0.2.0");
    let pureaural_0_1_0 = fixture::entry_json(pureaural_bytes, "nicehck.pureaural.rgp");

    for host_version in ["0.1.0", "0.2.0-alpha.1", "0.2.0-rc.1", "0.2.0-rc.1+windows"] {
        let temp = tempfile::tempdir().unwrap();
        let https = Arc::new(ScriptedHttps::default());
        let sources = open_with_version(
            &temp,
            None,
            https.clone(),
            clock(),
            fixture::keys(),
            host_version,
        );
        serve_index(
            &sources,
            &https,
            OFFICIAL,
            &[demo_entry.clone(), pureaural_entry.clone()],
            Some(2),
        )
        .unwrap();
        for id_version in [
            ("fixture.source-demo", "1.1.0"),
            ("nicehck.pureaural", "1.1.0"),
        ] {
            let candidate = sources
                .catalog()
                .unwrap()
                .candidates
                .into_iter()
                .find(|candidate| {
                    candidate.source.id == OFFICIAL
                        && candidate.entry().plugin_id == id_version.0
                        && candidate.entry().version == Version::parse(id_version.1).unwrap()
                })
                .expect("listed cutover candidate");
            assert_eq!(
                candidate.problem,
                Some(CandidateProblem::Compatibility(
                    Incompatibility::RequiresNewerHost
                )),
                "{host_version} -> {}",
                id_version.0
            );
            assert_eq!(
                sources.preview(&candidate.selection).err(),
                Some(SourceError::Incompatible(CandidateProblem::Compatibility(
                    Incompatibility::RequiresNewerHost
                ))),
                "{host_version} -> {}",
                id_version.0
            );
        }
        assert_eq!(https.requests().len(), 1);
        assert!(!temp.path().join("plugins").exists());
    }

    for host_version in ["0.2.0", "0.2.0+windows", "0.2.1-alpha.1", "0.2.1"] {
        let temp = tempfile::tempdir().unwrap();
        let https = Arc::new(ScriptedHttps::default());
        let sources = open_with_version(
            &temp,
            None,
            https.clone(),
            clock(),
            fixture::keys(),
            host_version,
        );
        serve_index(&sources, &https, OFFICIAL, from_ref(&demo_entry), Some(2)).unwrap();
        let candidate = select(&sources, OFFICIAL, "1.1.0");
        assert_eq!(candidate.problem, None, "{host_version}");
        https.push_index(&demo_bytes, None);
        let preview = sources.preview(&candidate.selection).unwrap();
        assert_eq!(
            sources.confirm(&preview).unwrap(),
            ImportDisposition::New,
            "{host_version}"
        );
    }

    let temp = tempfile::tempdir().unwrap();
    let https = Arc::new(ScriptedHttps::default());
    let sources = open_with_version(
        &temp,
        None,
        https.clone(),
        clock(),
        fixture::keys(),
        "0.2.0",
    );
    serve_index(
        &sources,
        &https,
        OFFICIAL,
        from_ref(&pureaural_entry),
        Some(2),
    )
    .unwrap();
    let allowed = select(&sources, OFFICIAL, "1.1.0");
    assert_eq!(allowed.problem, None);
    https.push_index(pureaural_bytes, None);
    let preview = sources.preview(&allowed.selection).unwrap();
    assert_eq!(sources.confirm(&preview).unwrap(), ImportDisposition::New);

    let temp_0_1 = tempfile::tempdir().unwrap();
    let https_0_1 = Arc::new(ScriptedHttps::default());
    let sources_0_1 = open_with_version(
        &temp_0_1,
        None,
        https_0_1.clone(),
        clock(),
        fixture::keys(),
        "0.1.0",
    );
    serve_index(
        &sources_0_1,
        &https_0_1,
        OFFICIAL,
        from_ref(&pureaural_0_1_0),
        Some(1),
    )
    .unwrap();
    let compatible_0_1 = select(&sources_0_1, OFFICIAL, "1.1.0");
    assert_eq!(compatible_0_1.problem, None);
}

#[test]
fn official_cutover_retires_pilot_stops_recommendation_and_enforces_sequence_immutability() {
    let temp = tempfile::tempdir().unwrap();
    let https = Arc::new(ScriptedHttps::default());
    let sources = open_with(&temp, None, https.clone(), clock(), fixture::keys());
    let grants = temp.path().join("grants");

    let pilot_bytes = include_bytes!("../../../../plugins/examples/pureaural-peq-direct.rgp");
    let pilot_entry = fixture::entry_json(pilot_bytes, "pureaural-peq-direct.rgp");

    let pureaural_bytes =
        include_bytes!("../../../../plugins/nicehck-pureaural/candidate/nicehck.pureaural.rgp");
    let mut pureaural_entry = fixture::entry_json(pureaural_bytes, "nicehck.pureaural.rgp");
    pureaural_entry["min_rigpanel_version"] = serde_json::json!("0.2.0");

    let (_, demo_entry) = entry("1.0.0");

    serve_index(&sources, &https, OFFICIAL, from_ref(&pilot_entry), Some(1)).unwrap();
    let pilot = select(&sources, OFFICIAL, "1.0.0");
    assert_eq!(pilot.entry().plugin_id, "example.pureaural-peq-direct");
    assert_eq!(pilot.problem, None);

    https.push_index(pilot_bytes, None);
    let install_preview = sources.preview(&pilot.selection).unwrap();
    assert_eq!(
        sources.confirm(&install_preview).unwrap(),
        ImportDisposition::New
    );

    let registry = crate::Registry::scan(&crate::plugin_dir(&grants));
    let pilot_package = installed_package(&registry, "example.pureaural-peq-direct");
    let (generation, _) = crate::direct_grants::current(&grants, pilot_package).unwrap();
    crate::direct_grants::save(
        &grants,
        pilot_package,
        generation,
        crate::plugin_management::PluginPermissions {
            inspect: true,
            ..Default::default()
        },
    )
    .unwrap();

    https.push_index(pilot_bytes, None);
    let unconfirmed_pilot_preview = sources.preview(&pilot.selection).unwrap();

    serve_index(
        &sources,
        &https,
        OFFICIAL,
        from_ref(&pureaural_entry),
        Some(2),
    )
    .unwrap();
    let cutover_candidates = sources.catalog().unwrap().candidates;
    assert!(
        cutover_candidates
            .iter()
            .all(|c| c.entry().plugin_id != "example.pureaural-peq-direct")
    );
    assert_eq!(
        sources.confirm(&unconfirmed_pilot_preview),
        Err(SourceError::Changed)
    );

    let registry_after_cutover = crate::Registry::scan(&crate::plugin_dir(&grants));
    let retained_pilot = installed_package(&registry_after_cutover, "example.pureaural-peq-direct");
    assert!(
        crate::direct_grants::current(&grants, retained_pilot)
            .unwrap()
            .1
            .inspect
    );

    let pureaural = select(&sources, OFFICIAL, "1.1.0");
    assert_eq!(pureaural.entry().plugin_id, "nicehck.pureaural");
    assert_eq!(
        pureaural.entry().min_rigpanel_version,
        Version::parse("0.2.0").unwrap()
    );
    assert_eq!(pureaural.problem, None);
    https.push_index(pureaural_bytes, None);
    let pureaural_preview = sources.preview(&pureaural.selection).unwrap();
    assert_eq!(
        sources.confirm(&pureaural_preview).unwrap(),
        ImportDisposition::New
    );

    assert_eq!(
        serve_index(&sources, &https, OFFICIAL, from_ref(&pilot_entry), Some(1)),
        Err(SourceError::Rollback)
    );
    assert_eq!(
        serve_index(
            &sources,
            &https,
            OFFICIAL,
            &[pureaural_entry.clone(), demo_entry.clone()],
            Some(2),
        ),
        Err(SourceError::Equivocation)
    );

    let mut mutated_pureaural = pureaural_entry.clone();
    mutated_pureaural["content_sha256"] = serde_json::json!("f".repeat(64));
    assert_eq!(
        serve_index(&sources, &https, OFFICIAL, &[mutated_pureaural], Some(3),),
        Err(SourceError::VersionChanged)
    );

    serve_index(
        &sources,
        &https,
        OFFICIAL,
        &[pureaural_entry.clone(), demo_entry.clone()],
        Some(3),
    )
    .unwrap();
    let batch3 = sources.catalog().unwrap().candidates;
    assert!(
        batch3
            .iter()
            .all(|c| c.entry().plugin_id != "example.pureaural-peq-direct")
    );
    assert_eq!(select(&sources, OFFICIAL, "1.1.0").problem, None);
    assert_eq!(select(&sources, OFFICIAL, "1.0.0").problem, None);

    // 0.1.0 host still gates out 0.2.0 entries via RequiresNewerHost.
    let temp_old = tempfile::tempdir().unwrap();
    let https_old = Arc::new(ScriptedHttps::default());
    let old_sources = open_with_version(
        &temp_old,
        None,
        https_old.clone(),
        clock(),
        fixture::keys(),
        "0.1.0",
    );
    serve_index(
        &old_sources,
        &https_old,
        OFFICIAL,
        &[pureaural_entry, demo_entry],
        Some(3),
    )
    .unwrap();
    assert_eq!(
        select(&old_sources, OFFICIAL, "1.1.0").problem,
        Some(CandidateProblem::Compatibility(
            Incompatibility::RequiresNewerHost
        ))
    );
    assert_eq!(select(&old_sources, OFFICIAL, "1.0.0").problem, None);
}
