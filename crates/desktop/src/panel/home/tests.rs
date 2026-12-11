use std::{
    ffi::OsString,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
};

use rigpanel_platform::{
    Dashboard, DeviceCategory, PowerSource,
    plugin_management::{self, ImportDisposition, PluginPermissions},
    plugin_sources::{
        PluginSources, SourceKind, SourceStatus, artifact_metadata, fixture_sign_index,
        protocol::{HttpResponse, HttpTransport, ProtocolError, Url},
    },
};
use serde_json::{Value, json};

use super::{
    CatalogEmptyState, CatalogSummary, EMPTY_DESCRIPTION, EMPTY_TITLE, EmptyPrimaryAction,
    HeaderInventory, HomeBody, HomeInputs, HomeView, MatchBanner,
};
use crate::panel::{
    grid_columns,
    plugin_management::{PluginLaunch, PluginTab, SourcesPage},
    smoke::model,
};
use gpui_kit::px;

static LOCALAPPDATA_LOCK: Mutex<()> = Mutex::new(());

pub(in crate::panel) struct IsolatedLocalAppData {
    root: PathBuf,
    previous: Option<OsString>,
    _guard: std::sync::MutexGuard<'static, ()>,
}

impl IsolatedLocalAppData {
    pub(in crate::panel) fn new() -> Self {
        let guard = LOCALAPPDATA_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let dir = tempfile::tempdir().expect("create isolated LOCALAPPDATA");
        let root = dir.keep();
        let previous = std::env::var_os("LOCALAPPDATA");
        // SAFETY: Serialized by LOCALAPPDATA_LOCK for tests touching LOCALAPPDATA.
        unsafe {
            std::env::set_var("LOCALAPPDATA", &root);
        }
        Self {
            root,
            previous,
            _guard: guard,
        }
    }

    pub(in crate::panel) fn path(&self) -> &Path {
        &self.root
    }
}

// Windows requires clearing the read-only attribute before deleting temp snapshot fixtures.
#[allow(clippy::permissions_set_readonly_false)]
fn clear_readonly(path: &Path) {
    if let Ok(meta) = fs::symlink_metadata(path) {
        let mut perms = meta.permissions();
        if perms.readonly() {
            perms.set_readonly(false);
            let _ = fs::set_permissions(path, perms);
        }
        if meta.is_dir()
            && let Ok(entries) = fs::read_dir(path)
        {
            for entry in entries.flatten() {
                clear_readonly(&entry.path());
            }
        }
    }
}

impl Drop for IsolatedLocalAppData {
    fn drop(&mut self) {
        // SAFETY: Serialized by LOCALAPPDATA_LOCK for tests touching LOCALAPPDATA.
        unsafe {
            match &self.previous {
                Some(value) => std::env::set_var("LOCALAPPDATA", value),
                None => std::env::remove_var("LOCALAPPDATA"),
            }
        }
        clear_readonly(&self.root);
        let _ = fs::remove_dir_all(&self.root);
    }
}

struct OfflineTransport {
    attempts: AtomicUsize,
}

impl OfflineTransport {
    fn new() -> Self {
        Self {
            attempts: AtomicUsize::new(0),
        }
    }
}

impl HttpTransport for OfflineTransport {
    fn get(&self, _url: &Url, _etag: Option<&str>) -> Result<HttpResponse, ProtocolError> {
        self.attempts.fetch_add(1, Ordering::Relaxed);
        Err(ProtocolError::Network)
    }
}

fn synthetic_package(id: &str, name: &str, vid: u16, pid: u16) -> Vec<u8> {
    format!(
        r#"--[[rigpanel
schema_version = 3
grant_version = 1
version = "1.0.0"
plugin_id = "{id}"
device = "{name}"
short_name = "{name}"
category = "dac_amp"
power_source = "wired_only"

[match]
vid = 0x{vid:04x}
pid = 0x{pid:04x}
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
error("Offline preview and import must not execute Luau")
"#
    )
    .into_bytes()
}

