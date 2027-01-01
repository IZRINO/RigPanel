use std::{
    cell::Cell,
    collections::{HashMap, HashSet},
    process::ExitCode,
    rc::Rc,
    time::Duration,
};

use gpui_kit::component::{Disableable, IconName, Theme, ThemeMode, WindowExt as _, label::Label};
use gpui_kit::{prelude::*, *};
use rigpanel_platform::{
    AutomationHost, AutomationSnapshot, CapabilityError, Dashboard, EqPreset, Inspection,
    LinkageRuleStore, MacroLibrary, MacroLibraryEntry, MacroReleaseReason, ModelRow, Observation,
    OnlineDeviceSurface, PlatformError, ProfileStore, Reason,
    plugin_management::{self as plugins, DirectGrantPreview, PluginPermissions},
};
use rigpanel_presentation as text;

use crate::{
    app_settings::{AppSettings, AppSettingsStore, ThemePreference},
    lifecycle::{Lifecycle, PrimaryInstance},
    theme::{self, BODY, CAPTION, Palette},
};

pub(crate) mod app_preferences;
mod automation;
pub(crate) mod battery;
mod cards;
mod checkbox;
mod controls;
mod debug_output;
mod direct_consent;
pub(crate) mod home;
mod id;
pub(crate) mod illustrations;
pub(crate) mod macros;
pub(crate) mod plugin_management;
mod plugin_sources;
pub(crate) mod profiles;
mod rail;
mod readbacks;
mod sanitize;
mod selection;
mod shell;
pub(crate) use shell::reveal_on_focus;
mod slider;
#[cfg(test)]
mod smoke;
mod titlebar;

use app_preferences::Preferences;
use cards::CardTelemetry;
use controls::{
    BackToDevices, ControlReadPermissionChanged, ReadRecovery, SettingsPanel, TargetStateUnknown,
};
use debug_output::{DebugOutput, DebugTicket, LiveOperation, LiveOutcome};
use home::{CatalogSummary, HeaderInventory, HomeBody, HomeInputs, HomeView};
use plugin_management::{FixturePaths, PluginLaunch, PluginManagement, PluginManagementEvent};
use plugin_sources::SourceService;
use rail::{ActiveRoute, RailDestination};
use readbacks::{ReadEvidence, Scope};
use shell::PageShell;
use theme::controls::{Button, NoticeBar, NoticeTone, page_heading, topbar_success_badge};

actions!(rigpanel, [RefreshDevices]);

pub(crate) fn open(
    primary: PrimaryInstance,
    minimized: bool,
    platform_ctx: Option<rigpanel_platform::PlatformContext>,
) -> ExitCode {
    let store = AppSettingsStore::current_user(
        platform_ctx
            .as_ref()
            .map(rigpanel_platform::PlatformContext::data_dir),
    );
    let loaded = store.load();
    let settings = loaded.settings.clone();
    run(
        move |window, cx| Panel::new(window, cx, Preferences::new(store, loaded), platform_ctx),
        None,
        &primary,
        settings,
        minimized,
    )
}

fn run(
    make_panel: impl FnOnce(&mut Window, &mut Context<Panel>) -> Panel + 'static,
    forced_theme: Option<ThemeMode>,
    primary: &PrimaryInstance,
    settings: AppSettings,
    requested_minimized: bool,
) -> ExitCode {
    let failed = Rc::new(Cell::new(false));
    let failed_on_start = Rc::clone(&failed);
    let theme_preference = settings.theme;
    let initial_low_threshold = settings.taskbar_low_battery_threshold;
    let app = gpui_kit::application().with_assets(illustrations::DeviceAssets);
    let lifecycle = Lifecycle::new(primary, settings);
    let window_lifecycle = lifecycle.clone();
    app.run(move |cx| {
        gpui_kit::init(cx);
        // Installing the custom palettes also syncs the current system appearance.
        theme::install(cx);
        theme::set_low_battery_threshold(initial_low_threshold);
        if let Some(mode) = forced_theme.or_else(|| manual_theme(theme_preference)) {
            Theme::change(mode, None, cx);
        }
        cx.bind_keys([
            KeyBinding::new("f5", RefreshDevices, Some("RigPanelDevices")),
            KeyBinding::new("ctrl-r", RefreshDevices, Some("RigPanelDevices")),
        ]);
        controls::bind_keys(cx);
        app_preferences::bind_keys(cx);
        plugin_management::bind_keys(cx);
        let starts_hidden = window_lifecycle.starts_hidden(requested_minimized);
        let options = WindowOptions {
            show: !starts_hidden,
            focus: !starts_hidden,
            titlebar: Some(titlebar::titlebar_options()),
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(960.), px(700.)),
                cx,
            ))),
            window_min_size: Some(size(px(520.), px(400.))),
            ..Default::default()
        };
        cx.on_window_closed(|cx, _| {
            crate::lifecycle::trigger_macro_release_all(MacroReleaseReason::WindowClose);
            if cx.windows().is_empty() {
                cx.quit();
            }
        })
        .detach();
        let open = gpui_kit::open_window(options, cx, move |window, cx| {
            window_lifecycle.attach_window(window, cx, starts_hidden);
            let hide_lifecycle = window_lifecycle.clone();
            let panel = cx.new(|cx| {
                let mut panel = make_panel(window, cx);
                panel.window_hidden = starts_hidden;
                if starts_hidden && panel.device_images.release_all(cx) {
                    panel.device_images_released = true;
                }
                if window_lifecycle.tray_unavailable() {
                    panel.set_notice(
                        Some(Notice::error(
                            "系统托盘不可用",
                            "Windows 未能显示 RigPanel 托盘图标。应用保留在任务栏，关闭窗口将退出；请检查系统通知区域设置或重启资源管理器后重试。"
                                .into(),
                        )),
                        cx,
                    );
                }
                panel.lifecycle = Some(window_lifecycle);
                panel.forced_theme = forced_theme;
                panel.sync_tray_battery(cx);
                panel
            });
            let hide_weak = panel.downgrade();
            let hide_executor = cx.foreground_executor().clone();
            let hide_app = cx.to_async();
            hide_lifecycle.set_on_hide(move || {
                let weak = hide_weak.clone();
                let mut app = hide_app.clone();
                hide_executor
                    .spawn(async move {
                        let _ = weak.update(&mut app, |panel, cx| {
                            panel.handle_window_hidden(cx);
                        });
                    })
                    .detach();
            });
            let open_weak = panel.downgrade();
            let open_executor = cx.foreground_executor().clone();
            let open_handle = window.window_handle();
            let open_app = cx.to_async();
            hide_lifecycle.set_on_open_device(move |plugin_id| {
                let weak = open_weak.clone();
                let mut app = open_app.clone();
                open_executor
                    .spawn(async move {
                        let _ = open_handle.update(&mut app, |_, window, cx| {
                            let _ = weak.update(cx, |panel, cx| {
                                panel.open_device_from_taskbar(&plugin_id, window, cx);
                            });
                        });
                    })
                    .detach();
            });
            let pause_weak = panel.downgrade();
            let pause_executor = cx.foreground_executor().clone();
            let pause_app = cx.to_async();
            hide_lifecycle.set_on_system_paused(move |paused| {
                let weak = pause_weak.clone();
                let mut app = pause_app.clone();
                pause_executor
                    .spawn(async move {
                        let _ = weak.update(&mut app, |panel, cx| {
                            panel.set_system_paused_from_taskbar(paused, cx);
                            panel.set_macro_global_paused(
                                paused,
                                paused.then_some(MacroReleaseReason::GlobalPause),
                                cx,
                            );
                        });
                    })
                    .detach();
            });
            let weak = panel.downgrade();
            window
                .observe_window_appearance(move |window, cx| {
                    if let Some(panel) = weak.upgrade() {
                        let system = ThemeMode::from(window.appearance());
                        panel.update(cx, |panel, cx| {
                            panel.handle_system_appearance_change(system, window, cx);
                        });
                    }
                })
                .detach();
            panel
        });
        cx.spawn(async move |cx| {
            if let Err(err) = open.await {
                eprintln!("未能打开 RigPanel 窗口：{err}");
                failed_on_start.set(true);
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
    });
    crate::lifecycle::trigger_macro_release_all(MacroReleaseReason::Shutdown);
    lifecycle.shutdown();
    if failed.get() {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn manual_theme(preference: ThemePreference) -> Option<ThemeMode> {
    match preference {
        ThemePreference::System => None,
        ThemePreference::Light => Some(ThemeMode::Light),
        ThemePreference::Dark => Some(ThemeMode::Dark),
    }
}

pub(crate) fn resolve_theme_mode(
    forced: Option<ThemeMode>,
    preference: ThemePreference,
    system: ThemeMode,
) -> ThemeMode {
    forced
        .or_else(|| manual_theme(preference))
        .unwrap_or(system)
}

enum Command {
    Refresh,
    SetDirectPermission {
        preview: Box<DirectGrantPreview>,
        selected: PluginPermissions,
    },
    Inspect(Box<ModelRow>),
}

fn refresh_home_snapshot(
    ctx: Option<&rigpanel_platform::PlatformContext>,
) -> (Result<Dashboard, PlatformError>, usize) {
    let Some(ctx) = ctx else {
        return (Err(PlatformError::MissingLocalData), 0);
    };
    let dashboard = rigpanel_platform::refresh_with(ctx);
    let rejected_plugins = if dashboard.is_ok() {
        rigpanel_platform::plugin_management::list_with(ctx)
            .map(|list| list.rejected.len())
            .unwrap_or(0)
    } else {
        0
    };
    (dashboard, rejected_plugins)
}

impl Command {
    fn pending(&self) -> &'static str {
        match self {
            Self::Refresh => "正在查找设备…",
            Self::SetDirectPermission { .. } => "正在更新设备控制权限…",
            Self::Inspect(_) => "正在检测设备状态…",
        }
    }

    fn execute(self, ctx: Option<&rigpanel_platform::PlatformContext>) -> Update {
        match self {
            Self::Refresh => {
                let (dashboard, rejected_plugins) = refresh_home_snapshot(ctx);
                Update::Snapshot(dashboard, rejected_plugins, None)
            }
            Self::SetDirectPermission { preview, selected } => {
                let Some(ctx) = ctx else {
                    return Update::Notice(Notice::error(
                        "未能更新设备控制权限",
                        rigpanel_platform::plugin_management::ManagementError::LocalData
                            .to_string(),
                    ));
                };
                match plugins::set_direct_permissions_with(ctx, &preview, selected) {
                    Ok(()) => {
                        let (dashboard, rejected_plugins) = refresh_home_snapshot(Some(ctx));
                        Update::Snapshot(dashboard, rejected_plugins, Some("设备控制权限已更新"))
                    }
                    Err(err) => {
                        Update::Notice(Notice::error("未能更新设备控制权限", err.to_string()))
                    }
                }
            }
            Self::Inspect(row) => {
                let result = match ctx {
                    Some(ctx) => rigpanel_platform::inspect_direct_for_model_with(ctx, &row),
                    None => Err(rigpanel_platform::CapabilityError::GrantUnavailable),
                }
                .and_then(|report| Ok((text::inspection(&report)?, report)));
                let (dashboard, rejected_plugins) = refresh_home_snapshot(ctx);
                Update::Inspection {
                    row,
                    dashboard,
                    rejected_plugins,
                    result,
                }
            }
        }
    }
}

enum Update {
    Snapshot(
        Result<Dashboard, PlatformError>,
        usize,
        Option<&'static str>,
    ),
    Inspection {
        row: Box<ModelRow>,
        dashboard: Result<Dashboard, PlatformError>,
        rejected_plugins: usize,
        result: Result<(String, Inspection), rigpanel_platform::CapabilityError>,
    },
    Notice(Notice),
}

struct Notice {
    title: &'static str,
    detail: String,
    error: bool,
}

impl Notice {
    fn info(title: &'static str, detail: String) -> Self {
        Self {
            title,
            detail,
            error: false,
        }
    }

    fn error(title: &'static str, detail: String) -> Self {
        Self {
            title,
            detail,
            error: true,
        }
    }

    fn render(&self, id: &'static str, dismiss: Button, _cx: &App) -> impl IntoElement {
        let tone = if self.error {
            NoticeTone::Danger
        } else {
            NoticeTone::Online
        };
        NoticeBar::new(id, tone, self.title)
            .detail(self.detail.clone())
            .dismiss(dismiss)
    }
}

fn grid_columns(width: Pixels) -> usize {
    if width >= px(1040.) {
        3
    } else if width >= px(640.) {
        2
    } else {
        1
    }
}

fn model<'a>(dashboard: &'a Dashboard, id: &str) -> Option<&'a ModelRow> {
    dashboard.devices.iter().find(|row| row.plugin_id == id)
}

