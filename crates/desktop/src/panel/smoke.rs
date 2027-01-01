//! Synthetic devices for the isolated, opt-in native window test only.

use std::{ffi::OsStr, fs, path::PathBuf, process::ExitCode, time::Duration};

use gpui_kit::{Context, Window, component::ThemeMode};
use rigpanel_platform::{
    BatteryReading, CapabilityId, Connection, ConnectionEpoch, ControlPermissions,
    CustomSettingKey, Dashboard, DeviceCategory, DirectAuthorizationEpoch, DirectCustomSetting,
    DirectSetting, EndpointCounts, FirmwareVersion, GrantClass, HidCollectionSpec,
    HidTopologyEpoch, Inspection, ModelRow, Observation, ObservedState, PowerSource,
    plugin_management::{DirectGrantPreview, PluginInfo, PluginPermissions},
};

use crate::{app_settings::AppSettingsStore, lifecycle::PrimaryInstance};

use super::{
    CardTelemetry, Command, DebugTicket, Notice, Panel,
    app_preferences::Preferences,
    cards::{BatteryTelemetry, MouseTelemetry},
    finish_live_debug, inspection_debug_result, run,
};

mod sources;

pub(super) fn open_sources() -> Result<
    rigpanel_platform::plugin_sources::PluginSources,
    rigpanel_platform::plugin_sources::SourceError,
> {
    sources::open()
}

fn zero_plugins_smoke() -> bool {
    std::env::var_os("RIGPANEL_SMOKE_ZERO_PLUGINS").as_deref() == Some(OsStr::new("1"))
}

pub(super) fn model(
    id: &str,
    name: &str,
    category: DeviceCategory,
    power_source: PowerSource,
    connected_count: usize,
    _installed: bool,
) -> ModelRow {
    let dac = category == DeviceCategory::DacAmp;
    ModelRow {
        name: name.into(),
        vendor_id: 0xf103,
        product_id: category as u16 + 1,
        connection: match category {
            DeviceCategory::DacAmp => Connection::UsbTypeC,
            DeviceCategory::AudioBox => Connection::UsbTypeCAudioBox,
            _ => Connection::Usb,
        },
        category,
        power_source,
        package_image_declared: false,
        package_presets_declared: false,
        connected_count,
        connection_epoch: (connected_count != 0).then(|| ConnectionEpoch::fixture(1)),
        hid_interface: None,
        hid_topology: None,
        plugin_id: id.into(),
        short_name: name.into(),
        inspect_capability: match category {
            DeviceCategory::AudioBox => CapabilityId::AudioEndpointInventory,
            _ => CapabilityId::DeviceFirmwareVersion,
        },
        content_sha256: None,
        declared_capabilities: Vec::new(),
        custom_settings: Vec::new(),
        connected: connected_count != 0,
        direct_permissions: Default::default(),
        direct_authorization: None,
        direct_inspect_authorization: None,
        direct_read_authorization: None,
        direct_available: Default::default(),
        direct_settings: Vec::new(),
        eq_sample_rate_hz: dac.then_some(96_000),
        telemetry: rigpanel_platform::ModelTelemetryInfo {
            logical_device: Some(rigpanel_platform::LogicalDeviceId::new(id)),
            ..rigpanel_platform::ModelTelemetryInfo::default()
        },
    }
}

pub(super) fn direct_preview(row: &ModelRow) -> DirectGrantPreview {
    DirectGrantPreview::fixture(
        PluginInfo {
            name: row.name.clone(),
            plugin_id: row.plugin_id.clone(),
            distribution_version: "0.2.0".into(),
            vendor_id: row.vendor_id,
            product_id: row.product_id,
            connection: row.connection,
            all_matches: vec![rigpanel_platform::ExternalMatch::new(
                row.vendor_id,
                row.product_id,
                row.connection,
            )],
            hid: HidCollectionSpec {
                interface: row.hid_interface.unwrap_or(0),
                usage_page: 0xff01,
                usage: 1,
                input_bytes: 64,
                output_bytes: 64,
                input_report_id: 1,
                output_report_id: 1,
            },
            capabilities: row.declared_capabilities.clone(),
            custom_setting_labels: row
                .custom_settings
                .iter()
                .map(|setting| setting.label.clone())
                .collect(),
            content_sha256: row.content_sha256.clone().unwrap_or_default(),
        },
        row.direct_available,
        row.direct_permissions,
        row.direct_settings.clone(),
        row.custom_settings
            .iter()
            .map(|setting| DirectCustomSetting {
                key: CustomSettingKey {
                    plugin_id: row.plugin_id.clone(),
                    id: setting.id.clone(),
                },
                label: setting.label.clone(),
                write: setting.write_grant(),
            })
            .collect(),
    )
}