fn write_snapshot(base: &Path, items: &[(&str, &str, u16, u16, &str)]) -> PathBuf {
    const COMMIT: &str = "0123456789abcdef0123456789abcdef01234567";
    let snapshot = base.join("snapshot");
    let staging = base.join("staging");
    fs::create_dir_all(&snapshot).unwrap();
    fs::create_dir_all(&staging).unwrap();
    let mut entries = Vec::<Value>::new();
    for (index, &(id, name, vid, pid, min_host)) in items.iter().enumerate() {
        let bytes = synthetic_package(id, name, vid, pid);
        let filename = format!("pkg-{index}.rgp.luau");
        let staged = staging.join(&filename);
        fs::write(&staged, &bytes).unwrap();
        let meta = artifact_metadata(&staged).unwrap();
        let rel = format!("artifacts/{COMMIT}/{}/{filename}", meta.raw_sha256);
        let dest = snapshot.join(&rel);
        fs::create_dir_all(dest.parent().unwrap()).unwrap();
        fs::write(&dest, &bytes).unwrap();
        let mut perms = fs::metadata(&dest).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&dest, perms).unwrap();
        entries.push(json!({
            "plugin_id": meta.plugin_id,
            "version": meta.version,
            "device": meta.device,
            "short_name": meta.short_name,
            "category": meta.category,
            "match": meta.device_match,
            "format": meta.format.suffix(),
            "download_url": rel,
            "size_bytes": meta.size_bytes,
            "content_sha256": meta.content_sha256,
            "raw_sha256": meta.raw_sha256,
            "schema_version": meta.schema_version,
            "min_rigpanel_version": min_host,
            "verification_status": "offline_checked",
        }));
    }
    let payload = serde_json::to_vec(&json!({
        "index_schema_version": 1,
        "source_id": "rigpanel",
        "sequence": 1,
        "plugins": entries,
    }))
    .unwrap();
    let index_path = snapshot.join("index.json");
    fs::write(&index_path, fixture_sign_index(&payload)).unwrap();
    let mut perms = fs::metadata(&index_path).unwrap().permissions();
    perms.set_readonly(true);
    fs::set_permissions(&index_path, perms).unwrap();
    snapshot
}

fn external_row(
    id: &str,
    vid: u16,
    pid: u16,
    connected_count: usize,
    hash: &str,
) -> rigpanel_platform::ModelRow {
    let mut row = model(
        id,
        id,
        DeviceCategory::DacAmp,
        PowerSource::WiredOnly,
        connected_count,
        false,
    );
    row.vendor_id = vid;
    row.product_id = pid;
    row.content_sha256 = Some(hash.to_owned());
    row
}

#[test]
fn zero_plugins_shows_fixed_copy_omits_count_and_uses_default_actions() {
    let dashboard = Dashboard {
        devices: Vec::new(),
        connected_models: Vec::new(),
    };
    let view = HomeView::resolve(HomeInputs {
        dashboard: Some(&dashboard),
        busy: None,
        scan_error: None,
        home_scan_failed: false,
        rejected_plugins: 0,
        catalog: CatalogSummary {
            available_candidates: 2,
            matching_count: 0,
            ..CatalogSummary::default()
        },
    });
    assert_eq!(view.header, HeaderInventory::Omitted);
    let HomeBody::ZeroPlugins(guide) = view.body else {
        panic!("expected zero-plugin guide, got {:?}", view.body);
    };
    assert_eq!(guide.title, "还没有设备插件");
    assert_eq!(
        guide.description,
        "浏览插件源为设备选装插件，或导入你已有的插件包。"
    );
    assert_eq!(guide.primary, EmptyPrimaryAction::BrowseSources);
    assert_eq!(guide.primary.label(), "浏览插件源");
    assert_eq!(guide.primary.launch(), PluginLaunch::sources(false));
    assert_eq!(
        PluginLaunch::import_local(),
        PluginLaunch {
            tab: PluginTab::Local,
            only_matches: false,
            start_import: true,
        }
    );
}