fn same_connection(before: &ModelRow, after: &ModelRow) -> bool {
    before.connected
        && after.connected
        && before.connected_count == after.connected_count
        && before.content_sha256 == after.content_sha256
        && before.connection_epoch.is_some()
        && before.connection_epoch == after.connection_epoch
}

fn retain_connected(
    telemetry: &mut HashMap<String, CardTelemetry>,
    before: Option<&Dashboard>,
    after: &Dashboard,
    recovery: &ReadRecovery,
) {
    telemetry.retain(|id, cache| {
        let Some(row) = model(after, id).filter(|row| !recovery.required(row)) else {
            return false;
        };
        let unchanged = before
            .and_then(|before| model(before, id))
            .is_some_and(|previous| same_connection(previous, row));
        cache.retain_for(row, unchanged);
        !cache.is_empty()
    });
}

fn home_snapshot_changed(before: &Dashboard, after: &Dashboard) -> bool {
    before.connected_models != after.connected_models
        || before.devices.len() != after.devices.len()
        || before
            .devices
            .iter()
            .zip(&after.devices)
            .any(|(before, after)| {
                before.plugin_id != after.plugin_id
                    || before.content_sha256 != after.content_sha256
                    || before.connected != after.connected
                    || before.connected_count != after.connected_count
                    || before.connection_epoch != after.connection_epoch
                    || before.hid_topology != after.hid_topology
                    || before.direct_permissions != after.direct_permissions
                    || before.direct_authorization != after.direct_authorization
                    || before.direct_read_authorization != after.direct_read_authorization
                    || before.direct_inspect_authorization != after.direct_inspect_authorization
            })
}

fn discard_uncertain_model(
    telemetry: &mut HashMap<String, CardTelemetry>,
    dashboard: Option<&Dashboard>,
    target: &TargetStateUnknown,
) {
    if let Some(dashboard) = dashboard {
        for row in &dashboard.devices {
            if target.affects(row) {
                telemetry.remove(&row.plugin_id);
            }
        }
    }
}

struct TelemetryPresetTarget {
    plugin_id: String,
    content_sha256: Option<String>,
}

fn telemetry_preset_targets(
    dashboard: Option<&Dashboard>,
    telemetry: &HashMap<String, CardTelemetry>,
    recovery: &ReadRecovery,
    synthetic: bool,
) -> Vec<TelemetryPresetTarget> {
    let Some(dashboard) = dashboard else {
        return Vec::new();
    };
    dashboard
        .devices
        .iter()
        .filter(|row| !synthetic || !row.plugin_id.starts_with("fixture."))
        .filter(|row| !recovery.required(row))
        .filter(|row| {
            telemetry
                .get(&row.plugin_id)
                .is_some_and(|cache| cache.has_confirmed_eq(row))
        })
        .map(|row| TelemetryPresetTarget {
            plugin_id: row.plugin_id.clone(),
            content_sha256: row.content_sha256.clone(),
        })
        .collect()
}

fn apply_loaded_telemetry_presets(
    dashboard: Option<&Dashboard>,
    telemetry: &mut HashMap<String, CardTelemetry>,
    recovery: &ReadRecovery,
    loaded: Vec<(String, Option<String>, Vec<EqPreset>)>,
) -> bool {
    let Some(dashboard) = dashboard else {
        return false;
    };
    let mut changed = false;
    for (plugin_id, expected_sha256, presets) in loaded {
        let Some(row) = model(dashboard, &plugin_id) else {
            continue;
        };
        if recovery.required(row) || row.content_sha256 != expected_sha256 {
            continue;
        }
        if let Some(cache) = telemetry.get_mut(&plugin_id)
            && cache.has_confirmed_eq(row)
            && cache.update_eq_presets(presets)
        {
            changed = true;
        }
    }
    changed
}

struct Panel {
    dashboard: Option<Dashboard>,
    busy: Option<&'static str>,
    notice: Option<Notice>,
    notice_clear_task: Option<Task<()>>,
    scan_error: Option<String>,
    rejected_plugins: usize,
    telemetry: HashMap<String, CardTelemetry>,
    telemetry_presets_revision: u64,
    home_readback_watch: Option<Task<()>>,
    home_scan_failed: bool,
    device_images: illustrations::DeviceImages,
    device_images_released: bool,
    window_hidden: bool,
    battery: battery::Monitor,
    prompted_controls: HashSet<(String, Option<String>)>,
    read_recovery: ReadRecovery,
    focus: FocusHandle,
    settings: Option<Entity<SettingsPanel>>,
    _settings_events: Option<[Subscription; 3]>,
    lifecycle: Option<Lifecycle>,
    preferences: Option<Preferences>,
    forced_theme: Option<ThemeMode>,
    app_settings_open: bool,
    app_settings_focus: FocusHandle,
    profiles_open: bool,
    macros_open: bool,
    profiles_page: Option<Entity<profiles::ProfilesPage>>,
    _profiles_events: Option<Subscription>,
    macros_page: Option<Entity<macros::MacrosPage>>,
    automation_host: Option<std::sync::Arc<AutomationHost>>,
    automation_watch: Option<automation::SnapshotWatch>,
    automation_report_subs: automation::ReportSubscriptionState,
    _macro_release_guard: Option<crate::lifecycle::ReleaseHookGuard>,
    assigned_macro_sets: std::collections::BTreeSet<String>,
    latest_surfaces: Vec<OnlineDeviceSurface>,
    surfaces_revision: u64,
    preloaded_profiles: Option<(
        Vec<rigpanel_platform::GlobalProfile>,
        Vec<rigpanel_platform::LinkageRule>,
    )>,
    preloaded_macros: Option<Vec<MacroLibraryEntry>>,
    latest_automation_snapshot: Option<AutomationSnapshot>,
    license_details: Option<Entity<app_preferences::LicenseText>>,
    plugin_management: Option<Entity<PluginManagement>>,
    _plugin_management_events: Option<Subscription>,
    plugin_refresh_pending: bool,
    plugin_sources: Entity<SourceService>,
    debug_output: Entity<DebugOutput>,
    fixture_paths: Entity<FixturePaths>,
    platform_ctx: Option<rigpanel_platform::PlatformContext>,
    #[cfg(test)]
    synthetic: bool,
    #[cfg(test)]
    simulated_system_appearance: Option<ThemeMode>,
    #[cfg(test)]
    _smoke_tasks: Vec<Task<()>>,
}

fn start_live_debug(
    output: &Entity<DebugOutput>,
    operation: LiveOperation,
    cx: &mut App,
) -> DebugTicket {
    output.update(cx, |output, cx| {
        let ticket = output.start_live(operation);
        cx.notify();
        ticket
    })
}

fn finish_live_debug(
    output: &Entity<DebugOutput>,
    ticket: DebugTicket,
    outcome: LiveOutcome,
    cx: &mut App,
) {
    output.update(cx, |output, cx| {
        if output.finish_live(ticket, outcome) {
            cx.notify();
        }
    });
}

fn inspection_debug_result(
    result: &Result<(String, Inspection), CapabilityError>,
    available: bool,
) -> Result<(), CapabilityError> {
    let (_, report) = result.as_ref().map_err(|&error| error)?;
    if !available {
        return Err(CapabilityError::TargetInvalid);
    }
    report.observations.iter().try_for_each(|state| {
        let reason = match state.result {
            Observation::Known(_) => return Ok(()),
            Observation::Unknown(reason) | Observation::Unavailable(reason) => reason,
        };
        Err(match reason {
            Reason::IncompleteInventory => CapabilityError::EnumerationFailed,
            Reason::Disconnected | Reason::ControlCollectionUnverified => {
                CapabilityError::TargetInvalid
            }
            Reason::ControlCollectionAmbiguous => CapabilityError::TargetAmbiguous,
            Reason::InvalidReadback => CapabilityError::InvalidResponse,
            Reason::NoResponse => CapabilityError::TimedOut,
            Reason::ReadFailed => CapabilityError::WorkerFailed,
        })
    })
}