pub(super) fn mark_external_connected(row: &mut ModelRow) {
    row.connected = true;
    row.connected_count = 1;
    row.connection_epoch = Some(ConnectionEpoch::fixture(2));
    row.hid_interface = Some(0);
    row.hid_topology = Some(HidTopologyEpoch::fixture([1, 2, 2, 2, 3, 2, 0, 0]));
}

struct BatteryFixtureState {
    connected_count: usize,
    epoch: u64,
    reading: Option<BatteryReading>,
}

fn battery_fixture_path() -> Option<PathBuf> {
    std::env::var_os("RIGPANEL_SMOKE_BATTERY_FIXTURE_FILE")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn read_battery_fixture() -> Option<BatteryFixtureState> {
    let text = fs::read_to_string(battery_fixture_path()?).ok()?;
    let mut connected_count = 1usize;
    let mut epoch = 1u64;
    let mut reading = None;
    for line in text.lines() {
        let line = line.trim();
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key.trim() {
            "connected" => {
                if let Ok(count) = value.trim().parse::<usize>() {
                    connected_count = count;
                }
            }
            "epoch" => {
                if let Ok(parsed) = value.trim().parse::<u64>() {
                    epoch = parsed;
                }
            }
            "reading" => {
                let value = value.trim();
                if value.eq_ignore_ascii_case("none") {
                    reading = None;
                } else if let Some((percent, state)) = value.split_once(',')
                    && let Ok(percent) = percent.trim().parse::<u8>()
                {
                    let charging = match state.trim() {
                        "charging" => Some(true),
                        "discharging" => Some(false),
                        _ => None,
                    };
                    if let Some(charging) = charging {
                        reading = BatteryReading::new(percent, charging).ok();
                    }
                }
            }
            _ => {}
        }
    }
    Some(BatteryFixtureState {
        connected_count,
        epoch,
        reading,
    })
}

pub(super) fn battery_reading(row: &ModelRow) -> Option<BatteryReading> {
    (row.plugin_id == "smoke.battery")
        .then(read_battery_fixture)
        .flatten()
        .and_then(|fixture| fixture.reading)
}

fn apply_battery_fixture(row: &mut ModelRow) {
    let Some(fixture) = read_battery_fixture() else {
        return;
    };
    row.connected_count = fixture.connected_count;
    row.connected = fixture.connected_count != 0;
    row.connection_epoch =
        (fixture.connected_count != 0).then(|| ConnectionEpoch::fixture(fixture.epoch));
    row.hid_interface = Some(0);
    row.hid_topology =
        (fixture.connected_count != 0).then(|| HidTopologyEpoch::fixture([1, 2, 2, 2, 3, 2, 0, 0]));
}

fn parse_simulated_appearance(raw: &str) -> Option<Option<ThemeMode>> {
    match raw.trim() {
        "light" => Some(Some(ThemeMode::Light)),
        "dark" => Some(Some(ThemeMode::Dark)),
        "" | "system" => Some(None),
        _ => None,
    }
}

/// Exercise the native renderer's DPI-change path on a single-DPI test display.
/// Only the synthetic window receives the message. Windows preferences stay intact.
fn simulate_monitor_dpi(window: &Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::{
        Foundation::{HWND, RECT},
        UI::WindowsAndMessaging::{GetWindowRect, SendMessageW, WM_DPICHANGED},
    };

    let Some(dpi) = std::env::var("RIGPANEL_SMOKE_RENDER_DPI")
        .ok()
        .and_then(|value| value.parse::<usize>().ok())
        .filter(|dpi| matches!(dpi, 96 | 120 | 144))
    else {
        return;
    };
    let RawWindowHandle::Win32(handle) = HasWindowHandle::window_handle(window).unwrap().as_raw()
    else {
        return;
    };
    let handle = handle.hwnd;
    // Send from a different thread so that the window finishes initialization
    // before its ordinary DPI handler processes the synchronous message.
    std::thread::spawn(move || {
        let hwnd = handle.get() as HWND;
        let mut rect = RECT::default();
        // SAFETY: this is the test window in the same process. SendMessageW
        // keeps `rect` alive for the entire synchronous call.
        unsafe {
            if GetWindowRect(hwnd, &mut rect) != 0 {
                rect.right += 1; // cause the new scale to be reflected in WM_SIZE
                SendMessageW(
                    hwnd,
                    WM_DPICHANGED,
                    dpi | (dpi << 16),
                    &raw const rect as isize,
                );
            }
        }
    });
}

fn inspection(row: &ModelRow) -> (String, Inspection) {
    let value = match row.inspect_capability {
        CapabilityId::DeviceFirmwareVersion => FirmwareVersion::parse("0.5").unwrap().into(),
        CapabilityId::AudioEndpointInventory => EndpointCounts {
            playback: 1,
            capture: 1,
        }
        .into(),
        _ => unreachable!("fixture only produces these two inspections"),
    };
    let report = Inspection {
        total: 1,
        observations: vec![ObservedState {
            capability: row.inspect_capability,
            selector: None,
            result: Observation::Known(value),
        }],
    };
    (rigpanel_presentation::inspection(&report).unwrap(), report)
}

impl Panel {
    fn smoke(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let mut panel = Self::empty(window, cx);
        panel.synthetic = true;
        panel.platform_ctx = std::env::var_os("LOCALAPPDATA")
            .and_then(|base| rigpanel_platform::DataDir::from_local_app_data(base).ok())
            .map(|data_dir| {
                let mut ctx = rigpanel_platform::PlatformContext::new(data_dir);
                if let Some(worker) = std::env::var_os("RIGPANEL_SMOKE_WORKER")
                    .filter(|value| !value.is_empty())
                    .map(PathBuf::from)
                    .filter(|path| path.is_file())
                {
                    ctx = ctx.with_worker_executable(worker);
                }
                ctx
            });
        if std::env::var_os("RIGPANEL_SMOKE_MICROPHONE_GAIN_ONLY").as_deref()
            != Some(OsStr::new("1"))
        {
            panel
                .plugin_sources
                .update(cx, |service, cx| service.start(sources::open, cx));
        }
        if zero_plugins_smoke() {
            panel.rejected_plugins = rigpanel_platform::plugin_management::list()
                .map(|list| list.rejected.len())
                .unwrap_or(0);
            if sources::initial_scan_hold() {
                panel.begin(Command::Refresh, cx);
                return panel;
            }
            panel.dashboard = Some(Dashboard {
                devices: Vec::new(),
                connected_models: sources::device_connected()
                    .then_some(sources::DEVICE)
                    .into_iter()
                    .collect(),
            });
            return panel;
        }
        use DeviceCategory::{AudioBox, DacAmp, Keyboard, Mouse};
        use PowerSource::{Battery, WiredOnly};
        let topology = HidTopologyEpoch::fixture([1, 1, 2, 1, 3, 1, 0, 0]);
        let mut keyboard = model(
            concat!(
                "fixture.keyboard.mmmmmmmmmmmmmmm",
                "mmmmmmmmmmmmmmmmmmmmmmmmmmmmmmmm",
                "mmmmmmmmmmmmmmmm"
            ),
            "测试磁轴键盘",
            Keyboard,
            WiredOnly,
            1,
            false,
        );
        keyboard.content_sha256 =
            Some("a536c2f759e1bc84367a3d5b9dfe8434a8bc012c3b458a27cc8fd5d9f5e11976".into());
        keyboard.direct_available.inspect = true;
        keyboard.hid_interface = Some(0);
        keyboard.hid_topology = Some(topology.clone());
        keyboard.declared_capabilities = vec![CapabilityId::DeviceFirmwareVersion];

        let mut amp = model("fixture.amp", "测试耳放", DacAmp, WiredOnly, 1, false);
        amp.content_sha256 = Some("1".repeat(64));
        amp.package_presets_declared = true;
        amp.hid_interface = Some(0);
        amp.hid_topology = Some(topology.clone());
        amp.declared_capabilities = vec![
            CapabilityId::DeviceFirmwareVersion,
            CapabilityId::AudioDeviceVolume,
            CapabilityId::AudioOutputGain,
            CapabilityId::AudioAmplifierMode,
            CapabilityId::AudioDigitalFilter,
            CapabilityId::AudioMicGain,
            CapabilityId::AudioChannelBalance,
            CapabilityId::AudioPeq,
        ];
        amp.direct_settings = vec![
            DirectSetting {
                capability: CapabilityId::AudioDeviceVolume,
                write: Some(GrantClass::Adjust),
            },
            DirectSetting {
                capability: CapabilityId::AudioOutputGain,
                write: Some(GrantClass::Adjust),
            },
            DirectSetting {
                capability: CapabilityId::AudioAmplifierMode,
                write: Some(GrantClass::Adjust),
            },
            DirectSetting {
                capability: CapabilityId::AudioDigitalFilter,
                write: Some(GrantClass::Adjust),
            },
            DirectSetting {
                capability: CapabilityId::AudioMicGain,
                write: Some(GrantClass::Adjust),
            },
            DirectSetting {
                capability: CapabilityId::AudioChannelBalance,
                write: Some(GrantClass::Adjust),
            },
            DirectSetting {
                capability: CapabilityId::AudioPeq,
                write: Some(GrantClass::Onboard),
            },
        ];
        amp.direct_available = PluginPermissions {
            inspect: true,
            settings: ControlPermissions {
                read: true,
                adjust: true,
                onboard: true,
            },
            background_battery: false,
        };
        amp.direct_permissions = PluginPermissions {
            inspect: true,
            ..Default::default()
        };
        amp.direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));
        amp.direct_inspect_authorization = Some(DirectAuthorizationEpoch::fixture(1));

        let mut mouse = model("fixture.mouse", "测试无线鼠标", Mouse, Battery, 1, false);
        mouse.content_sha256 = Some("2".repeat(64));
        mouse.hid_interface = Some(0);
        mouse.hid_topology = Some(topology.clone());
        mouse.declared_capabilities = vec![CapabilityId::DeviceFirmwareVersion];
        mouse.direct_available = PluginPermissions {
            inspect: true,
            settings: ControlPermissions::default(),
            background_battery: true,
        };
        mouse.direct_permissions = PluginPermissions {
            inspect: true,
            settings: ControlPermissions {
                read: true,
                adjust: false,
                onboard: false,
            },
            background_battery: true,
        };
        mouse.direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));
        mouse.direct_inspect_authorization = Some(DirectAuthorizationEpoch::fixture(1));
        mouse.direct_read_authorization = Some(DirectAuthorizationEpoch::fixture(1));

        let mut offline = model(
            "fixture.offline",
            "离线测试音频盒 · 带有很长中文名称的合成桌面设备（只读）",
            AudioBox,
            WiredOnly,
            0,
            false,
        );
        offline.content_sha256 = Some("4".repeat(64));
        offline.hid_interface = Some(0);
        offline.declared_capabilities = vec![CapabilityId::AudioEndpointInventory];
        offline.direct_available.inspect = true;
        offline.direct_permissions.inspect = true;
        offline.direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));
        offline.direct_inspect_authorization = Some(DirectAuthorizationEpoch::fixture(1));

        let mut audio = model(
            "fixture.audio",
            "已连接测试音频盒",
            AudioBox,
            WiredOnly,
            1,
            false,
        );
        audio.content_sha256 = Some("5".repeat(64));
        audio.hid_interface = Some(0);
        audio.hid_topology = Some(topology);
        audio.declared_capabilities = vec![CapabilityId::AudioEndpointInventory];
        audio.direct_available.inspect = true;
        audio.direct_permissions.inspect = true;
        audio.direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));
        audio.direct_inspect_authorization = Some(DirectAuthorizationEpoch::fixture(1));

        let mut mouse_telemetry = CardTelemetry::default();
        mouse_telemetry.battery = Some(BatteryTelemetry {
            percent: 18,
            charging: false,
        });
        if let Some(evidence) = crate::panel::readbacks::ReadEvidence::capture(
            &mouse,
            crate::panel::readbacks::Scope::Read,
        ) {
            mouse_telemetry.record_mouse(
                evidence,
                MouseTelemetry {
                    dpi: Some((1600, 1600)),
                    report_rate_hz: Some(4000),
                    profile: Some("灵敏度 A".into()),
                },
            );
        }
        let devices = vec![amp, mouse, keyboard, offline, audio];
        panel
            .telemetry
            .insert("fixture.mouse".into(), mouse_telemetry);
        let connected_models = devices
            .iter()
            .filter(|row| row.connected)
            .map(|row| (row.vendor_id, row.product_id))
            .collect();
        panel.dashboard = Some(Dashboard {
            devices,
            connected_models,
        });
        let profiles_page = panel.ensure_profiles_page(window, cx);
        profiles_page.update(cx, |page, cx| page.install_smoke_fixture(cx));
        let macros_page = panel.ensure_macros_page(window, cx);
        macros_page.update(cx, |page, cx| page.install_smoke_fixture(window, cx));
        panel
    }

    pub(super) fn sync_smoke_permissions(
        &mut self,
        id: &str,
        permissions: PluginPermissions,
        auth: Option<DirectAuthorizationEpoch>,
        inspect_auth: Option<DirectAuthorizationEpoch>,
        read_auth: Option<DirectAuthorizationEpoch>,
    ) {
        if let Some(row) = self
            .dashboard
            .as_mut()
            .and_then(|d| d.devices.iter_mut().find(|row| row.plugin_id == id))
        {
            row.direct_permissions = permissions;
            row.direct_authorization = auth;
            row.direct_inspect_authorization = inspect_auth;
            row.direct_read_authorization = read_auth;
        }
    }

    pub(super) fn smoke_command(
        &mut self,
        command: Command,
        inspection_ticket: Option<DebugTicket>,
        cx: &mut Context<Self>,
    ) {
        match command {
            Command::Refresh => {
                let zero_plugins = zero_plugins_smoke();
                if zero_plugins {
                    self.busy = Some(command.pending());
                    cx.notify();
                }
                let work = cx.background_executor().spawn(async move {
                    if zero_plugins {
                        for _ in 0..200 {
                            if !sources::initial_scan_hold() {
                                break;
                            }
                            std::thread::sleep(Duration::from_millis(50));
                        }
                    }
                    if zero_plugins && sources::refresh_failed() {
                        return (
                            Err(rigpanel_platform::PlatformError::PluginInventory),
                            0,
                            false,
                        );
                    }
                    let dashboard = rigpanel_platform::offline_fixture_dashboard();
                    let rejected_plugins = if dashboard.is_ok() {
                        rigpanel_platform::plugin_management::list()
                            .map(|list| list.rejected.len())
                            .unwrap_or(0)
                    } else {
                        0
                    };
                    (dashboard, rejected_plugins, sources::device_connected())
                });
                cx.spawn(async move |view, cx| {
                    let (dashboard, rejected_plugins, source_connected) = work.await;
                    match dashboard {
                        Ok(mut dashboard) => {
                            let explicit_counts = sources::connected_counts();
                            // A real temporary package and grant store, an entirely
                            // synthetic connected device and settings transport.
                            for row in dashboard.devices.iter_mut() {
                                if let Some(&count) = explicit_counts.get(&row.plugin_id) {
                                    row.connected = count != 0;
                                    row.connected_count = count;
                                    row.connection_epoch =
                                        (count != 0).then(|| ConnectionEpoch::fixture(2));
                                    row.hid_interface = Some(0);
                                    row.hid_topology = (count != 0).then(|| {
                                        HidTopologyEpoch::fixture([1, 2, 2, 2, 3, 2, 0, 0])
                                    });
                                } else if matches!(
                                    row.plugin_id.as_str(),
                                    "smoke.webp"
                                        | "smoke.custom-read"
                                        | "smoke.custom-mixed"
                                        | "smoke.microphone-gain"
                                        | "smoke.sources"
                                        | "example.atk-f1-extreme-demo"
                                        | "example.asus-tx75-analog-demo"
                                        | "smoke.no-image-mouse"
                                ) && (row.plugin_id != "smoke.sources"
                                    || source_connected)
                                {
                                    mark_external_connected(row);
                                }
                                if row.plugin_id == "smoke.battery" {
                                    apply_battery_fixture(row);
                                }
                            }
                            let _ = view.update(cx, |view, cx| {
                                if zero_plugins {
                                    view.busy = None;
                                    dashboard.connected_models = dashboard
                                        .devices
                                        .iter()
                                        .filter(|row| row.connected)
                                        .map(|row| (row.vendor_id, row.product_id))
                                        .chain(source_connected.then_some(sources::DEVICE))
                                        .collect();
                                    dashboard.connected_models.sort_unstable();
                                    dashboard.connected_models.dedup();
                                    view.receive(
                                        super::Update::Snapshot(
                                            Ok(dashboard),
                                            rejected_plugins,
                                            None,
                                        ),
                                        cx,
                                    );
                                    view.refresh_plugin_catalog_when_idle(cx);
                                } else if let Some(mut current) = view.dashboard.take() {
                                    view.rejected_plugins = rejected_plugins;
                                    current
                                        .devices
                                        .retain(|row| row.plugin_id.starts_with("fixture."));
                                    current.devices.extend(dashboard.devices);
                                    current.connected_models = current
                                        .devices
                                        .iter()
                                        .filter(|row| row.connected)
                                        .map(|row| (row.vendor_id, row.product_id))
                                        .chain(source_connected.then_some(sources::DEVICE))
                                        .collect();
                                    view.battery_dashboard_changed(Some(&current), cx);
                                    view.dashboard = Some(current);
                                    view.update_plugin_source_matches(cx);
                                    view.load_device_images(cx);
                                    view.refresh_telemetry_presets(cx);
                                }
                                cx.notify();
                            });
                        }
                        Err(err) if zero_plugins => {
                            let _ = view.update(cx, |view, cx| {
                                view.busy = None;
                                view.receive(super::Update::Snapshot(Err(err), 0, None), cx);
                                view.refresh_plugin_catalog_when_idle(cx);
                                cx.notify();
                            });
                        }
                        Err(_) => {}
                    }
                })
                .detach();
            }
            Command::SetDirectPermission { preview, selected } => {
                let id = preview.plugin.plugin_id;
                let expected_sha256 = preview.plugin.content_sha256;
                self.telemetry.remove(&id);
                if let Some(row) = self
                    .dashboard
                    .as_mut()
                    .unwrap()
                    .devices
                    .iter_mut()
                    .find(|row| row.plugin_id == id)
                {
                    self.notice = Some(
                        if row.content_sha256.as_deref() != Some(expected_sha256.as_str()) {
                            Notice::error("未能更新设备控制权限", "烟测收到的内容指纹不符".into())
                        } else {
                            let granted = selected != Default::default();
                            row.direct_permissions = selected;
                            row.direct_authorization =
                                granted.then(|| DirectAuthorizationEpoch::fixture(1));
                            row.direct_inspect_authorization = selected
                                .inspect
                                .then(|| DirectAuthorizationEpoch::fixture(1));
                            row.direct_read_authorization = selected
                                .settings
                                .read
                                .then(|| DirectAuthorizationEpoch::fixture(1));
                            Notice::info("设备控制权限已更新", String::new())
                        },
                    );
                }
                self.sync_tray_battery(cx);
            }
            Command::Inspect(row) => {
                if matches!(
                    row.plugin_id.as_str(),
                    "smoke.custom-read" | "smoke.custom-mixed"
                ) {
                    super::controls::record_direct_operation("custom-inspect");
                }
                let evidence = super::ReadEvidence::capture(&row, super::Scope::Inspect);
                let result = row
                    .connected
                    .then(|| inspection(&row))
                    .ok_or(rigpanel_platform::CapabilityError::TargetInvalid);
                if let Some(ticket) = inspection_ticket {
                    finish_live_debug(
                        &self.debug_output,
                        ticket,
                        inspection_debug_result(&result, evidence.is_some()).into(),
                        cx,
                    );
                }
                self.record_inspection(row.plugin_id, result, evidence, cx);
            }
        }
        cx.notify();
    }

    fn start_smoke_watchers(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(path) = std::env::var_os("RIGPANEL_SMOKE_APPEARANCE_FILE")
            .filter(|value| !value.is_empty())
            .map(PathBuf::from)
        {
            let executor = cx.background_executor().clone();
            let mut last = fs::read_to_string(&path).ok();
            if let Some(Some(initial)) = last.as_deref().and_then(parse_simulated_appearance) {
                self.simulated_system_appearance = Some(initial);
                self.handle_system_appearance_change(initial, window, cx);
            }
            self._smoke_tasks
                .push(cx.spawn_in(window, async move |view, cx| {
                    loop {
                        executor.timer(Duration::from_millis(60)).await;
                        let Ok(raw) = fs::read_to_string(&path) else {
                            continue;
                        };
                        if last.as_deref() == Some(raw.as_str()) {
                            continue;
                        }
                        let Some(parsed) = parse_simulated_appearance(&raw) else {
                            continue;
                        };
                        last = Some(raw);
                        if view
                            .update_in(cx, |view, window, cx| {
                                view.simulated_system_appearance = parsed;
                                let system =
                                    parsed.unwrap_or_else(|| ThemeMode::from(window.appearance()));
                                view.handle_system_appearance_change(system, window, cx);
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                }));
        }
        if let Some(path) = battery_fixture_path() {
            self.begin(Command::Refresh, cx);
            let executor = cx.background_executor().clone();
            let mut last = fs::read(&path).ok();
            self._smoke_tasks
                .push(cx.spawn_in(window, async move |view, cx| {
                    loop {
                        executor.timer(Duration::from_millis(80)).await;
                        let Ok(bytes) = fs::read(&path) else {
                            continue;
                        };
                        if last.as_ref() == Some(&bytes) {
                            continue;
                        }
                        let Ok(started) = view.update_in(cx, |view, _, cx| {
                            if view.busy.is_some() {
                                return false;
                            }
                            view.begin(Command::Refresh, cx);
                            true
                        }) else {
                            break;
                        };
                        if started {
                            last = Some(bytes);
                        }
                    }
                }));
        }
    }
}

#[test]
#[ignore = "opens a native Windows window; use scripts/smoke-desktop.ps1"]
fn native_desktop_smoke() {
    assert_eq!(
        std::env::var_os("RIGPANEL_NATIVE_SMOKE").as_deref(),
        Some(OsStr::new("1")),
        "launch with the isolated native smoke script"
    );
    let theme = match std::env::var("RIGPANEL_SMOKE_THEME").as_deref() {
        Ok("dark") => Some(ThemeMode::Dark),
        Ok("light") => Some(ThemeMode::Light),
        _ => None,
    };
    let minimized =
        std::env::var_os("RIGPANEL_SMOKE_MINIMIZED").as_deref() == Some(OsStr::new("1"));
    let Some(primary) =
        PrimaryInstance::for_smoke(minimized).expect("acquire isolated native desktop instance")
    else {
        return;
    };
    let data_dir = std::env::var_os("LOCALAPPDATA")
        .and_then(|base| rigpanel_platform::DataDir::from_local_app_data(base).ok());
    let store = AppSettingsStore::for_smoke(data_dir.as_ref())
        .expect("isolated native smoke settings and Run key");
    let loaded = store.load();
    let settings = loaded.settings.clone();
    assert_eq!(
        run(
            move |window, cx| {
                simulate_monitor_dpi(window);
                let mut panel = Panel::smoke(window, cx);
                panel.preferences = Some(Preferences::new(store, loaded));
                panel.start_smoke_watchers(window, cx);
                panel
            },
            theme,
            &primary,
            settings,
            minimized,
        ),
        ExitCode::SUCCESS
    );
}