#[test]
fn matching_candidates_drive_empty_primary_action_and_grid_banner_with_same_filter() {
    let empty_dashboard = Dashboard {
        devices: Vec::new(),
        connected_models: vec![(0xfa61, 0x0071)],
    };
    let catalog = CatalogSummary {
        available_candidates: 1,
        matching_count: 1,
        matching_from_network: 1,
        ..CatalogSummary::default()
    };
    let empty_view = HomeView::resolve(HomeInputs {
        dashboard: Some(&empty_dashboard),
        busy: None,
        scan_error: None,
        home_scan_failed: false,
        rejected_plugins: 0,
        catalog,
    });
    assert_eq!(empty_view.header, HeaderInventory::Omitted);
    let HomeBody::ZeroPlugins(guide) = empty_view.body else {
        panic!("expected zero-plugin guide");
    };
    assert_eq!(guide.title, "还没有设备插件");
    assert_eq!(guide.primary, EmptyPrimaryAction::ViewMatchingPlugins);
    assert_eq!(guide.primary.label(), "查看匹配插件");
    assert_eq!(guide.primary.launch(), PluginLaunch::sources(true));

    let with_card = Dashboard {
        devices: vec![external_row("pkg.one", 0x3302, 0x4322, 1, &"a".repeat(64))],
        connected_models: vec![(0x3302, 0x4322), (0xfa61, 0x0071)],
    };
    let cards_view = HomeView::resolve(HomeInputs {
        dashboard: Some(&with_card),
        busy: None,
        scan_error: None,
        home_scan_failed: false,
        rejected_plugins: 0,
        catalog,
    });
    assert_eq!(cards_view.header, HeaderInventory::Connected(1));
    let HomeBody::Devices {
        match_banner: Some(banner),
        background_scan_failed: false,
        all_offline: false,
    } = cards_view.body
    else {
        panic!(
            "expected compact match banner before device grid, got {:?}",
            cards_view.body
        );
    };
    assert_eq!(banner.matching_count, 1);
    assert_eq!(banner.launch(), guide.primary.launch());
    assert!(banner.launch().only_matches);
    assert_eq!(banner.launch().tab, PluginTab::Sources);
}

#[test]
fn top_bar_counts_physical_devices_across_packages_and_excludes_uninstalled_candidates() {
    // 1 physical device matched by 2 valid imported packages => count 1.
    let one_device_two_packages = Dashboard {
        devices: vec![
            external_row("pkg.first", 0x3302, 0x4322, 1, &"1".repeat(64)),
            external_row("pkg.second", 0x3302, 0x4322, 1, &"2".repeat(64)),
        ],
        connected_models: vec![(0x3302, 0x4322), (0xfa61, 0x0071)],
    };
    let view = HomeView::resolve(HomeInputs {
        dashboard: Some(&one_device_two_packages),
        busy: None,
        scan_error: None,
        home_scan_failed: false,
        rejected_plugins: 0,
        catalog: CatalogSummary {
            available_candidates: 1,
            matching_count: 1,
            matching_from_network: 1,
            ..CatalogSummary::default()
        },
    });
    assert_eq!(view.header, HeaderInventory::Connected(1));
    assert!(matches!(
        view.body,
        HomeBody::Devices {
            match_banner: Some(_),
            ..
        }
    ));

    // 2 physical devices of the same model => count 2.
    let two_same_model = Dashboard {
        devices: vec![
            external_row("pkg.first", 0x3302, 0x4322, 2, &"1".repeat(64)),
            external_row("pkg.second", 0x3302, 0x4322, 2, &"2".repeat(64)),
        ],
        connected_models: vec![(0x3302, 0x4322)],
    };
    let view_two = HomeView::resolve(HomeInputs {
        dashboard: Some(&two_same_model),
        busy: None,
        scan_error: None,
        home_scan_failed: false,
        rejected_plugins: 0,
        catalog: CatalogSummary::default(),
    });
    assert_eq!(view_two.header, HeaderInventory::Connected(2));
}