impl Panel {
    fn set_notice(&mut self, notice: Option<Notice>, cx: &mut Context<Self>) {
        self.notice_clear_task = None;
        let transient_success = notice
            .as_ref()
            .is_some_and(|n| !n.error && n.detail.is_empty());
        self.notice = notice;
        if transient_success {
            let executor = cx.background_executor().clone();
            self.notice_clear_task = Some(cx.spawn(async move |view, cx| {
                executor.timer(Duration::from_secs(5)).await;
                let _ = view.update(cx, |panel, cx| {
                    if panel
                        .notice
                        .as_ref()
                        .is_some_and(|n| !n.error && n.detail.is_empty())
                    {
                        panel.notice = None;
                        panel.notice_clear_task = None;
                        cx.notify();
                    }
                });
            }));
        }
    }

    fn handle_window_hidden(&mut self, cx: &mut Context<Self>) {
        self.window_hidden = true;
        self.home_readback_watch = None;
        if let Some(settings) = &self.settings {
            settings.update(cx, |settings, cx| {
                settings.release_viewport_gpu(cx);
                settings.release_surface_images(cx);
            });
        }
        if self.device_images.release_all(cx) {
            self.device_images_released = true;
        }
        cx.notify();
    }

    fn set_lifecycle_settings(&self, settings: AppSettings) {
        if let Some(lifecycle) = &self.lifecycle {
            lifecycle.set_settings(settings);
        }
    }

    fn set_lifecycle_settings_saving(&self, saving: bool) {
        if let Some(lifecycle) = &self.lifecycle {
            lifecycle.set_settings_saving(saving);
        }
    }

    fn tray_unavailable(&self) -> bool {
        self.lifecycle
            .as_ref()
            .is_some_and(Lifecycle::tray_unavailable)
    }

    fn set_tray_battery(&self, snapshots: &[battery::BatteryDeviceSnapshot]) {
        if let Some(lifecycle) = &self.lifecycle {
            lifecycle.set_battery(snapshots);
        }
    }

    fn open_device_from_taskbar(
        &mut self,
        plugin_id: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.rail_navigation_blocked(window, cx) {
            return;
        }
        if self
            .settings
            .as_ref()
            .is_some_and(|settings| settings.read(cx).plugin_id() == plugin_id)
        {
            return;
        }
        if let Some(settings) = self.settings.take() {
            self._settings_events = None;
            settings.update(cx, |settings, cx| {
                settings.release_viewport_gpu(cx);
                settings.release_surface_images(cx);
            });
            self.commit_leaving_settings(&settings, cx);
        }
        if let Some(page) = self.plugin_management.take() {
            self._plugin_management_events = None;
            page.update(cx, |page, cx| page.cancel_before_leave(cx));
        }
        if self.app_settings_open {
            self.app_settings_open = false;
            self.license_details = None;
        }
        self.profiles_open = false;
        self.macros_open = false;
        if let Some(row) = self
            .dashboard
            .as_ref()
            .and_then(|dashboard| model(dashboard, plugin_id))
            .filter(|row| row.settings_available())
        {
            self.open_settings(plugin_id, row.content_sha256.clone(), window, cx);
        } else {
            self.focus.focus(window, cx);
            self.request_plugin_catalog_refresh(cx);
        }
        cx.notify();
    }

