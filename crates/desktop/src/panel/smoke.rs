//! Synthetic devices for the isolated, opt-in native window test only.

use std::{ffi::OsStr, process::ExitCode};

use gpui_kit::{Context, Window, component::ThemeMode};
use rigpanel_platform::{
    CapabilityId, Connection, ConnectionEpoch, ControlPermissions, CustomSettingKey, Dashboard,
    DeviceCategory, DirectAuthorizationEpoch, DirectCustomSetting, EndpointCounts, FirmwareVersion,
    HidCollectionSpec, HidTopologyEpoch, Inspection, ModelRow, Observation, ObservedState,
    PowerSource,
    plugin_management::{DirectGrantPreview, PluginInfo},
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
    installed: bool,
) -> ModelRow {
    let controls_available = category == DeviceCategory::DacAmp;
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
        image_asset: None,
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
        inspect_available: true,
        battery_available: power_source == PowerSource::Battery,
        content_sha256: None,
        declared_capabilities: Vec::new(),
        custom_settings: Vec::new(),
        installed,
        connected: connected_count != 0,
        controls_available,
        adjust_available: controls_available,
        onboard_available: controls_available,
        control_permissions: ControlPermissions {
            read: matches!(category, DeviceCategory::Mouse),
            ..Default::default()
        },
        direct_permissions: Default::default(),
        direct_authorization: None,
        direct_inspect_authorization: None,
        direct_read_authorization: None,
        direct_available: Default::default(),
        direct_settings: Vec::new(),
        eq_sample_rate_hz: controls_available.then_some(96_000),
    }
}

pub(super) fn direct_preview(row: &ModelRow) -> DirectGrantPreview {
    DirectGrantPreview::fixture(
        PluginInfo {
            name: row.name.clone(),
            plugin_id: row.plugin_id.clone(),
            distribution_version: "0.1.0".into(),
            vendor_id: row.vendor_id,
            product_id: row.product_id,
            connection: row.connection,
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
        keyboard.inspect_available = false;
        keyboard.direct_available.inspect = true;
        keyboard.hid_interface = Some(0);
        keyboard.hid_topology = Some(HidTopologyEpoch::fixture([1, 1, 2, 1, 3, 1, 0, 0]));
        keyboard.declared_capabilities = vec![CapabilityId::DeviceFirmwareVersion];
        let amp = model("fixture.amp", "测试耳放", DacAmp, WiredOnly, 1, true);
        let devices = vec![
            amp,
            model("fixture.mouse", "测试无线鼠标", Mouse, Battery, 1, true),
            keyboard,
            model(
                "fixture.offline",
                "离线测试音频盒 · 带有很长中文名称的合成桌面设备（只读）",
                AudioBox,
                WiredOnly,
                0,
                true,
            ),
            model(
                "fixture.audio",
                "已连接测试音频盒",
                AudioBox,
                WiredOnly,
                1,
                true,
            ),
        ];
        let mut mouse = CardTelemetry::default();
        mouse.battery = Some(BatteryTelemetry {
            percent: 18,
            charging: false,
        });
        mouse.mouse = MouseTelemetry {
            dpi: Some(1600),
            report_rate_hz: Some(4000),
            profile: Some("灵敏度 A".into()),
        };
        panel.telemetry.insert("fixture.mouse".into(), mouse);
        let connected_models = devices
            .iter()
            .filter(|row| row.connected)
            .map(|row| (row.vendor_id, row.product_id))
            .collect();
        panel.dashboard = Some(Dashboard {
            devices,
            connected_models,
        });
        panel
    }

    pub(super) fn sync_smoke_permissions(&mut self, id: &str, permissions: ControlPermissions) {
        if let Some(row) = self
            .dashboard
            .as_mut()
            .and_then(|d| d.devices.iter_mut().find(|row| row.plugin_id == id))
        {
            row.control_permissions = permissions;
            row.installed |= permissions.read;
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
                let work = cx.background_executor().spawn(async move {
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
                            // A real temporary package and grant store, an entirely
                            // synthetic connected device and settings transport.
                            for row in dashboard.devices.iter_mut().filter(|row| {
                                matches!(
                                    row.plugin_id.as_str(),
                                    "smoke.webp"
                                        | "smoke.custom-read"
                                        | "smoke.custom-mixed"
                                        | "smoke.microphone-gain"
                                        | "smoke.sources"
                                )
                            }) {
                                if row.plugin_id != "smoke.sources" || source_connected {
                                    mark_external_connected(row);
                                }
                            }
                            let _ = view.update(cx, |view, cx| {
                                if zero_plugins {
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
                                } else if let Some(current) = &mut view.dashboard {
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
                                    view.update_plugin_source_matches(cx);
                                    view.load_device_images(cx);
                                    view.refresh_telemetry_presets(cx);
                                }
                                cx.notify();
                            });
                        }
                        Err(err) if zero_plugins => {
                            let _ = view.update(cx, |view, cx| {
                                view.receive(super::Update::Snapshot(Err(err), 0, None), cx);
                                cx.notify();
                            });
                        }
                        Err(_) => {}
                    }
                })
                .detach();
            }
            Command::SetInstalled { id, installed } => {
                self.telemetry.remove(&id);
                if let Some(row) = self
                    .dashboard
                    .as_mut()
                    .unwrap()
                    .devices
                    .iter_mut()
                    .find(|row| row.plugin_id == id)
                {
                    self.notice = Some(if row.content_sha256.is_some() && installed {
                        Notice::error(
                            "未能启用设备",
                            "外部插件包不支持直接启用，请使用社区直通授权。".into(),
                        )
                    } else {
                        row.installed = installed;
                        Notice::info(
                            if installed {
                                "设备已启用"
                            } else {
                                "设备已停用"
                            },
                            String::new(),
                        )
                    });
                }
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
                            Notice::error("未能更新社区直通权限", "烟测收到的内容指纹不符".into())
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
                            Notice::info("社区直通权限已更新", String::new())
                        },
                    );
                }
            }
            Command::Inspect(row) => {
                if matches!(
                    row.plugin_id.as_str(),
                    "smoke.custom-read" | "smoke.custom-mixed"
                ) {
                    super::controls::record_direct_operation("custom-inspect");
                }
                let path = if row.content_sha256.is_some() {
                    rigpanel_platform::TrustPath::DirectHid
                } else {
                    rigpanel_platform::TrustPath::Bundled
                };
                let evidence = super::ReadEvidence::capture(&row, super::Scope::Inspect(path));
                let result = row
                    .connected
                    .then(|| inspection(&row))
                    .ok_or(rigpanel_platform::CapabilityError::TargetInvalid);
                if let Some(ticket) = inspection_ticket {
                    finish_live_debug(
                        &self.debug_output,
                        ticket,
                        inspection_debug_result(&result, true).into(),
                        cx,
                    );
                }
                self.record_inspection(
                    row.plugin_id,
                    result,
                    evidence,
                    row.content_sha256.is_none(),
                );
            }
        }
        cx.notify();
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
    let store = AppSettingsStore::for_smoke().expect("isolated native smoke settings and Run key");
    let loaded = store.load();
    let settings = loaded.settings;
    assert_eq!(
        run(
            move |window, cx| {
                simulate_monitor_dpi(window);
                let mut panel = Panel::smoke(window, cx);
                panel.preferences = Some(Preferences::new(store, loaded));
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