#[test]
fn home_distinguishes_all_required_states_and_retry_paths() {
    // 1. Initial scan.
    let scanning = HomeView::resolve(HomeInputs {
        dashboard: None,
        busy: Some("正在查找设备…"),
        scan_error: None,
        home_scan_failed: false,
        rejected_plugins: 0,
        catalog: CatalogSummary {
            loading: true,
            ..CatalogSummary::default()
        },
    });
    assert_eq!(scanning.header, HeaderInventory::Busy("正在查找设备…"));
    assert_eq!(scanning.body, HomeBody::InitialScan);

    // 2. Refresh failed (no dashboard).
    let failed = HomeView::resolve(HomeInputs {
        dashboard: None,
        busy: None,
        scan_error: Some("无法读取当前用户的设备插件目录"),
        home_scan_failed: false,
        rejected_plugins: 0,
        catalog: CatalogSummary::default(),
    });
    assert_eq!(failed.header, HeaderInventory::Unconfirmed);
    assert_eq!(
        failed.body,
        HomeBody::RefreshFailed {
            detail: "无法读取当前用户的设备插件目录".into(),
        }
    );

    // 3. Rejected packages with zero loadable plugins.
    let empty_dashboard = Dashboard {
        devices: Vec::new(),
        connected_models: Vec::new(),
    };
    let rejected = HomeView::resolve(HomeInputs {
        dashboard: Some(&empty_dashboard),
        busy: None,
        scan_error: None,
        home_scan_failed: false,
        rejected_plugins: 2,
        catalog: CatalogSummary {
            available_candidates: 0,
            network_source_failed: false,
            ..CatalogSummary::default()
        },
    });
    assert_eq!(rejected.header, HeaderInventory::Omitted);
    let HomeBody::ZeroPlugins(rejected_guide) = rejected.body else {
        panic!("expected zero-plugin guide for rejected packages");
    };
    assert_eq!(rejected_guide.rejected_plugins, 2);
    assert_eq!(
        rejected_guide.catalog_state,
        CatalogEmptyState::EmptyDirectory
    );
    assert_eq!(rejected_guide.title, EMPTY_TITLE);
    assert_eq!(rejected_guide.description, EMPTY_DESCRIPTION);

    // 4. Empty catalog due to network failure => retryable.
    let unavailable = HomeView::resolve(HomeInputs {
        dashboard: Some(&empty_dashboard),
        busy: None,
        scan_error: None,
        home_scan_failed: false,
        rejected_plugins: 0,
        catalog: CatalogSummary {
            available_candidates: 0,
            network_source_failed: true,
            ..CatalogSummary::default()
        },
    });
    let HomeBody::ZeroPlugins(unavailable_guide) = unavailable.body else {
        panic!("expected zero-plugin guide for unavailable catalog");
    };
    assert_eq!(
        unavailable_guide.catalog_state,
        CatalogEmptyState::Unavailable { retryable: true }
    );

    // 5. Loaded plugins, all devices offline.
    let offline_dashboard = Dashboard {
        devices: vec![external_row(
            "pkg.offline",
            0x3302,
            0x4322,
            0,
            &"3".repeat(64),
        )],
        connected_models: Vec::new(),
    };
    let offline = HomeView::resolve(HomeInputs {
        dashboard: Some(&offline_dashboard),
        busy: None,
        scan_error: None,
        home_scan_failed: false,
        rejected_plugins: 0,
        catalog: CatalogSummary::default(),
    });
    assert_eq!(offline.header, HeaderInventory::Connected(0));
    assert_eq!(
        offline.body,
        HomeBody::Devices {
            match_banner: None,
            background_scan_failed: false,
            all_offline: true,
        }
    );

    // 6. Background scan failure keeps cards visible and exposes retry.
    let bg_failed = HomeView::resolve(HomeInputs {
        dashboard: Some(&offline_dashboard),
        busy: None,
        scan_error: None,
        home_scan_failed: true,
        rejected_plugins: 0,
        catalog: CatalogSummary::default(),
    });
    assert_eq!(bg_failed.header, HeaderInventory::Unconfirmed);
    assert_eq!(
        bg_failed.body,
        HomeBody::Devices {
            match_banner: None,
            background_scan_failed: true,
            all_offline: true,
        }
    );
}