    fn ask_direct(
        &mut self,
        id: &str,
        expected_sha256: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() {
            return;
        }
        let Some(_row) = self
            .dashboard
            .as_ref()
            .and_then(|dashboard| model(dashboard, id))
            .filter(|row| {
                row.content_sha256.as_deref() == Some(expected_sha256)
                    && row.connected
                    && row.direct_available != PluginPermissions::default()
            })
        else {
            return;
        };
        #[cfg(test)]
        if self.synthetic && _row.plugin_id.starts_with("fixture.") {
            let preview = smoke::direct_preview(_row);
            self.confirm_direct(preview, window, cx);
            return;
        }
        self.home_readback_watch = None;
        self.busy = Some("正在核对控制权限范围…");
        let id = id.to_owned();
        let hash = expected_sha256.to_owned();
        let ctx = self.platform_ctx.clone();
        let work = cx.background_executor().spawn(async move {
            let ctx = ctx
                .as_ref()
                .ok_or(rigpanel_platform::plugin_management::ManagementError::LocalData)?;
            plugins::preview_direct_grant_with(ctx, &id, &hash)
        });
        cx.spawn_in(window, async move |view, cx| {
            let preview = work.await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.busy = None;
                match preview {
                    Ok(preview) => view.confirm_direct(preview, window, cx),
                    Err(err) => {
                        view.set_notice(
                            Some(Notice::error("未能核对控制权限", err.to_string())),
                            cx,
                        );
                        view.refresh_plugin_catalog_when_idle(cx);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn confirm_direct(
        &mut self,
        preview: DirectGrantPreview,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.weak_entity();
        let grant = preview.clone();
        direct_consent::open(
            preview,
            move |selected, _, cx| {
                if let Some(selected) = selected {
                    let _ = view.update(cx, |view, cx| {
                        view.begin(
                            Command::SetDirectPermission {
                                preview: Box::new(grant.clone()),
                                selected,
                            },
                            cx,
                        );
                    });
                }
            },
            window,
            cx,
        );
    }

    fn empty(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let plugin_sources = cx.new(|_| SourceService::default());
        cx.observe(&plugin_sources, |_, _, cx| cx.notify()).detach();
        Self {
            dashboard: None,
            busy: None,
            notice: None,
            notice_clear_task: None,
            scan_error: None,
            rejected_plugins: 0,
            telemetry: HashMap::new(),
            telemetry_presets_revision: 0,
            home_readback_watch: None,
            home_scan_failed: false,
            device_images: illustrations::DeviceImages::default(),
            device_images_released: false,
            window_hidden: false,
            battery: battery::Monitor::default(),
            prompted_controls: HashSet::new(),
            read_recovery: ReadRecovery::default(),
            focus,
            settings: None,
            _settings_events: None,
            lifecycle: None,
            preferences: None,
            forced_theme: None,
            app_settings_open: false,
            app_settings_focus: cx.focus_handle(),
            profiles_open: false,
            macros_open: false,
            profiles_page: None,
            _profiles_events: None,
            macros_page: None,
            automation_host: None,
            automation_watch: None,
            automation_report_subs: automation::ReportSubscriptionState::default(),
            _macro_release_guard: None,
            assigned_macro_sets: std::collections::BTreeSet::new(),
            latest_surfaces: Vec::new(),
            surfaces_revision: 0,
            preloaded_profiles: None,
            preloaded_macros: None,
            latest_automation_snapshot: None,
            license_details: None,
            plugin_management: None,
            _plugin_management_events: None,
            plugin_refresh_pending: false,
            plugin_sources,
            debug_output: cx.new(|_| DebugOutput::default()),
            fixture_paths: cx.new(|_| FixturePaths::default()),
            platform_ctx: None,
            #[cfg(test)]
            synthetic: false,
            #[cfg(test)]
            simulated_system_appearance: None,
            #[cfg(test)]
            _smoke_tasks: Vec::new(),
        }
    }

    fn new(
        window: &mut Window,
        cx: &mut Context<Self>,
        preferences: Preferences,
        platform_ctx: Option<rigpanel_platform::PlatformContext>,
    ) -> Self {
        let mut panel = Self::empty(window, cx);
        panel.preferences = Some(preferences);
        panel.platform_ctx = platform_ctx.clone();
        panel.plugin_sources.update(cx, |service, cx| {
            service.start(
                move || {
                    let ctx = platform_ctx
                        .as_ref()
                        .ok_or(rigpanel_platform::plugin_sources::SourceError::LocalData)?;
                    rigpanel_platform::plugin_sources::PluginSources::open_with(ctx)
                },
                cx,
            )
        });
        panel.start_automation_host(cx);
        panel.begin(Command::Refresh, cx);
        panel
    }

    fn open_plugin_management(
        &mut self,
        launch: PluginLaunch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.app_settings_open = false;
        self.license_details = None;
        let connected = self.connected_models().to_vec();
        let developer_mode = self.app_settings().developer_mode;
        let platform_ctx = self.platform_ctx.clone();
        let page = cx.new(|cx| {
            PluginManagement::new(
                self.debug_output.clone(),
                self.fixture_paths.clone(),
                self.plugin_sources.clone(),
                platform_ctx,
                connected,
                launch,
                developer_mode,
                window,
                cx,
            )
        });
        self._plugin_management_events = Some(cx.subscribe_in(
            &page,
            window,
            |view, _, event: &PluginManagementEvent, window, cx| match event {
                PluginManagementEvent::Close => {
                    view.plugin_management = None;
                    view._plugin_management_events = None;
                    view.focus.focus(window, cx);
                    view.request_plugin_catalog_refresh(cx);
                    cx.notify();
                }
                PluginManagementEvent::CatalogChanged => {
                    view.prompted_controls.clear();
                    view.battery_catalog_changed(cx);
                    view.request_plugin_catalog_refresh(cx);
                }
                PluginManagementEvent::RefreshDevices => {
                    view.request_plugin_catalog_refresh(cx);
                }
                PluginManagementEvent::RetrySources => {
                    view.retry_plugin_sources(cx);
                }
            },
        ));
        self.plugin_management = Some(page);
        cx.notify();
    }

    fn sync_developer_mode(&mut self, enabled: bool, cx: &mut Context<Self>) {
        if let Some(page) = &self.plugin_management {
            page.update(cx, |page, cx| page.set_developer_mode(enabled, cx));
        }
    }

    fn rail_navigation_blocked(&self, window: &mut Window, cx: &mut App) -> bool {
        window.has_active_dialog(cx)
            || window.has_active_sheet(cx)
            || self.busy.is_some()
            || self.app_settings_saving()
            || self
                .settings
                .as_ref()
                .is_some_and(|s| s.read(cx).blocks_exit())
            || self
                .plugin_management
                .as_ref()
                .is_some_and(|p| p.read(cx).blocks_exit())
    }

    fn start_automation_host(&mut self, cx: &mut Context<Self>) {
        let Some(ctx) = self.platform_ctx.clone() else {
            return;
        };
        let watch = automation::SnapshotWatch::new();
        let watch_tx = watch.clone();
        let empty_dashboard = Dashboard {
            devices: Vec::new(),
            connected_models: Vec::new(),
        };
        let host = std::sync::Arc::new(AutomationHost::start(
            ctx.clone(),
            empty_dashboard,
            move |snapshot| {
                watch_tx.push(snapshot);
            },
        ));
        let weak_host = std::sync::Arc::downgrade(&host);
        self._macro_release_guard = Some(crate::lifecycle::register_macro_release_hook(
            move |reason| {
                if let Some(host) = weak_host.upgrade() {
                    if matches!(reason, MacroReleaseReason::Shutdown) {
                        host.shutdown(reason);
                    } else {
                        host.trigger_release_all(reason);
                    }
                }
            },
        ));
        self.automation_host = Some(std::sync::Arc::clone(&host));
        self.automation_watch = Some(watch.clone());

        cx.spawn(async move |view, cx| {
            while let Some(snapshot) = watch.next().await {
                if view
                    .update(cx, |panel, cx| {
                        panel.apply_automation_snapshot(snapshot, cx);
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();

        let preload_host = std::sync::Arc::clone(&host);
        let load_work = cx.background_executor().spawn(async move {
            let profiles = ProfileStore::from_data_dir(ctx.data_dir()).list().ok();
            let rules = LinkageRuleStore::from_data_dir(ctx.data_dir()).load().ok();
            let macros = MacroLibrary::from_data_dir(ctx.data_dir()).list().ok();
            if let Some(profiles) = &profiles {
                preload_host.update_profiles(profiles.clone());
            }
            if let Some(rules) = &rules {
                preload_host.update_linkage_rules(rules.clone());
            }
            let assigned = macros::assigned_macro_set_ids(
                rules.as_deref().unwrap_or(&[]),
                profiles.as_deref().unwrap_or(&[]),
            );
            if let Some(entries) = &macros {
                let (always, sets) = macros::partition_library_entries(entries, &assigned);
                preload_host.update_macro_programs(always);
                preload_host.update_macro_sets(sets);
            }
            (profiles, rules, macros, assigned)
        });
        cx.spawn(async move |view, cx| {
            let (profiles, rules, macros, assigned) = load_work.await;
            let _ = view.update(cx, |panel, cx| {
                panel.assigned_macro_sets = assigned.clone();
                if let (Some(profiles), Some(rules)) = (profiles, rules) {
                    if let Some(page) = &panel.profiles_page {
                        page.update(cx, |page, cx| {
                            page.apply_loaded_data(profiles, rules, cx);
                        });
                    } else {
                        panel.preloaded_profiles = Some((profiles, rules));
                    }
                }
                if let Some(macros) = macros {
                    if let Some(page) = &panel.macros_page {
                        page.update(cx, |page, _| {
                            page.set_assigned_macro_sets(assigned);
                        });
                    } else {
                        panel.preloaded_macros = Some(macros);
                    }
                }
            });
        })
        .detach();
    }

    fn apply_automation_snapshot(&mut self, snapshot: AutomationSnapshot, cx: &mut Context<Self>) {
        if let Some(page) = &self.profiles_page {
            page.update(cx, |page, cx| {
                page.sync_automation_snapshot(&snapshot, cx);
            });
        }
        if let Some(page) = &self.macros_page {
            page.update(cx, |page, cx| {
                page.sync_automation_snapshot(&snapshot, cx);
            });
        }
        self.latest_automation_snapshot = Some(snapshot);
    }

    fn set_macro_global_paused(
        &mut self,
        paused: bool,
        reason: Option<MacroReleaseReason>,
        cx: &mut Context<Self>,
    ) {
        if let Some(host) = &self.automation_host {
            host.set_global_pause(paused);
        }
        if let Some(page) = &self.macros_page {
            page.update(cx, |page, cx| {
                page.sync_global_paused_local(paused, reason);
                cx.notify();
            });
        }
    }

    fn ensure_profiles_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<profiles::ProfilesPage> {
        if let Some(page) = &self.profiles_page {
            return page.clone();
        }
        let ctx = self.platform_ctx.clone();
        let host = self.automation_host.clone();
        let dashboard = self.dashboard.clone();
        let preloaded = self.preloaded_profiles.take();
        let snapshot = self.latest_automation_snapshot.clone();
        let page = cx.new(|cx| {
            let mut page = profiles::ProfilesPage::new(ctx, host, window, cx);
            if let Some(dashboard) = dashboard {
                page.set_dashboard(dashboard);
            }
            if let Some((profiles, rules)) = preloaded {
                page.apply_loaded_data(profiles, rules, cx);
            }
            if let Some(snapshot) = snapshot {
                page.sync_automation_snapshot(&snapshot, cx);
            }
            page
        });
        let sub = cx.subscribe(
            &page,
            |panel, _, event: &profiles::MacroSetsAssignedChanged, cx| {
                let assigned = event.0.clone();
                panel.assigned_macro_sets = assigned.clone();
                if let Some(macros_page) = &panel.macros_page {
                    macros_page.update(cx, |macros_page, _| {
                        macros_page.set_assigned_macro_sets(assigned);
                    });
                } else if let (Some(host), Some(entries)) =
                    (&panel.automation_host, &panel.preloaded_macros)
                {
                    let (always, sets) = macros::partition_library_entries(entries, &assigned);
                    host.update_macro_programs(always);
                    host.update_macro_sets(sets);
                }
            },
        );
        self._profiles_events = Some(sub);
        self.profiles_page = Some(page.clone());
        page
    }

    fn ensure_macros_page(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<macros::MacrosPage> {
        if let Some(page) = &self.macros_page {
            return page.clone();
        }
        let ctx = self.platform_ctx.clone();
        let host = self.automation_host.clone();
        let dashboard = self.dashboard.clone();
        let surfaces = self.latest_surfaces.clone();
        let preloaded = self.preloaded_macros.take();
        let assigned = self.assigned_macro_sets.clone();
        let snapshot = self.latest_automation_snapshot.clone();
        let page = cx.new(|cx| {
            let mut page = macros::MacrosPage::new(ctx, host, window, cx);
            page.set_assigned_macro_sets(assigned);
            if let Some(dashboard) = dashboard {
                page.set_dashboard(dashboard);
            }
            if !surfaces.is_empty() {
                page.set_online_surfaces(surfaces, cx);
            }
            if let Some(entries) = preloaded {
                page.apply_loaded_entries(entries, window, cx);
            }
            if let Some(snapshot) = snapshot {
                page.sync_automation_snapshot(&snapshot, cx);
            }
            page
        });
        self.macros_page = Some(page.clone());
        page
    }

    fn sync_profiles_devices(&mut self, cx: &mut Context<Self>) {
        let Some(dashboard) = self.dashboard.clone() else {
            return;
        };
        if let Some(page) = &self.profiles_page {
            page.update(cx, |page, _| {
                page.set_dashboard(dashboard.clone());
            });
        }
        if let Some(page) = &self.macros_page {
            page.update(cx, |page, _| {
                page.set_dashboard(dashboard);
            });
        }
    }

    fn active_route(&self) -> ActiveRoute {
        if self.settings.is_some() {
            ActiveRoute::DeviceSettings
        } else if self.app_settings_open {
            ActiveRoute::AppSettings
        } else if self.plugin_management.is_some() {
            ActiveRoute::Plugins
        } else if self.profiles_open {
            ActiveRoute::Profiles
        } else if self.macros_open {
            ActiveRoute::Macros
        } else {
            ActiveRoute::Devices
        }
    }

    fn commit_leaving_settings(
        &mut self,
        settings: &Entity<SettingsPanel>,
        cx: &mut Context<Self>,
    ) {
        let id = settings.read(cx).plugin_id().to_owned();
        #[cfg(test)]
        if self.synthetic && id.starts_with("fixture.") {
            let (permissions, auth, inspect_auth, read_auth) =
                settings.read(cx).smoke_direct_state();
            self.sync_smoke_permissions(&id, permissions, auth, inspect_auth, read_auth);
        }
        if self
            .dashboard
            .as_ref()
            .and_then(|dashboard| model(dashboard, &id))
            .is_some_and(|row| !self.read_recovery.required(row))
        {
            let detail = settings.read(cx);
            let cache = self.telemetry.entry(id).or_default();
            match detail.firmware_readback() {
                Some((version, evidence)) => cache.record_firmware(version, evidence),
                None => cache.clear_inspection(),
            }
            cache.replace_settings(detail.card_telemetry());
        } else {
            self.telemetry.remove(&id);
        }
    }

    fn navigate_rail(
        &mut self,
        target: RailDestination,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.rail_navigation_blocked(window, cx) {
            return;
        }
        let next = match target {
            RailDestination::Devices => ActiveRoute::Devices,
            RailDestination::Profiles => ActiveRoute::Profiles,
            RailDestination::Macros => ActiveRoute::Macros,
            RailDestination::Plugins => ActiveRoute::Plugins,
            RailDestination::AppSettings => ActiveRoute::AppSettings,
        };
        if next == self.active_route() {
            return;
        }
        if next == ActiveRoute::AppSettings && self.preferences.is_none() {
            return;
        }
        // Leave current route cleanly, mirroring its explicit close/back path.
        let mut needs_refresh = false;
        if let Some(settings) = self.settings.take() {
            self._settings_events = None;
            settings.update(cx, |settings, cx| {
                settings.release_viewport_gpu(cx);
                settings.release_surface_images(cx);
            });
            self.commit_leaving_settings(&settings, cx);
            needs_refresh = true;
        }
        if let Some(page) = self.plugin_management.take() {
            self._plugin_management_events = None;
            page.update(cx, |page, cx| page.cancel_before_leave(cx));
            needs_refresh = true;
        }
        if self.app_settings_open {
            self.app_settings_open = false;
            self.license_details = None;
        }
        self.profiles_open = false;
        self.macros_open = false;
        match next {
            ActiveRoute::Devices => {
                self.focus.focus(window, cx);
                if needs_refresh {
                    self.request_plugin_catalog_refresh(cx);
                } else {
                    self.refresh_plugin_catalog_when_idle(cx);
                }
            }
            ActiveRoute::Profiles => {
                let page = self.ensure_profiles_page(window, cx);
                self.sync_profiles_devices(cx);
                page.update(cx, |page, cx| {
                    page.load_from_disk_if_needed(cx);
                    page.focus_page(window, cx);
                });
                self.profiles_open = true;
            }
            ActiveRoute::Macros => {
                let page = self.ensure_macros_page(window, cx);
                self.sync_profiles_devices(cx);
                page.update(cx, |page, cx| {
                    page.load_from_disk_if_needed(window, cx);
                    page.focus_page(window, cx);
                });
                self.macros_open = true;
            }
            ActiveRoute::Plugins => {
                if needs_refresh {
                    self.plugin_refresh_pending = true;
                }
                self.open_plugin_management(PluginLaunch::local(), window, cx);
            }
            ActiveRoute::AppSettings => {
                if needs_refresh {
                    self.plugin_refresh_pending = true;
                }
                self.open_app_preferences(window, cx);
            }
            ActiveRoute::DeviceSettings => unreachable!(),
        }
        cx.notify();
    }

    fn retry_plugin_sources(&mut self, cx: &mut Context<Self>) {
        #[cfg(test)]
        if self.synthetic {
            self.plugin_sources
                .update(cx, |service, cx| service.retry(smoke::open_sources, cx));
            return;
        }
        let platform_ctx = self.platform_ctx.clone();
        self.plugin_sources.update(cx, |service, cx| {
            service.retry(
                move || {
                    let ctx = platform_ctx
                        .as_ref()
                        .ok_or(rigpanel_platform::plugin_sources::SourceError::LocalData)?;
                    rigpanel_platform::plugin_sources::PluginSources::open_with(ctx)
                },
                cx,
            )
        });
    }

    fn connected_models(&self) -> &[(u16, u16)] {
        self.dashboard
            .as_ref()
            .map_or(&[], |dashboard| dashboard.connected_models.as_slice())
    }

    fn update_plugin_source_matches(&self, cx: &mut Context<Self>) {
        if let Some(page) = &self.plugin_management {
            page.update(cx, |page, cx| {
                page.set_connected(self.connected_models(), cx);
            });
        }
    }

    fn request_plugin_catalog_refresh(&mut self, cx: &mut Context<Self>) {
        self.plugin_refresh_pending = true;
        self.refresh_plugin_catalog_when_idle(cx);
    }

    fn refresh_plugin_catalog_when_idle(&mut self, cx: &mut Context<Self>) {
        if self.busy.is_none() && std::mem::take(&mut self.plugin_refresh_pending) {
            self.begin(Command::Refresh, cx);
        }
    }

    fn app_settings(&self) -> AppSettings {
        self.preferences
            .as_ref()
            .map_or_else(AppSettings::default, Preferences::settings)
    }

    fn effective_system_appearance(&self, window: &Window) -> ThemeMode {
        #[cfg(test)]
        if let Some(simulated) = self.simulated_system_appearance {
            return simulated;
        }
        ThemeMode::from(window.appearance())
    }

    fn handle_system_appearance_change(
        &mut self,
        system: ThemeMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let next = resolve_theme_mode(self.forced_theme, self.app_settings().theme, system);
        if Theme::global(cx).mode != next {
            Theme::change(next, Some(window), cx);
        }
    }

    fn apply_preferred_theme(&self, window: &mut Window, cx: &mut App) {
        let next = resolve_theme_mode(
            self.forced_theme,
            self.app_settings().theme,
            self.effective_system_appearance(window),
        );
        if Theme::global(cx).mode != next {
            Theme::change(next, Some(window), cx);
        }
    }

    fn begin(&mut self, command: Command, cx: &mut Context<Self>) {
        if self.busy.is_some() {
            return;
        }
        self.home_readback_watch = None;
        let inspection = matches!(&command, Command::Inspect(_))
            .then(|| start_live_debug(&self.debug_output, LiveOperation::Inspect, cx));
        #[cfg(test)]
        if self.synthetic {
            self.smoke_command(command, inspection, cx);
            return;
        }
        self.busy = Some(command.pending());
        let ctx = self.platform_ctx.clone();
        let work = cx
            .background_executor()
            .spawn(async move { command.execute(ctx.as_ref()) });
        cx.spawn(async move |view, cx| {
            let update = work.await;
            let _ = view.update(cx, |view, cx| {
                view.busy = None;
                view.receive_operation(update, inspection, cx);
                view.refresh_plugin_catalog_when_idle(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn home_readbacks_visible(&self) -> bool {
        self.busy.is_none()
            && self.settings.is_none()
            && !self.app_settings_open
            && !self.profiles_open
            && !self.macros_open
            && self.plugin_management.is_none()
            && (self.telemetry.values().any(|cache| !cache.is_empty())
                || self.battery_visible_on_home())
    }

    fn sync_home_readback_watch(&mut self, window: &Window, cx: &mut Context<Self>) {
        #[cfg(test)]
        if self.synthetic {
            return;
        }
        if self.window_hidden || !window.is_visible() || !self.home_readbacks_visible() {
            self.home_readback_watch = None;
            return;
        }
        if self.home_readback_watch.is_some() {
            return;
        }
        let Some(platform_ctx) = self.platform_ctx.clone() else {
            return;
        };
        let Ok(bus) = platform_ctx.event_bus() else {
            return;
        };
        let subscription = bus.subscribe();
        let executor = cx.background_executor().clone();
        self.home_readback_watch = Some(cx.spawn_in(window, async move |view, cx| {
            while let Some(event) = subscription.next_event().await {
                use rigpanel_platform::KernelEventKind;
                if matches!(
                    event.kind,
                    KernelEventKind::PluginsDirectory
                        | KernelEventKind::DirectoryOverflow { plugins: true }
                        | KernelEventKind::DirectoryError { plugins: true }
                        | KernelEventKind::DirectoryParentReplaced { plugins: true }
                ) {
                    platform_ctx.invalidate_plugin_cache();
                }
                let Ok(visible) = view.update_in(cx, |view, window, cx| {
                    let visible = window.is_visible();
                    if !visible && view.device_images.release_all(cx) {
                        view.device_images_released = true;
                    }
                    visible && view.home_readbacks_visible()
                }) else {
                    break;
                };
                if !visible {
                    let _ = view.update(cx, |view, _| {
                        view.home_readback_watch = None;
                    });
                    break;
                }
                let ctx = platform_ctx.clone();
                let snapshot = executor
                    .spawn(async move { rigpanel_platform::refresh_with(&ctx) })
                    .await;
                if view
                    .update_in(cx, |view, window, cx| {
                        if window.is_visible() && view.home_readbacks_visible() {
                            view.reconcile_home_readback_snapshot(snapshot, cx);
                        }
                    })
                    .is_err()
                {
                    break;
                }
            }
        }));
    }

    fn reconcile_home_readback_snapshot(
        &mut self,
        snapshot: Result<Dashboard, PlatformError>,
        cx: &mut Context<Self>,
    ) {
        match snapshot {
            Ok(dashboard)
                if self
                    .dashboard
                    .as_ref()
                    .is_some_and(|before| !home_snapshot_changed(before, &dashboard)) =>
            {
                return;
            }
            Ok(dashboard) => self.accept_dashboard(dashboard, cx),
            Err(_) => {
                self.telemetry.clear();
                self.telemetry_presets_revision = self.telemetry_presets_revision.wrapping_add(1);
                self.home_scan_failed = true;
                self.battery_dashboard_changed(None, cx);
                self.refresh_automation_report_subscriptions(None, cx);
            }
        }
        cx.notify();
    }

    fn accept_dashboard(&mut self, dashboard: Dashboard, cx: &mut Context<Self>) {
        retain_connected(
            &mut self.telemetry,
            self.dashboard.as_ref(),
            &dashboard,
            &self.read_recovery,
        );
        self.battery_dashboard_changed(Some(&dashboard), cx);
        self.refresh_automation_report_subscriptions(Some(&dashboard), cx);
        if let Some(host) = &self.automation_host {
            host.update_dashboard(dashboard.clone());
        }
        self.dashboard = Some(dashboard.clone());
        self.sync_profiles_devices(cx);
        self.refresh_online_surfaces(dashboard, cx);
        self.scan_error = None;
        self.home_scan_failed = false;
        self.update_plugin_source_matches(cx);
        if self.window_hidden {
            self.device_images_released = true;
        } else {
            self.load_device_images(cx);
        }
        self.refresh_telemetry_presets(cx);
    }

    pub(in crate::panel) fn refresh_automation_report_subscriptions(
        &self,
        dashboard: Option<&Dashboard>,
        cx: &mut Context<Self>,
    ) {
        #[cfg(test)]
        if self.synthetic {
            return;
        }
        let Some(ctx) = self.platform_ctx.clone() else {
            return;
        };
        let dashboard = dashboard.cloned();
        let blocked: Vec<bool> = dashboard
            .as_ref()
            .map(|d| {
                d.devices
                    .iter()
                    .map(|row| self.read_recovery.required(row))
                    .collect()
            })
            .unwrap_or_default();
        let paused = self.battery.is_system_paused();
        let battery_active = self.app_settings().show_battery_in_taskbar && !paused;
        let subs = self.automation_report_subs.clone();
        cx.background_executor()
            .spawn(async move {
                subs.reconcile(&ctx, dashboard.as_ref(), &blocked, battery_active, paused);
            })
            .detach();
    }

    fn refresh_online_surfaces(&mut self, dashboard: Dashboard, cx: &mut Context<Self>) {
        #[cfg(test)]
        if self.synthetic {
            return;
        }
        let Some(ctx) = self.platform_ctx.clone() else {
            return;
        };
        self.surfaces_revision = self.surfaces_revision.wrapping_add(1);
        let revision = self.surfaces_revision;
        let work = cx
            .background_executor()
            .spawn(async move { automation::load_online_surfaces(&ctx, &dashboard) });
        cx.spawn(async move |view, cx| {
            let surfaces = work.await;
            let _ = view.update(cx, |panel, cx| {
                if panel.surfaces_revision != revision {
                    return;
                }
                if let Some(host) = &panel.automation_host {
                    host.update_online_surfaces(surfaces.clone());
                }
                if let Some(page) = &panel.macros_page {
                    page.update(cx, |page, cx| {
                        page.set_online_surfaces(surfaces.clone(), cx);
                    });
                }
                panel.latest_surfaces = surfaces;
            });
        })
        .detach();
    }

    pub(in crate::panel) fn refresh_telemetry_presets(&mut self, cx: &mut Context<Self>) {
        self.telemetry_presets_revision = self.telemetry_presets_revision.wrapping_add(1);
        let revision = self.telemetry_presets_revision;
        #[cfg(test)]
        let synthetic = self.synthetic;
        #[cfg(not(test))]
        let synthetic = false;
        let targets = telemetry_preset_targets(
            self.dashboard.as_ref(),
            &self.telemetry,
            &self.read_recovery,
            synthetic,
        );
        if targets.is_empty() {
            return;
        }
        let platform_ctx = self.platform_ctx.clone();
        let work = cx.background_executor().spawn(async move {
            let ctx = platform_ctx.as_ref()?;
            targets
                .into_iter()
                .filter_map(|target| {
                    let presets = match target.content_sha256.as_deref() {
                        Some(sha256) => {
                            rigpanel_platform::load_plugin_presets_with_status_for(
                                ctx,
                                &target.plugin_id,
                                sha256,
                            )
                            .ok()?
                            .presets
                        }
                        None => {
                            rigpanel_platform::load_presets_with(ctx, &target.plugin_id).ok()?
                        }
                    };
                    Some((target.plugin_id, target.content_sha256, presets))
                })
                .collect::<Vec<_>>()
                .into()
        });
        cx.spawn(async move |view, cx| {
            let Some(loaded) = work.await else {
                return;
            };
            let _ = view.update(cx, |view, cx| {
                if view.telemetry_presets_revision == revision
                    && apply_loaded_telemetry_presets(
                        view.dashboard.as_ref(),
                        &mut view.telemetry,
                        &view.read_recovery,
                        loaded,
                    )
                {
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn card_readbacks(&self, row: &ModelRow) -> Option<&CardTelemetry> {
        self.telemetry
            .get(&row.plugin_id)
            .filter(|_| !self.read_recovery.required(row))
    }

    fn receive(&mut self, update: Update, cx: &mut Context<Self>) {
        self.receive_operation(update, None, cx);
    }

    fn receive_operation(
        &mut self,
        update: Update,
        inspection: Option<DebugTicket>,
        cx: &mut Context<Self>,
    ) {
        match update {
            Update::Snapshot(Ok(dashboard), rejected_plugins, done) => {
                self.rejected_plugins = rejected_plugins;
                self.accept_dashboard(dashboard, cx);
                if let Some(title) = done {
                    self.set_notice(Some(Notice::info(title, String::new())), cx);
                }
            }
            Update::Snapshot(Err(err), _, done) => {
                self.dashboard = None;
                self.rejected_plugins = 0;
                self.home_scan_failed = false;
                self.update_plugin_source_matches(cx);
                if self.window_hidden {
                    self.device_images_released = true;
                } else {
                    self.load_device_images(cx);
                }
                self.telemetry.clear();
                self.telemetry_presets_revision = self.telemetry_presets_revision.wrapping_add(1);
                self.battery_dashboard_changed(None, cx);
                self.refresh_automation_report_subscriptions(None, cx);
                let err = text::platform_error(err);
                let detail = match done {
                    Some(done) => format!("{done}，但未能刷新设备列表：{err}"),
                    None => err.into(),
                };
                self.scan_error = Some(detail.clone());
                self.set_notice(Some(Notice::error("设备列表不可用", detail)), cx);
            }
            Update::Inspection {
                row,
                dashboard,
                rejected_plugins,
                result,
            } => {
                let recovering = self.read_recovery.required(&row);
                let current = dashboard
                    .as_ref()
                    .ok()
                    .and_then(|dashboard| model(dashboard, &row.plugin_id));
                let evidence = ReadEvidence::capture(&row, Scope::Inspect).filter(|evidence| {
                    !recovering && current.is_some_and(|row| evidence.matches(row))
                });
                if let Some(ticket) = inspection {
                    finish_live_debug(
                        &self.debug_output,
                        ticket,
                        inspection_debug_result(&result, evidence.is_some()).into(),
                        cx,
                    );
                }
                self.receive(Update::Snapshot(dashboard, rejected_plugins, None), cx);
                self.record_inspection(row.plugin_id, result, evidence, cx);
            }
            Update::Notice(notice) => self.set_notice(Some(notice), cx),
        }
    }

    fn record_inspection(
        &mut self,
        id: String,
        result: Result<(String, Inspection), rigpanel_platform::CapabilityError>,
        evidence: Option<ReadEvidence>,
        cx: &mut Context<Self>,
    ) {
        let notice = match (result, evidence) {
            (Ok((detail, report)), Some(evidence)) => {
                self.telemetry
                    .entry(id)
                    .or_default()
                    .record_inspection(&report, evidence);
                Notice::info("检测结果", detail)
            }
            (Ok(_), _) => Notice::error(
                "未能确认设备状态",
                "请检查设备连接和权限，刷新后重新检测。".into(),
            ),
            (Err(err), _) => {
                if let Some(cache) = self.telemetry.get_mut(&id) {
                    cache.clear_inspection();
                }
                Notice::error("未能检测设备状态", text::error(err).into())
            }
        };
        self.set_notice(Some(notice), cx);
    }

    fn inspect_device(&mut self, id: &str, expected_sha256: Option<&str>, cx: &mut Context<Self>) {
        let Some(row) = self
            .dashboard
            .as_ref()
            .and_then(|snapshot| model(snapshot, id))
            .filter(|row| row.content_sha256.as_deref() == expected_sha256)
        else {
            return;
        };
        if self.read_recovery.required(row) {
            self.set_notice(
                Some(Notice::error(
                    "设备状态待确认",
                    "请打开设备设置并手动重新读取。".into(),
                )),
                cx,
            );
            cx.notify();
            return;
        }
        if self.home_scan_failed {
            self.set_notice(
                Some(Notice::error(
                    "无法确认设备连接",
                    "请刷新设备列表后重新检测。".into(),
                )),
                cx,
            );
            cx.notify();
            return;
        }
        if readbacks::can_inspect_now(row) {
            self.begin(Command::Inspect(Box::new(row.clone())), cx);
        }
    }

    fn open_settings(
        &mut self,
        id: &str,
        expected_sha256: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy.is_some() {
            return;
        }
        #[cfg(test)]
        if self.synthetic {
            self.show_settings(id, expected_sha256.as_deref(), window, cx);
            return;
        }
        self.home_readback_watch = None;
        self.busy = Some("正在确认设备连接…");
        let id = id.to_owned();
        let ctx = self.platform_ctx.clone();
        let work = cx
            .background_executor()
            .spawn(async move { refresh_home_snapshot(ctx.as_ref()) });
        cx.spawn_in(window, async move |view, cx| {
            let (snapshot, rejected_plugins) = work.await;
            let _ = view.update_in(cx, |view, window, cx| {
                view.busy = None;
                let available = snapshot.is_ok();
                view.receive(Update::Snapshot(snapshot, rejected_plugins, None), cx);
                if available
                    && !view.app_settings_open
                    && !view.profiles_open
                    && !view.macros_open
                    && view.plugin_management.is_none()
                {
                    view.show_settings(&id, expected_sha256.as_deref(), window, cx);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn show_settings(
        &mut self,
        id: &str,
        expected_sha256: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(device) = self
            .dashboard
            .as_ref()
            .and_then(|dashboard| model(dashboard, id))
            .filter(|row| {
                row.settings_available() && row.content_sha256.as_deref() == expected_sha256
            })
        else {
            self.set_notice(
                Some(Notice::error(
                    "无法打开设备设置",
                    "设备可能已断开或插件已变更，请刷新后从当前设备卡片重新打开。".into(),
                )),
                cx,
            );
            return;
        };
        let firmware = self
            .card_readbacks(device)
            .and_then(CardTelemetry::firmware_readback)
            .filter(|(_, evidence)| evidence.matches(device));
        let prompt_on_entry = device.direct_available.settings.read
            && !device.direct_permissions.settings.read
            && device.connected_count == 1
            && self
                .prompted_controls
                .insert((id.to_owned(), device.content_sha256.clone()));
        let fallback_image = self.device_images.get(device);
        let settings = cx.new(|cx| {
            #[cfg(test)]
            if self.synthetic
                && (!device.package_presets_declared
                    || matches!(device.plugin_id.as_str(), "fixture.amp" | "smoke.webp"))
            {
                let mut panel = SettingsPanel::smoke(
                    device,
                    firmware,
                    prompt_on_entry,
                    self.debug_output.clone(),
                    self.read_recovery.clone(),
                    window,
                    cx,
                );
                panel.set_viewport_fallback_image(fallback_image.clone());
                return panel;
            }
            let mut panel = SettingsPanel::new(
                device,
                firmware,
                prompt_on_entry,
                self.debug_output.clone(),
                self.read_recovery.clone(),
                self.platform_ctx.clone(),
                window,
                cx,
            );
            panel.set_viewport_fallback_image(fallback_image);
            panel
        });
        let id = id.to_owned();
        let permission_id = id.clone();
        let fingerprint = device.content_sha256.clone();
        let battery_available = device.supports_battery();
        let permission = cx.subscribe(
            &settings,
            move |view, _, event: &ControlReadPermissionChanged, cx| {
                if battery_available {
                    view.battery_direct_permission_changed(
                        &permission_id,
                        fingerprint.as_deref(),
                        event.current.as_deref(),
                        cx,
                    );
                }
            },
        );
        let unknown = cx.subscribe(&settings, |view, _, target: &TargetStateUnknown, cx| {
            discard_uncertain_model(&mut view.telemetry, view.dashboard.as_ref(), target);
            view.battery_target_unknown(target, cx);
            cx.notify();
        });
        let back = cx.subscribe_in(
            &settings,
            window,
            move |view, source, _: &BackToDevices, window, cx| {
                source.update(cx, |settings, cx| {
                    settings.release_viewport_gpu(cx);
                    settings.release_surface_images(cx);
                });
                view.commit_leaving_settings(source, cx);
                view.settings = None;
                view._settings_events = None;
                view.focus.focus(window, cx);
                view.begin(Command::Refresh, cx);
                cx.notify();
            },
        );
        self._settings_events = Some([back, permission, unknown]);
        self.settings = Some(settings);
        cx.notify();
    }

    fn device_grid(
        &self,
        body: &HomeBody,
        columns: usize,
        p: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut grid = div().w_full().pt_3().pb_6().flex().flex_col().gap_4();
        let busy = self.busy.is_some();
        match body {
            HomeBody::InitialScan => {
                grid = grid.child(home::render_initial_scan(p, cx));
            }
            HomeBody::RefreshFailed { detail } => {
                grid = grid.child(home::render_refresh_failed(detail, busy, p, cx));
            }
            HomeBody::ZeroPlugins(guide) => {
                grid = grid.child(home::render_zero_plugin_guide(guide, busy, p, cx));
            }
            HomeBody::Devices {
                match_banner,
                background_scan_failed,
                all_offline,
            } => {
                if *background_scan_failed {
                    grid = grid.child(home::render_background_scan_error(busy, p, cx));
                }
                if let Some(banner) = match_banner {
                    grid = grid.child(home::render_match_banner(*banner, busy, p, cx));
                }
                if *all_offline {
                    grid = grid.child(home::render_all_offline_strip(busy, p, cx));
                }
                if let Some(dashboard) = &self.dashboard {
                    for rows in dashboard.devices.chunks(columns) {
                        let mut line = div().flex().gap(px(16.)).w_full();
                        for row in rows {
                            line = line.child(div().flex_1().min_w_0().child(cards::card(
                                row,
                                self.device_images.get(row),
                                self.card_readbacks(row).filter(|_| !busy),
                                self.battery_readout_for(row).filter(|_| !busy),
                                busy,
                                window,
                                cx,
                            )));
                        }
                        for _ in rows.len()..columns {
                            line = line.child(div().flex_1().min_w_0());
                        }
                        grid = grid.child(line);
                    }
                }
            }
        }
        grid
    }
}

impl Drop for Panel {
    fn drop(&mut self) {
        if let Some(watch) = &self.automation_watch {
            watch.close();
        }
        #[cfg(test)]
        if self.synthetic {
            return;
        }
        if let Some(ctx) = self.platform_ctx.take()
            && self.automation_report_subs.has_owned_nonblocking()
        {
            self.automation_report_subs
                .unsubscribe_all_in_background(ctx);
        }
    }
}

impl Render for Panel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if window.is_visible() {
            self.window_hidden = false;
            if self.device_images_released {
                self.device_images_released = false;
                self.load_device_images(cx);
            }
            if let Some(settings) = &self.settings {
                settings.update(cx, |settings, cx| {
                    settings.reload_surface_images_if_needed(window, cx);
                });
            }
        } else {
            self.window_hidden = true;
            if let Some(settings) = &self.settings {
                settings.update(cx, |settings, cx| {
                    settings.release_viewport_gpu(cx);
                    settings.release_surface_images(cx);
                });
            }
            if self.device_images.release_all(cx) {
                self.device_images_released = true;
            }
        }
        self.sync_home_readback_watch(window, cx);
        let p = Palette::new(cx);
        let width = window.viewport_size().width;
        let compact = rail::is_compact(width);
        let shell = PageShell::for_viewport(width, rail::rail_width(width));
        let route = self.active_route();
        let content: AnyElement = match route {
            ActiveRoute::DeviceSettings => self
                .settings
                .as_ref()
                .expect("settings route active")
                .clone()
                .into_any_element(),
            ActiveRoute::Profiles => self
                .profiles_page
                .as_ref()
                .expect("profiles route active")
                .clone()
                .into_any_element(),
            ActiveRoute::Macros => self
                .macros_page
                .as_ref()
                .expect("macros route active")
                .clone()
                .into_any_element(),
            ActiveRoute::AppSettings => self.render_app_preferences(shell, cx).into_any_element(),
            ActiveRoute::Plugins => self
                .plugin_management
                .as_ref()
                .expect("plugins route active")
                .clone()
                .into_any_element(),
            ActiveRoute::Devices => self
                .render_devices(shell, width, p, window, cx)
                .into_any_element(),
        };
        let rail_disabled = self.rail_navigation_blocked(window, cx);
        let view = cx.weak_entity();
        let nav_rail = rail::render(
            route,
            width,
            rail_disabled,
            p,
            window,
            cx,
            move |dest, window, cx| {
                let _ = view.update(cx, |panel, cx| panel.navigate_rail(dest, window, cx));
            },
        );
        let title_bar = titlebar::render("RigPanel", window, p, cx, |window, _| {
            titlebar::request_close(window);
        });
        let workspace = if compact {
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .flex_col()
                .child(nav_rail)
                .child(div().flex_1().min_h_0().w_full().child(content))
        } else {
            div()
                .flex_1()
                .min_h_0()
                .w_full()
                .flex()
                .child(nav_rail)
                .child(div().flex_1().min_w_0().h_full().child(content))
        };
        div()
            .id("rigpanel-root")
            .size_full()
            .flex()
            .flex_col()
            .bg(p.canvas_background())
            .child(title_bar)
            .child(workspace)
    }
}

impl Panel {
    fn render_devices(
        &self,
        shell: PageShell,
        width: Pixels,
        p: Palette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let columns = grid_columns(width);
        let connected = self.connected_models();
        let source_service = self.plugin_sources.read(cx);
        let catalog = CatalogSummary::analyze(
            source_service.catalog().as_deref(),
            source_service.error().is_some(),
            source_service.is_loading(),
            connected,
            self.dashboard.as_ref(),
        );
        let home_view = HomeView::resolve(HomeInputs {
            dashboard: self.dashboard.as_ref(),
            busy: self.busy,
            scan_error: self.scan_error.as_deref(),
            home_scan_failed: self.home_scan_failed,
            rejected_plugins: self.rejected_plugins,
            catalog,
        });
        div()
            .id("devices")
            .key_context("RigPanelDevices")
            .track_focus(&self.focus)
            .tab_group()
            .on_action(
                cx.listener(|view, _: &RefreshDevices, _, cx| view.begin(Command::Refresh, cx)),
            )
            .size_full()
            .flex()
            .flex_col()
            .bg(p.canvas_background())
            .text_color(p.ink)
            .font(theme::ui_font(cx))
            .text_size(BODY)
            .child(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .bg(p.topbar_background())
                    .border_b_1()
                    .border_color(p.border)
                    .child(
                        shell
                            .band()
                            .min_h(px(48.))
                            .py_2()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(page_heading("home-title", "我的设备", cx))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    // Fixed slot stops action buttons jumping when busy/count/success toggles.
                                    .child(
                                        div()
                                            .min_w(px(168.))
                                            .flex_shrink_0()
                                            .flex()
                                            .items_center()
                                            .justify_end()
                                            .child(
                                                match (
                                                    home_view.header,
                                                    self.notice.as_ref().filter(|n| {
                                                        !n.error && n.detail.is_empty()
                                                    }),
                                                ) {
                                                    (HeaderInventory::Busy(pending), _) => div()
                                                        .id("home-inventory-status")
                                                        .accessibility_id("home-inventory-status")
                                                        .role(Role::Label)
                                                        .aria_label(pending)
                                                        .aria_value(pending)
                                                        .flex()
                                                        .items_center()
                                                        .gap_2()
                                                        .child(theme::controls::busy_spinner(
                                                            "home-busy-spin",
                                                            px(16.),
                                                            p.muted,
                                                        ))
                                                        .child(
                                                            Label::new(pending)
                                                                .text_size(CAPTION)
                                                                .text_color(p.muted),
                                                        )
                                                        .into_any_element(),
                                                    (_, Some(saved)) => topbar_success_badge(
                                                        "home-status-feedback",
                                                        saved.title,
                                                        p,
                                                    ),
                                                    (HeaderInventory::Unconfirmed, None) => div()
                                                        .id("home-inventory-status")
                                                        .accessibility_id("home-inventory-status")
                                                        .role(Role::Label)
                                                        .aria_label("设备数量待确认")
                                                        .aria_value("设备数量待确认")
                                                        .child(
                                                            Label::new("设备数量待确认")
                                                                .text_size(CAPTION)
                                                                .text_color(p.muted),
                                                        )
                                                        .into_any_element(),
                                                    (HeaderInventory::Omitted, None) => {
                                                        div().into_any_element()
                                                    }
                                                    (HeaderInventory::Connected(count), None) => {
                                                        let label = format!("已连接 {count} 台");
                                                        div()
                                                            .id("home-connected-count")
                                                            .accessibility_id(
                                                                "home-connected-count",
                                                            )
                                                            .role(Role::Label)
                                                            .aria_label(label.clone())
                                                            .aria_value(label)
                                                            .flex()
                                                            .items_center()
                                                            .gap_1()
                                                            .text_size(CAPTION)
                                                            .child(
                                                                Label::new("已连接")
                                                                    .text_color(p.muted),
                                                            )
                                                            .child(
                                                                Label::new(count.to_string())
                                                                    .font(theme::mono_font(cx)),
                                                            )
                                                            .child(
                                                                Label::new("台")
                                                                    .text_color(p.muted),
                                                            )
                                                            .into_any_element()
                                                    }
                                                },
                                            ),
                                    )
                                    .child(
                                        Button::new("refresh")
                                            .icon(IconName::RefreshCw)
                                            .label("刷新")
                                            .tooltip("刷新设备 · F5 / Ctrl+R")
                                            .disabled(self.busy.is_some())
                                            .on_click(cx.listener(|view, _, _, cx| {
                                                view.begin(Command::Refresh, cx)
                                            })),
                                    ),
                            ),
                    ),
            )
            .when_some(
                self.notice
                    .as_ref()
                    .filter(|notice| notice.error || !notice.detail.is_empty()),
                |root, notice| {
                    root.child(
                        shell.band().pt_2().pb_1().flex_shrink_0().child(
                            notice.render(
                                "panel-notice",
                                Button::new("dismiss-panel-notice")
                                    .accessibility_label("关闭设备列表提示")
                                    .tooltip("关闭提示")
                                    .on_click(cx.listener(|view, _, _, cx| {
                                        view.set_notice(None, cx);
                                        cx.notify();
                                    })),
                                cx,
                            ),
                        ),
                    )
                },
            )
            .child(shell.scroll(
                "device-grid-scroll",
                self.device_grid(&home_view.body, columns, p, window, cx),
            ))
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn inspection_summary_preserves_unconfirmed_and_unknown_results() {
        use super::{CapabilityError, Inspection, Observation, Reason};
        use rigpanel_platform::{CapabilityId, ObservedState};

        assert_eq!(
            super::inspection_debug_result(
                &Ok((
                    "ignored".into(),
                    Inspection {
                        total: 1,
                        observations: Vec::new(),
                    }
                )),
                false
            ),
            Err(CapabilityError::TargetInvalid)
        );
        assert_eq!(
            super::inspection_debug_result(
                &Ok((
                    "ignored".into(),
                    Inspection {
                        total: 1,
                        observations: vec![ObservedState {
                            capability: CapabilityId::DeviceFirmwareVersion,
                            selector: None,
                            result: Observation::Unknown(Reason::NoResponse),
                        }],
                    }
                )),
                true
            ),
            Err(CapabilityError::TimedOut)
        );
    }

    use std::collections::HashMap;

    use rigpanel_platform::{
        CapabilityId, ConnectionEpoch, Dashboard, DeviceCategory, DirectAuthorizationEpoch,
        FirmwareVersion, HidTopologyEpoch, Inspection, Observation, ObservedState, PowerSource,
        Setting,
    };

    use super::{
        CardTelemetry, ReadEvidence, ReadRecovery, Scope, grid_columns, px, retain_connected,
        smoke::model,
    };

    #[test]
    fn card_grid_changes_columns_at_the_two_viewport_breakpoints() {
        assert_eq!(grid_columns(px(520.)), 1);
        assert_eq!(grid_columns(px(639.)), 1);
        assert_eq!(grid_columns(px(640.)), 2);
        assert_eq!(grid_columns(px(1039.)), 2);
        assert_eq!(grid_columns(px(1040.)), 3);
        assert_eq!(grid_columns(px(1800.)), 3);
    }

    #[test]
    fn a_passive_refresh_keeps_a_confirmed_direct_read() {
        let mut row = model(
            "a",
            "Synthetic",
            DeviceCategory::DacAmp,
            PowerSource::WiredOnly,
            1,
            false,
        );
        row.content_sha256 = Some("a".repeat(64));
        row.direct_permissions.settings.read = true;
        row.direct_read_authorization = Some(DirectAuthorizationEpoch::fixture(1));
        row.hid_topology = Some(HidTopologyEpoch::fixture([1, 1, 2, 1, 3, 1, 0, 0]));
        let mut telemetry = CardTelemetry::default();
        telemetry.record_settings(
            ReadEvidence::capture(&row, Scope::Read).unwrap(),
            [&Setting::DeviceVolume(30)],
            None,
        );
        let dashboard = Dashboard {
            devices: vec![row],
            connected_models: Vec::new(),
        };
        let mut cache = HashMap::from([("a".into(), telemetry)]);

        retain_connected(
            &mut cache,
            Some(&dashboard),
            &dashboard,
            &ReadRecovery::default(),
        );

        assert!(
            !cache["a"].is_empty(),
            "the home summary must survive the refresh"
        );
    }

    #[test]
    fn session_cache_drops_disconnected_changed_and_disabled_rows() {
        let device = |count, inspect| {
            let mut row = model(
                "a",
                "Synthetic",
                DeviceCategory::DacAmp,
                PowerSource::WiredOnly,
                count,
                false,
            );
            row.content_sha256 = Some("a".repeat(64));
            row.hid_interface = Some(0);
            row.hid_topology =
                (count != 0).then(|| HidTopologyEpoch::fixture([1, 1, 2, 1, 3, 1, 0, 0]));
            row.direct_available.inspect = true;
            row.direct_permissions.inspect = inspect;
            row.direct_inspect_authorization =
                inspect.then(|| DirectAuthorizationEpoch::fixture(1));
            row.direct_authorization = inspect.then(|| DirectAuthorizationEpoch::fixture(1));
            row
        };
        let before = Dashboard {
            devices: vec![device(1, true)],
            connected_models: Vec::new(),
        };
        let version = FirmwareVersion::parse("0.10").unwrap();
        let known = || {
            let mut item = CardTelemetry::default();
            item.record_inspection(
                &Inspection {
                    total: 1,
                    observations: vec![ObservedState {
                        capability: CapabilityId::DeviceFirmwareVersion,
                        selector: None,
                        result: Observation::Known(version.clone().into()),
                    }],
                },
                ReadEvidence::capture(&before.devices[0], Scope::Inspect).unwrap(),
            );
            item
        };
        for row in [device(0, true), device(2, true), device(1, false)] {
            let mut cache = HashMap::from([("a".into(), known())]);
            retain_connected(
                &mut cache,
                Some(&before),
                &Dashboard {
                    devices: vec![row],
                    connected_models: Vec::new(),
                },
                &ReadRecovery::default(),
            );
            assert!(cache.is_empty());
        }

        let mut cache = HashMap::from([("a".into(), known())]);
        retain_connected(&mut cache, Some(&before), &before, &ReadRecovery::default());
        assert_eq!(
            cache["a"].firmware_readback().map(|(version, _)| version),
            Some(version.clone())
        );

        for epoch in [Some(ConnectionEpoch::fixture(2)), None] {
            let mut row = device(1, true);
            row.connection_epoch = epoch;
            retain_connected(
                &mut cache,
                Some(&before),
                &Dashboard {
                    devices: vec![row],
                    connected_models: Vec::new(),
                },
                &ReadRecovery::default(),
            );
            assert!(
                cache.is_empty(),
                "same model and count do not prove the same device"
            );
            cache.insert("a".into(), known());
        }
    }

    #[test]
    fn telemetry_preset_refresh_targets_only_valid_confirmed_eq_and_guards_stale_fingerprints() {
        use super::{apply_loaded_telemetry_presets, telemetry_preset_targets};
        use rigpanel_platform::{EqBand, EqCurve, EqPreset, PresetGroup, PresetSource};

        let make_direct_dac = |id: &str, hash: &str| {
            let mut row = model(
                id,
                "Synthetic DAC",
                DeviceCategory::DacAmp,
                PowerSource::WiredOnly,
                1,
                false,
            );
            row.content_sha256 = Some(hash.to_owned());
            row.direct_permissions.settings.read = true;
            row.direct_read_authorization = Some(DirectAuthorizationEpoch::fixture(1));
            row.hid_topology = Some(HidTopologyEpoch::fixture([1, 1, 2, 1, 3, 1, 0, 0]));
            row
        };

        let curve = EqCurve {
            bands: [EqBand {
                frequency_hz: 1000,
                gain_cdb: 100,
                q_centi: 100,
            }; 10],
            preamp_db: -1,
        };
        let hash_v1 = "a".repeat(64);
        let hash_v2 = "b".repeat(64);
        let ext = make_direct_dac("example.dac", &hash_v1);
        let no_eq = make_direct_dac("example.no-eq", &hash_v1);
        let mut recovering_row = make_direct_dac("example.recovering", &hash_v1);
        recovering_row.product_id += 1;
        let fixture_row = make_direct_dac("fixture.amp", &hash_v1);

        let mut ext_cache = CardTelemetry::default();
        ext_cache.record_settings(
            ReadEvidence::capture(&ext, Scope::Read).unwrap(),
            [&Setting::Peq(curve.clone())],
            None,
        );
        let mut no_eq_cache = CardTelemetry::default();
        no_eq_cache.record_settings(
            ReadEvidence::capture(&no_eq, Scope::Read).unwrap(),
            [&Setting::DeviceVolume(42)],
            None,
        );
        let mut rec_cache = CardTelemetry::default();
        rec_cache.record_settings(
            ReadEvidence::capture(&recovering_row, Scope::Read).unwrap(),
            [&Setting::Peq(curve.clone())],
            None,
        );
        let mut fix_cache = CardTelemetry::default();
        fix_cache.record_settings(
            ReadEvidence::capture(&fixture_row, Scope::Read).unwrap(),
            [&Setting::Peq(curve.clone())],
            None,
        );

        let recovery = ReadRecovery::default();
        recovery.require_for_test(&recovering_row, CapabilityId::AudioPeq);
        let dashboard = Dashboard {
            devices: vec![
                ext.clone(),
                no_eq.clone(),
                recovering_row.clone(),
                fixture_row.clone(),
            ],
            connected_models: Vec::new(),
        };
        let mut telemetry = HashMap::from([
            (ext.plugin_id.clone(), ext_cache),
            (no_eq.plugin_id.clone(), no_eq_cache),
            (recovering_row.plugin_id.clone(), rec_cache),
            (fixture_row.plugin_id.clone(), fix_cache),
        ]);

        // Synthetic mode skips fixture.* while still targeting real external DACs with confirmed EQ.
        let targets = telemetry_preset_targets(Some(&dashboard), &telemetry, &recovery, true);
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].plugin_id, ext.plugin_id);
        assert_eq!(targets[0].content_sha256.as_deref(), Some(hash_v1.as_str()));

        // Stale fingerprint result is ignored without mutating cache.
        let preset = EqPreset {
            name: "新预设".into(),
            description: String::new(),
            group: PresetGroup::Custom,
            source: PresetSource::LocalCustom,
            curve,
        };
        assert!(!apply_loaded_telemetry_presets(
            Some(&dashboard),
            &mut telemetry,
            &recovery,
            vec![(ext.plugin_id.clone(), Some(hash_v2), vec![preset.clone()])],
        ));
        assert_eq!(
            super::cards::summary(&ext, telemetry.get(&ext.plugin_id), None)
                .unwrap()
                .detail,
            Some(super::cards::CardDetail::Metric(
                super::cards::Metric::text("EQ", "已确认曲线")
            ))
        );

        // Matching fingerprint resolves the card EQ label immediately, and repeating same presets returns false.
        assert!(apply_loaded_telemetry_presets(
            Some(&dashboard),
            &mut telemetry,
            &recovery,
            vec![(
                ext.plugin_id.clone(),
                Some(hash_v1.clone()),
                vec![preset.clone()]
            )],
        ));
        assert_eq!(
            super::cards::summary(&ext, telemetry.get(&ext.plugin_id), None)
                .unwrap()
                .detail,
            Some(super::cards::CardDetail::Metric(
                super::cards::Metric::text("EQ", "新预设")
            ))
        );
        assert!(!apply_loaded_telemetry_presets(
            Some(&dashboard),
            &mut telemetry,
            &recovery,
            vec![(ext.plugin_id.clone(), Some(hash_v1), vec![preset])],
        ));
    }

    #[test]
    fn theme_resolution_follows_system_bidirectionally_and_ignores_system_changes_in_manual_or_forced_mode()
     {
        use super::{ThemeMode, ThemePreference, resolve_theme_mode};

        assert_eq!(
            resolve_theme_mode(None, ThemePreference::System, ThemeMode::Light),
            ThemeMode::Light
        );
        assert_eq!(
            resolve_theme_mode(None, ThemePreference::System, ThemeMode::Dark),
            ThemeMode::Dark
        );

        let sequence = [ThemeMode::Light, ThemeMode::Dark, ThemeMode::Light];
        let resolved: Vec<_> = sequence
            .into_iter()
            .map(|system| resolve_theme_mode(None, ThemePreference::System, system))
            .collect();
        assert_eq!(
            resolved,
            vec![ThemeMode::Light, ThemeMode::Dark, ThemeMode::Light]
        );

        assert_eq!(
            resolve_theme_mode(None, ThemePreference::Light, ThemeMode::Dark),
            ThemeMode::Light
        );
        assert_eq!(
            resolve_theme_mode(None, ThemePreference::Light, ThemeMode::Light),
            ThemeMode::Light
        );
        assert_eq!(
            resolve_theme_mode(None, ThemePreference::Dark, ThemeMode::Light),
            ThemeMode::Dark
        );
        assert_eq!(
            resolve_theme_mode(None, ThemePreference::Dark, ThemeMode::Dark),
            ThemeMode::Dark
        );

        assert_eq!(
            resolve_theme_mode(
                Some(ThemeMode::Dark),
                ThemePreference::Light,
                ThemeMode::Light
            ),
            ThemeMode::Dark
        );
        assert_eq!(
            resolve_theme_mode(
                Some(ThemeMode::Light),
                ThemePreference::Dark,
                ThemeMode::Dark
            ),
            ThemeMode::Light
        );
        assert_eq!(
            resolve_theme_mode(
                Some(ThemeMode::Light),
                ThemePreference::System,
                ThemeMode::Dark
            ),
            ThemeMode::Light
        );
    }
}