#[test]
fn responsive_grid_breakpoints_match_design_spec() {
    assert_eq!(grid_columns(px(520.)), 1);
    assert_eq!(grid_columns(px(639.)), 1);
    assert_eq!(grid_columns(px(640.)), 2);
    assert_eq!(grid_columns(px(1039.)), 2);
    assert_eq!(grid_columns(px(1040.)), 3);
    assert_eq!(grid_columns(px(1280.)), 3);
}

#[test]
fn offline_snapshot_zero_plugin_flow_previews_imports_and_authorizes_separately() {
    let isolated_path;
    {
        let isolated = IsolatedLocalAppData::new();
        isolated_path = isolated.path().to_path_buf();

        let snapshot_dir = write_snapshot(
            isolated.path(),
            &[
                ("offline.matched", "离线匹配设备", 0xfa61, 0x0071, "0.1.0"),
                ("offline.other", "离线其他设备", 0xfa62, 0x0072, "0.1.0"),
                ("offline.too-new", "不兼容设备", 0xfa63, 0x0073, "99.0.0"),
            ],
        );
        let transport = Arc::new(OfflineTransport::new());
        let sources = PluginSources::fixture_with(&snapshot_dir, transport.clone(), || 10_000)
            .expect("open isolated fixture plugin sources");
        // Network refresh fails completely offline, while official snapshot remains usable.
        assert_eq!(sources.refresh_due(), 1);
        assert!(transport.attempts.load(Ordering::Relaxed) >= 1);
        let catalog = sources.catalog().expect("read offline catalog");
        assert!(catalog.sources.iter().any(|source| {
            source.kind == SourceKind::Official && matches!(source.status, SourceStatus::Failed(_))
        }));
        assert!(catalog.sources.iter().any(|source| {
            source.kind == SourceKind::Snapshot && source.status == SourceStatus::Current
        }));

        // Incompatible candidates must not trigger "查看匹配插件".
        let incompatible_only =
            CatalogSummary::analyze(Some(&catalog), false, false, &[(0xfa63, 0x0073)], None);
        assert_eq!(incompatible_only.available_candidates, 2);
        assert_eq!(incompatible_only.matching_count, 0);

        // Step 1: Zero-plugin home sees the matching offline snapshot candidate.
        let connected = vec![(0xfa61, 0x0071)];
        let empty_dashboard = Dashboard {
            devices: Vec::new(),
            connected_models: connected.clone(),
        };
        let summary = CatalogSummary::analyze(
            Some(&catalog),
            false,
            false,
            &connected,
            Some(&empty_dashboard),
        );
        assert_eq!(summary.available_candidates, 2);
        assert_eq!(summary.matching_count, 1);
        assert!(summary.offline_snapshot_only_matches());

        let home = HomeView::resolve(HomeInputs {
            dashboard: Some(&empty_dashboard),
            busy: None,
            scan_error: None,
            home_scan_failed: false,
            rejected_plugins: 0,
            catalog: summary,
        });
        assert_eq!(home.header, HeaderInventory::Omitted);
        let HomeBody::ZeroPlugins(guide) = home.body else {
            panic!("expected zero-plugin state");
        };
        assert_eq!(guide.primary, EmptyPrimaryAction::ViewMatchingPlugins);
        assert!(guide.offline_snapshot_match);

        // Step 2: Entering candidate list from home applies only_matches = true.
        let filtered_page = SourcesPage::for_launch(connected.clone(), guide.primary.launch());
        assert!(filtered_page.only_matches);
        let filtered = filtered_page.visible_candidates(&catalog);
        assert_eq!(filtered.len(), 1);
        assert!(filtered[0].0);
        let matched = filtered[0].1;
        assert_eq!(matched.source.kind, SourceKind::Snapshot);
        assert_eq!(matched.entry().plugin_id, "offline.matched");

        // Browsing without match filter exposes all snapshot entries (including incompatible one for visibility).
        let full_page = SourcesPage::for_launch(connected.clone(), PluginLaunch::sources(false));
        assert!(!full_page.only_matches);
        assert_eq!(full_page.visible_candidates(&catalog).len(), 3);

        // Step 3: User actively initiates offline preview (zero network requests).
        let network_before_preview = transport.attempts.load(Ordering::Relaxed);
        let preview = sources
            .preview(&matched.selection)
            .expect("offline snapshot preview succeeds without network");
        assert_eq!(
            transport.attempts.load(Ordering::Relaxed),
            network_before_preview,
            "offline snapshot preview must not touch the network"
        );
        assert_eq!(preview.source().kind, SourceKind::Snapshot);
        assert_eq!(
            preview.import().summary().content_sha256,
            matched.entry().content_sha256
        );
        // Previewing must not import the package yet.
        assert!(plugin_management::list().unwrap().external.is_empty());

        // Step 4: User explicitly confirms import; permissions remain ungranted.
        assert_eq!(
            sources.confirm(&preview).expect("confirm offline import"),
            ImportDisposition::New
        );
        let list_after_import = plugin_management::list().unwrap();
        assert_eq!(list_after_import.external.len(), 1);
        let imported = &list_after_import.external[0];
        assert_eq!(imported.info.plugin_id, "offline.matched");
        assert_eq!(imported.distribution_source, Some(SourceKind::Snapshot));
        assert_eq!(imported.permissions, PluginPermissions::default());
        assert_eq!(imported.direct_permissions, PluginPermissions::default());

        // Step 5: User separately confirms operation authorization.
        let grant_preview = plugin_management::preview_direct_grant(
            &imported.info.plugin_id,
            &imported.info.content_sha256,
        )
        .expect("preview direct grant");
        let mut requested = PluginPermissions::default();
        requested.settings.read = true;
        plugin_management::set_direct_permissions(&grant_preview, requested)
            .expect("confirm separate read authorization");
        let list_after_grant = plugin_management::list().unwrap();
        assert!(
            list_after_grant.external[0]
                .direct_permissions
                .settings
                .read
        );
        assert!(
            !list_after_grant.external[0]
                .direct_permissions
                .settings
                .adjust
        );
        assert!(
            !list_after_grant.external[0]
                .direct_permissions
                .settings
                .onboard
        );

        // Step 6: Post-import home counts only the imported physical device; another
        // connected model with only an uninstalled candidate drives the compact banner.
        let catalog_after_import = sources.catalog().unwrap();
        let imported_row = external_row(
            "offline.matched",
            0xfa61,
            0x0071,
            1,
            &imported.info.content_sha256,
        );
        let post_dashboard_single = Dashboard {
            devices: vec![imported_row.clone()],
            connected_models: vec![(0xfa61, 0x0071)],
        };
        let post_single = HomeView::resolve(HomeInputs {
            dashboard: Some(&post_dashboard_single),
            busy: None,
            scan_error: None,
            home_scan_failed: false,
            rejected_plugins: 0,
            catalog: CatalogSummary::analyze(
                Some(&catalog_after_import),
                false,
                false,
                &post_dashboard_single.connected_models,
                Some(&post_dashboard_single),
            ),
        });
        assert_eq!(post_single.header, HeaderInventory::Connected(1));
        assert_eq!(
            post_single.body,
            HomeBody::Devices {
                match_banner: None,
                background_scan_failed: false,
                all_offline: false,
            }
        );

        let post_dashboard_with_uninstalled = Dashboard {
            devices: vec![imported_row],
            connected_models: vec![(0xfa61, 0x0071), (0xfa62, 0x0072)],
        };
        let post_with_banner = HomeView::resolve(HomeInputs {
            dashboard: Some(&post_dashboard_with_uninstalled),
            busy: None,
            scan_error: None,
            home_scan_failed: false,
            rejected_plugins: 0,
            catalog: CatalogSummary::analyze(
                Some(&catalog_after_import),
                false,
                false,
                &post_dashboard_with_uninstalled.connected_models,
                Some(&post_dashboard_with_uninstalled),
            ),
        });
        assert_eq!(post_with_banner.header, HeaderInventory::Connected(1));
        assert_eq!(
            post_with_banner.body,
            HomeBody::Devices {
                match_banner: Some(MatchBanner {
                    matching_count: 1,
                    offline_snapshot_only: true,
                }),
                background_scan_failed: false,
                all_offline: false,
            }
        );
    }
    assert!(
        !isolated_path.exists(),
        "isolated LOCALAPPDATA directory must be cleaned up after test"
    );
}

#[test]
fn cold_start_never_refreshed_and_in_flight_retry_stay_in_loading_state() {
    use rigpanel_platform::plugin_sources::{Catalog, SourceError, SourceId, SourceRow};

    let empty_dashboard = Dashboard {
        devices: Vec::new(),
        connected_models: Vec::new(),
    };
    let resolve_state = |catalog: Option<&Catalog>, load_error: bool, in_flight: bool| {
        let summary =
            CatalogSummary::analyze(catalog, load_error, in_flight, &[], Some(&empty_dashboard));
        let view = HomeView::resolve(HomeInputs {
            dashboard: Some(&empty_dashboard),
            busy: None,
            scan_error: None,
            home_scan_failed: false,
            rejected_plugins: 0,
            catalog: summary,
        });
        let HomeBody::ZeroPlugins(guide) = view.body else {
            panic!("expected zero-plugin guide, got {:?}", view.body);
        };
        guide.catalog_state
    };

    let official_id: SourceId = serde_json::from_str("1").unwrap();
    let catalog_with_status = |enabled, status| Catalog {
        sources: vec![SourceRow {
            id: official_id,
            kind: SourceKind::Official,
            url: Some("https://official.example/index.json".into()),
            enabled,
            status,
            last_verified: None,
        }],
        candidates: Vec::new(),
    };

    // Cold start: read() finished before refresh_due() claimed its slot, so catalog
    // reports NeverRefreshed with 0 candidates while checking_due is in flight.
    let cold_start = catalog_with_status(true, SourceStatus::NeverRefreshed);
    assert_eq!(
        resolve_state(Some(&cold_start), false, true),
        CatalogEmptyState::Loading
    );
    // Even if in-flight settles while an enabled source is still NeverRefreshed,
    // it must be retryable rather than falsely labeled an empty directory.
    assert_eq!(
        resolve_state(Some(&cold_start), false, false),
        CatalogEmptyState::Unavailable { retryable: true }
    );

    // Failed source: retryable at rest, immediately switches to Loading while
    // manual retry is in flight (even before HTTP replaces the cached Failed status).
    let failed = catalog_with_status(true, SourceStatus::Failed(SourceError::Storage));
    assert_eq!(
        resolve_state(Some(&failed), false, false),
        CatalogEmptyState::Unavailable { retryable: true }
    );
    assert_eq!(
        resolve_state(Some(&failed), false, true),
        CatalogEmptyState::Loading
    );

    // Load error without catalog: retryable at rest, Loading while start/read retries.
    assert_eq!(
        resolve_state(None, true, false),
        CatalogEmptyState::Unavailable { retryable: true }
    );
    assert_eq!(resolve_state(None, true, true), CatalogEmptyState::Loading);

    // True empty directory: enabled source Current with 0 candidates or disabled source.
    let current_empty = catalog_with_status(true, SourceStatus::Current);
    assert_eq!(
        resolve_state(Some(&current_empty), false, false),
        CatalogEmptyState::EmptyDirectory
    );
    let disabled_empty = catalog_with_status(false, SourceStatus::Disabled);
    assert_eq!(
        resolve_state(Some(&disabled_empty), false, false),
        CatalogEmptyState::EmptyDirectory
    );
}
