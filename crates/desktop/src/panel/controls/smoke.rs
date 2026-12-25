//! Desktop smoke backend.
//!
//! Disk-backed smoke packages (`smoke.webp`, `smoke.custom-read`,
//! `smoke.custom-mixed`, `smoke.microphone-gain`) execute through real
//! `rigpanel-platform` calls (`PlatformContext` with explicit `DataDir`) and
//! the supervised `rigpanel-worker-fixture.exe` mock HID worker over `RGP3`.
//! Only `fixture.amp` — an in-memory row synthesized in `panel/smoke.rs` with
//! no package file on disk — uses the minimal `AmpState` fallback below.

use std::{
    collections::HashMap,
    fs::{self, OpenOptions},
    io::Write,
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
    time::Duration,
};

use gpui_kit::{Context, Window};
use rigpanel_platform::{
    AmplifierMode, CapabilityId, ConnectionEpoch, DigitalFilter, DirectAuthorizationEpoch, EqBand,
    EqPreset, HidTopologyEpoch, OutputGain, PlatformContext, PresetGroup, PresetSource,
    plugin_management::PluginPermissions,
};
use serde_json::{Value, json};

use super::{
    ApplyResult, CapabilityError, Command, ControlPermissions, Controls, CustomValue, DebugOutput,
    EqCurve, LoadedPluginPresets, ModelRow, PresetChange, ReadFailure, ReadRecovery, Setting,
    SettingsPanel, Update,
};

/// Matches `BINDING` in `crates/worker/src/fixture_main.rs`.
const FIXTURE_BINDING: [u64; 8] = [253, 8732, 171, 7743, 456, 7780, 20, 30];
const FIXTURE_MARKER: &str = "scoped-worker-fixture";
const FIXTURE_SCRIPT: &str = "sessions.json";
const FIXTURE_TIMELINE: &str = "timeline.jsonl";

fn is_disk_smoke_package(id: &str) -> bool {
    matches!(
        id,
        "smoke.webp" | "smoke.custom-read" | "smoke.custom-mixed" | "smoke.microphone-gain"
    )
}

fn apply_fixture_binding(row: &mut ModelRow) {
    if row.connected {
        row.connection_epoch = Some(ConnectionEpoch::fixture_for_target(FIXTURE_BINDING));
        row.hid_interface = Some(0);
        row.hid_topology = Some(HidTopologyEpoch::fixture(FIXTURE_BINDING));
    }
}

pub(super) fn refresh_custom_model(
    ctx: &PlatformContext,
    id: &str,
) -> Result<ModelRow, CapabilityError> {
    let mut row = rigpanel_platform::offline_fixture_dashboard_with(ctx)
        .map_err(|_| CapabilityError::EnumerationFailed)?
        .devices
        .into_iter()
        .find(|row| row.plugin_id == id)
        .ok_or(CapabilityError::TargetInvalid)?;
    super::super::smoke::mark_external_connected(&mut row);
    if is_disk_smoke_package(id) {
        apply_fixture_binding(&mut row);
    }
    Ok(row)
}

struct SharedSmokeContext {
    base: PathBuf,
    worker: Option<PathBuf>,
    ctx: PlatformContext,
}

fn smoke_platform_context() -> Option<PlatformContext> {
    use std::sync::OnceLock;
    static SHARED: OnceLock<Mutex<Option<SharedSmokeContext>>> = OnceLock::new();

    let base = PathBuf::from(std::env::var_os("LOCALAPPDATA")?);
    let worker = std::env::var_os("RIGPANEL_SMOKE_WORKER")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .filter(|path| path.is_file());
    let mut slot = SHARED
        .get_or_init(|| Mutex::new(None))
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    if let Some(cached) = slot.as_ref()
        && cached.base == base
        && cached.worker == worker
    {
        return Some(cached.ctx.clone());
    }
    let data_dir = rigpanel_platform::DataDir::from_local_app_data(&base).ok()?;
    let mut ctx = PlatformContext::new(data_dir);
    if let Some(worker_path) = worker.clone() {
        ctx = ctx.with_worker_executable(worker_path);
    }
    *slot = Some(SharedSmokeContext {
        base,
        worker,
        ctx: ctx.clone(),
    });
    Some(ctx)
}

#[derive(Clone)]
pub(super) struct Fixture(Arc<Mutex<State>>);

struct State {
    /// Used only by the in-memory `fixture.amp` row defined in `panel/smoke.rs`.
    amp: AmpState,
    /// Mirrors the device registers backing `MockExchange` scripts for the
    /// disk-backed smoke packages executed in `rigpanel-worker-fixture.exe`.
    mock_custom: HashMap<&'static str, CustomValue>,
    mock_peq: EqCurve,
}

struct AmpState {
    direct_permissions: PluginPermissions,
    auth_epoch: u64,
    inspect_epoch: u64,
    read_epoch: u64,
    values: Vec<Setting>,
    presets: Vec<EqPreset>,
}

impl SettingsPanel {
    pub(in crate::panel) fn smoke_direct_state(
        &self,
    ) -> (
        PluginPermissions,
        Option<DirectAuthorizationEpoch>,
        Option<DirectAuthorizationEpoch>,
        Option<DirectAuthorizationEpoch>,
    ) {
        (
            self.state.row.direct_permissions,
            self.state.row.direct_authorization,
            self.state.row.direct_inspect_authorization,
            self.state.row.direct_read_authorization,
        )
    }

    pub(in crate::panel) fn smoke(
        device: &ModelRow,
        firmware: Option<super::FirmwareReadback>,
        prompt_on_entry: bool,
        debug_output: gpui_kit::Entity<DebugOutput>,
        recovery: ReadRecovery,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut normalized = device.clone();
        if is_disk_smoke_package(&normalized.plugin_id) {
            apply_fixture_binding(&mut normalized);
        }
        let ctx = smoke_platform_context();
        let mut view = Self::initial_view(&normalized, firmware, debug_output, recovery, ctx, cx);
        view.fixture = Some(Fixture::new(view.state.row.direct_permissions));
        view.activate(prompt_on_entry, window, cx);
        view
    }
}

fn default_curve() -> EqCurve {
    let mut curve = EqCurve {
        bands: [32, 63, 125, 250, 500, 1_000, 2_000, 4_000, 8_000, 16_000].map(|frequency_hz| {
            EqBand {
                frequency_hz,
                gain_cdb: 0,
                q_centi: 100,
            }
        }),
        preamp_db: 0,
    };
    curve.bands[1].gain_cdb = 320;
    curve.bands[4].gain_cdb = -160;
    curve.bands[6].gain_cdb = 235;
    curve
}

fn fixture_plugin_presets(base: &EqCurve) -> Vec<EqPreset> {
    [
        ("烟测曲线", PresetGroup::Music),
        ("烟测音乐二", PresetGroup::Music),
        ("烟测音乐三", PresetGroup::Music),
        ("烟测音乐四", PresetGroup::Music),
        ("烟测脚步", PresetGroup::Game),
        ("烟测枪声", PresetGroup::Game),
        ("烟测语音", PresetGroup::Game),
        ("烟测氛围", PresetGroup::Game),
    ]
    .into_iter()
    .enumerate()
    .map(|(index, (name, group))| {
        let mut curve = base.clone();
        curve.bands[0].gain_cdb = index as i16 * 100;
        EqPreset {
            name: name.into(),
            description: "此曲线来自合成测试。".into(),
            group,
            source: PresetSource::Plugin,
            curve,
        }
    })
    .collect()
}

fn local_app_data() -> PathBuf {
    PathBuf::from(std::env::var_os("LOCALAPPDATA").expect("isolated smoke LOCALAPPDATA"))
}

fn mic_state_path() -> PathBuf {
    PathBuf::from(
        std::env::var_os("RIGPANEL_SMOKE_DIRECT_IO_FILE").expect("isolated direct smoke log"),
    )
    .with_file_name("microphone-gain-ticks.txt")
}

fn read_mic_ticks() -> i8 {
    fs::read_to_string(mic_state_path())
        .expect("read synthetic microphone state")
        .trim()
        .parse()
        .expect("synthetic microphone gain in integer ticks")
}

fn pad64(mut bytes: Vec<u8>) -> Vec<u8> {
    bytes.resize(64, 0);
    bytes
}

fn mock_query(request: Vec<u8>, reply: Vec<u8>) -> Value {
    json!({ "query": { "request": request, "replies": [reply] } })
}

fn mock_query_64(request: Vec<u8>, reply: Vec<u8>) -> Value {
    mock_query(request, pad64(reply))
}

fn mock_send(request: Vec<u8>) -> Value {
    json!({ "send": { "request": request } })
}

fn encode_peq_frame(report_id: u8, cmd: u8, curve: &EqCurve) -> Vec<u8> {
    let mut frame = Vec::with_capacity(63);
    frame.push(report_id);
    frame.push(cmd);
    frame.push(curve.preamp_db as u8);
    for band in &curve.bands {
        frame.extend_from_slice(&band.frequency_hz.to_le_bytes());
        frame.extend_from_slice(&band.gain_cdb.to_le_bytes());
        frame.extend_from_slice(&band.q_centi.to_le_bytes());
    }
    frame
}

fn encode_i32_frame(cmd: u8, value: i32) -> Vec<u8> {
    let mut frame = vec![1, cmd];
    frame.extend_from_slice(&value.to_le_bytes());
    frame
}

fn queue_fixture_session(data: &Path, target: Value, exchanges: Vec<Value>) {
    let marker = data.join(FIXTURE_MARKER);
    if !marker.is_file() {
        fs::write(&marker, "").expect("create scoped-worker-fixture marker");
    }
    let consumed = fs::read_to_string(data.join(FIXTURE_TIMELINE))
        .unwrap_or_default()
        .lines()
        .count();
    let script_path = data.join(FIXTURE_SCRIPT);
    let mut sessions: Vec<Value> = fs::read(&script_path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default();
    sessions.truncate(consumed);
    sessions.push(json!({
        "target": target,
        "exchanges": exchanges,
    }));
    fs::write(
        &script_path,
        serde_json::to_vec(&sessions).expect("serialize mock HID sessions"),
    )
    .expect("write scoped-worker-fixture sessions.json");
}

fn mic_query_exchange(ticks: i8) -> Value {
    mock_query(vec![0x4b, 0x80, 0x10], vec![0x4b, 0x80, ticks as u8, 0])
}

fn custom_read_exchanges(mixed: bool, values: &HashMap<&'static str, CustomValue>) -> Vec<Value> {
    if !mixed {
        return vec![mock_query_64(vec![1, 0x01], vec![1, 0x01, 7])];
    }
    let standby = matches!(values.get("standby"), Some(CustomValue::Bool(true)));
    let mode_byte = match values.get("mode") {
        Some(CustomValue::Choice(id)) if id == "studio" => 1,
        Some(CustomValue::Choice(id)) if id == "night" => 2,
        _ => 0,
    };
    let offset = match values.get("offset") {
        Some(CustomValue::Integer(n)) => *n,
        _ => -2_147_483_645,
    };
    vec![
        mock_query_64(vec![1, 0x10], vec![1, 0x10, 42]),
        mock_query_64(vec![1, 0x11], vec![1, 0x11, u8::from(standby)]),
        mock_query_64(vec![1, 0x12], vec![1, 0x12, mode_byte]),
        mock_query_64(vec![1, 0x13], encode_i32_frame(0x13, offset)),
    ]
}

fn custom_setting_query(id: &str, value: &CustomValue) -> Value {
    match (id, value) {
        ("standby", CustomValue::Bool(flag)) => {
            mock_query_64(vec![1, 0x11], vec![1, 0x11, u8::from(*flag)])
        }
        ("mode", CustomValue::Choice(choice)) => {
            let byte = match choice.as_str() {
                "studio" => 1,
                "night" => 2,
                _ => 0,
            };
            mock_query_64(vec![1, 0x12], vec![1, 0x12, byte])
        }
        ("offset", CustomValue::Integer(number)) => {
            mock_query_64(vec![1, 0x13], encode_i32_frame(0x13, *number))
        }
        _ => unreachable!("unexpected custom smoke setting {id}"),
    }
}

fn custom_setting_send(id: &str, value: &CustomValue) -> Value {
    match (id, value) {
        ("standby", CustomValue::Bool(flag)) => mock_send(vec![1, 0x21, u8::from(*flag)]),
        ("mode", CustomValue::Choice(choice)) => {
            let byte = match choice.as_str() {
                "studio" => 1,
                "night" => 2,
                _ => 0,
            };
            mock_send(vec![1, 0x22, byte])
        }
        ("offset", CustomValue::Integer(number)) => mock_send(encode_i32_frame(0x23, *number)),
        _ => unreachable!("unexpected custom smoke setting {id}"),
    }
}

fn observe_fixture_write(
    ctx: &PlatformContext,
    row: &ModelRow,
    result: Result<ApplyResult, CapabilityError>,
) -> super::WriteReadback {
    let current = refresh_custom_model(ctx, &row.plugin_id).map(Box::new);
    let stale = match result {
        Ok(ApplyResult::Applied | ApplyResult::AlreadySet) => {
            super::readbacks::check_write_readback(row, current.as_deref().map_err(|&e| e)).err()
        }
        Ok(ApplyResult::Unconfirmed) | Err(_) => None,
    };
    super::WriteReadback {
        result,
        current: Some(current),
        stale,
    }
}

impl Fixture {
    fn new(direct_permissions: PluginPermissions) -> Self {
        let curve = default_curve();
        let values = vec![
            Setting::DeviceVolume(42),
            Setting::OutputGain(OutputGain::Low),
            Setting::AmplifierMode(AmplifierMode::ClassH),
            Setting::DigitalFilter(DigitalFilter::FastLl),
            Setting::MicGainHalfDb(0),
            Setting::ChannelBalance(0),
            Setting::Peq(curve.clone()),
        ];
        let presets = fixture_plugin_presets(&curve);
        Self(Arc::new(Mutex::new(State {
            amp: AmpState {
                direct_permissions,
                auth_epoch: 1,
                inspect_epoch: 1,
                read_epoch: 1,
                values,
                presets,
            },
            mock_custom: HashMap::from([
                ("preset_index", CustomValue::Integer(7)),
                ("standby", CustomValue::Bool(false)),
                ("offset", CustomValue::Integer(-2_147_483_645)),
                ("mode", CustomValue::Choice("normal".into())),
            ]),
            mock_peq: curve,
        })))
    }

    pub(super) fn execute(
        &self,
        command: Command,
        row: &ModelRow,
        ctx: Option<&PlatformContext>,
    ) -> Update {
        if is_disk_smoke_package(&row.plugin_id) {
            let ctx = ctx.expect("disk-backed smoke requires PlatformContext");
            return self.execute_via_worker_fixture(command, row, ctx);
        }
        let mut state = self.0.lock().unwrap();
        state.amp.execute(command, row)
    }

    fn execute_via_worker_fixture(
        &self,
        command: Command,
        row: &ModelRow,
        ctx: &PlatformContext,
    ) -> Update {
        // Real platform consent/storage commands never invoke HID.
        match &command {
            Command::PreviewDirect
            | Command::LoadPresets
            | Command::SavePreset { .. }
            | Command::DeletePreset { .. } => {
                return command.execute(Some(ctx), row);
            }
            Command::SetDirectPermission { preview, selected } => {
                let result = rigpanel_platform::plugin_management::set_direct_permissions_with(
                    ctx, preview, *selected,
                );
                return Update::DirectPermission {
                    result,
                    current: refresh_custom_model(ctx, &row.plugin_id).map(Box::new),
                };
            }
            _ => {}
        }

        let data = local_app_data();
        match row.plugin_id.as_str() {
            "smoke.microphone-gain" => self.execute_microphone_gain(command, row, ctx, &data),
            "smoke.webp" => self.execute_direct_peq(command, row, ctx, &data),
            "smoke.custom-read" | "smoke.custom-mixed" => {
                self.execute_custom(command, row, ctx, &data)
            }
            _ => unreachable!("unexpected disk smoke package {}", row.plugin_id),
        }
    }

    fn execute_microphone_gain(
        &self,
        command: Command,
        row: &ModelRow,
        ctx: &PlatformContext,
        data: &Path,
    ) -> Update {
        match command {
            Command::ReadForeground { .. } => {
                if !row.direct_permissions.settings.read {
                    return Update::read(Err(ReadFailure::dispatched(
                        CapabilityError::PermissionDenied,
                    )));
                }
                let _guard = self.0.lock().unwrap();
                let ticks = read_mic_ticks();
                queue_fixture_session(data, json!("Discover"), vec![mic_query_exchange(ticks)]);
                record_direct_operation("mic-read");
                let result =
                    rigpanel_platform::controls_for_settings_with(ctx, row).map_err(|error| {
                        ReadFailure {
                            dispatched: true,
                            error,
                        }
                    });
                Update::Read {
                    result: Box::new(result),
                    fresh: Some(refresh_custom_model(ctx, &row.plugin_id).map(Box::new)),
                }
            }
            Command::Apply {
                binding,
                expected,
                desired,
            } => {
                let Setting::MicGainHalfDb(ticks) = desired else {
                    return Update::Applied {
                        setting: desired,
                        write: super::WriteReadback::without_snapshot(Err(
                            CapabilityError::ConstraintViolation,
                        )),
                    };
                };
                let _guard = self.0.lock().unwrap();
                let before = read_mic_ticks();
                let send_byte = (i32::from(ticks)).rem_euclid(256) as u8;
                queue_fixture_session(
                    data,
                    json!({ "Expected": FIXTURE_BINDING }),
                    vec![
                        mic_query_exchange(before),
                        mock_send(vec![0x4b, 0x01, send_byte]),
                        mic_query_exchange(ticks),
                    ],
                );
                record_direct_operation(&format!("mic-apply:{ticks}"));
                let result =
                    rigpanel_platform::apply_setting_with(ctx, &binding, expected, desired.clone());
                if result == Ok(ApplyResult::Applied) {
                    fs::write(mic_state_path(), ticks.to_string())
                        .expect("update synthetic microphone state");
                }
                Update::Applied {
                    setting: desired,
                    write: observe_fixture_write(ctx, row, result),
                }
            }
            _ => unreachable!("the microphone fixture offers only standard microphone gain"),
        }
    }

    fn execute_custom(
        &self,
        command: Command,
        row: &ModelRow,
        ctx: &PlatformContext,
        data: &Path,
    ) -> Update {
        let mixed = row.plugin_id == "smoke.custom-mixed";
        match command {
            Command::ReadForeground { .. } => {
                if !row.direct_permissions.settings.read {
                    record_direct_operation("custom-unexpected-read");
                    return Update::read(Err(ReadFailure::dispatched(
                        CapabilityError::PermissionDenied,
                    )));
                }
                let _guard = self.0.lock().unwrap();
                queue_fixture_session(
                    data,
                    json!("Discover"),
                    custom_read_exchanges(mixed, &_guard.mock_custom),
                );
                record_direct_operation(if mixed {
                    "custom-mixed-read"
                } else {
                    "custom-read"
                });
                let result =
                    rigpanel_platform::controls_for_settings_with(ctx, row).map_err(|error| {
                        ReadFailure {
                            dispatched: true,
                            error,
                        }
                    });
                Update::Read {
                    result: Box::new(result),
                    fresh: Some(refresh_custom_model(ctx, &row.plugin_id).map(Box::new)),
                }
            }
            Command::ApplyCustom {
                binding,
                key,
                expected,
                desired,
            } => {
                let sent = match &desired {
                    CustomValue::Bool(value) => value.to_string(),
                    CustomValue::Integer(value) => value.to_string(),
                    CustomValue::Choice(id) => id.clone(),
                };
                let state = self.0.lock().unwrap();
                let before = state
                    .mock_custom
                    .get(key.id.as_str())
                    .cloned()
                    .unwrap_or_else(|| expected.clone());
                let mismatch = key.id == "mode" && sent == "night";
                let readback_value = if mismatch {
                    CustomValue::Choice("normal".into())
                } else {
                    desired.clone()
                };
                queue_fixture_session(
                    data,
                    json!({ "Expected": FIXTURE_BINDING }),
                    vec![
                        custom_setting_query(&key.id, &before),
                        custom_setting_send(&key.id, &desired),
                        custom_setting_query(&key.id, &readback_value),
                    ],
                );
                record_direct_operation(&format!("custom-apply:{}:{sent}", key.id));
                drop(state);
                // Deterministic observation window so UIA catches the busy state.
                std::thread::sleep(Duration::from_millis(850));
                let result = rigpanel_platform::apply_custom_setting_with(
                    ctx,
                    &binding,
                    &key,
                    &expected,
                    desired.clone(),
                );
                if result == Ok(ApplyResult::Applied) {
                    self.0
                        .lock()
                        .unwrap()
                        .mock_custom
                        .insert(leak_static_key(&key.id), desired.clone());
                }
                Update::CustomApplied {
                    write: observe_fixture_write(ctx, row, result),
                    key,
                    value: desired,
                }
            }
            _ => unreachable!("the custom fixtures offer settings only"),
        }
    }

    fn execute_direct_peq(
        &self,
        command: Command,
        row: &ModelRow,
        ctx: &PlatformContext,
        data: &Path,
    ) -> Update {
        match command {
            Command::ReadForeground { .. } => {
                if !row.direct_permissions.settings.read {
                    return Update::read(Err(ReadFailure::dispatched(
                        CapabilityError::PermissionDenied,
                    )));
                }
                let state = self.0.lock().unwrap();
                queue_fixture_session(
                    data,
                    json!("Discover"),
                    vec![mock_query_64(
                        vec![1, 0x30],
                        encode_peq_frame(1, 0x30, &state.mock_peq),
                    )],
                );
                record_direct_operation("read");
                drop(state);
                let result =
                    rigpanel_platform::controls_for_settings_with(ctx, row).map_err(|error| {
                        ReadFailure {
                            dispatched: true,
                            error,
                        }
                    });
                Update::Read {
                    result: Box::new(result),
                    fresh: Some(refresh_custom_model(ctx, &row.plugin_id).map(Box::new)),
                }
            }
            Command::Apply {
                binding,
                expected,
                desired,
            } => {
                let Setting::Peq(ref desired_curve) = desired else {
                    return Update::Applied {
                        setting: desired,
                        write: super::WriteReadback::without_snapshot(Err(
                            CapabilityError::ConstraintViolation,
                        )),
                    };
                };
                let state = self.0.lock().unwrap();
                queue_fixture_session(
                    data,
                    json!({ "Expected": FIXTURE_BINDING }),
                    vec![
                        mock_query_64(vec![1, 0x30], encode_peq_frame(1, 0x30, &state.mock_peq)),
                        mock_send(encode_peq_frame(1, 0x31, desired_curve)),
                        // Simulate a lost reply after output so the real worker returns Unconfirmed.
                        json!({ "clean_input_timeout": { "request": [1, 0x30] } }),
                    ],
                );
                record_direct_operation("apply");
                drop(state);
                let result =
                    rigpanel_platform::apply_setting_with(ctx, &binding, expected, desired.clone());
                if matches!(result, Ok(ApplyResult::Applied | ApplyResult::Unconfirmed))
                    || result == Err(CapabilityError::Unconfirmed)
                {
                    self.0.lock().unwrap().mock_peq = desired_curve.clone();
                }
                Update::Applied {
                    setting: desired,
                    write: observe_fixture_write(ctx, row, result),
                }
            }
            _ => unreachable!("direct package offers only its bundled EQ presets"),
        }
    }
}

fn leak_static_key(id: &str) -> &'static str {
    match id {
        "preset_index" => "preset_index",
        "standby" => "standby",
        "offset" => "offset",
        "mode" => "mode",
        other => panic!("unexpected smoke custom key: {other}"),
    }
}

impl AmpState {
    fn execute(&mut self, command: Command, row: &ModelRow) -> Update {
        let standard_caps = [
            CapabilityId::AudioDeviceVolume,
            CapabilityId::AudioOutputGain,
            CapabilityId::AudioAmplifierMode,
            CapabilityId::AudioDigitalFilter,
            CapabilityId::AudioMicGain,
            CapabilityId::AudioChannelBalance,
            CapabilityId::AudioPeq,
        ];
        match command {
            Command::ReadForeground { .. } => {
                Update::read(if self.direct_permissions.settings.read {
                    let perms = self.direct_permissions.settings;
                    let mut controls = Controls::fixture(self.values.clone(), None)
                        .with_fixture_direct(perms, &standard_caps);
                    controls.writable.retain(|id| {
                        if *id == CapabilityId::AudioPeq {
                            perms.onboard
                        } else {
                            perms.adjust
                        }
                    });
                    Ok(controls)
                } else {
                    Err(ReadFailure::dispatched(CapabilityError::PermissionDenied))
                })
            }
            Command::Apply {
                expected, desired, ..
            } => Update::Applied {
                write: super::WriteReadback::without_snapshot(self.apply(&expected, &desired)),
                setting: desired,
            },
            Command::LoadPresets => Update::Presets {
                changed: PresetChange::Load,
                result: Ok(LoadedPluginPresets {
                    presets: self.presets.clone(),
                    custom_error: None,
                }),
            },
            Command::SavePreset {
                replacing,
                name,
                description,
                curve,
            } => {
                let preset = EqPreset {
                    name: name.clone(),
                    description,
                    group: PresetGroup::Custom,
                    source: PresetSource::LocalCustom,
                    curve,
                };
                let result = self.save(replacing.as_deref(), preset);
                Update::Presets {
                    changed: PresetChange::Save(name),
                    result: result.map(|()| LoadedPluginPresets {
                        presets: self.presets.clone(),
                        custom_error: None,
                    }),
                }
            }
            Command::DeletePreset { name } => {
                self.presets
                    .retain(|p| p.group != PresetGroup::Custom || p.name != name);
                Update::Presets {
                    changed: PresetChange::Delete(name),
                    result: Ok(LoadedPluginPresets {
                        presets: self.presets.clone(),
                        custom_error: None,
                    }),
                }
            }
            Command::PreviewDirect => {
                Update::DirectPreview(Ok(Box::new(crate::panel::smoke::direct_preview(row))))
            }
            Command::SetDirectPermission {
                preview: _,
                selected,
            } => {
                let previous = self.direct_permissions;
                self.direct_permissions = selected;
                if selected != previous {
                    self.auth_epoch += 1;
                }
                if selected.inspect != previous.inspect {
                    self.inspect_epoch += 1;
                }
                if selected.settings.read != previous.settings.read {
                    self.read_epoch += 1;
                }
                let mut updated = row.clone();
                updated.direct_permissions = selected;
                updated.direct_authorization = (selected != PluginPermissions::default())
                    .then(|| DirectAuthorizationEpoch::fixture(self.auth_epoch));
                updated.direct_inspect_authorization = selected
                    .inspect
                    .then(|| DirectAuthorizationEpoch::fixture(self.inspect_epoch));
                updated.direct_read_authorization = selected
                    .settings
                    .read
                    .then(|| DirectAuthorizationEpoch::fixture(self.read_epoch));
                Update::DirectPermission {
                    result: Ok(()),
                    current: Ok(Box::new(updated)),
                }
            }
            Command::Inspect => {
                let result = crate::panel::readbacks::ReadEvidence::capture(
                    row,
                    crate::panel::readbacks::Scope::Inspect,
                )
                .ok_or(CapabilityError::PermissionDenied)
                .map(|proof| {
                    (
                        rigpanel_platform::FirmwareVersion::parse("0.5").unwrap(),
                        proof,
                    )
                });
                Update::Inspected {
                    result,
                    current: Ok(Box::new(row.clone())),
                }
            }
            Command::ApplyCustom { .. } => unreachable!("no custom setting on this fixture"),
        }
    }

    fn apply(
        &mut self,
        expected: &Setting,
        desired: &Setting,
    ) -> Result<ApplyResult, CapabilityError> {
        let permissions = self.direct_permissions.settings;
        let writable = if matches!(desired, Setting::Peq(_)) {
            permissions.onboard
        } else {
            permissions.adjust
        };
        if !permissions.read || !writable {
            return Err(CapabilityError::PermissionDenied);
        }
        let current = self
            .values
            .iter_mut()
            .find(|value| value.capability() == desired.capability())
            .ok_or(CapabilityError::UnsupportedCapability)?;
        if current == desired {
            return Ok(ApplyResult::AlreadySet);
        }
        if current != expected {
            return Err(CapabilityError::ExternalChange);
        }
        *current = desired.clone();
        if *desired == Setting::OutputGain(OutputGain::High) {
            // Simulate that the change reached the device but its reply was lost.
            return Ok(ApplyResult::Unconfirmed);
        }
        Ok(ApplyResult::Applied)
    }

    fn save(&mut self, replacing: Option<&str>, preset: EqPreset) -> Result<(), CapabilityError> {
        let index = replacing.and_then(|name| {
            self.presets
                .iter()
                .position(|p| p.group == PresetGroup::Custom && p.name == name)
        });
        if self
            .presets
            .iter()
            .enumerate()
            .any(|(i, p)| Some(i) != index && p.name == preset.name)
        {
            return Err(CapabilityError::DuplicatePreset);
        }
        if let Some(index) = index {
            self.presets[index] = preset;
        } else {
            self.presets.push(preset);
        }
        Ok(())
    }
}

pub(in crate::panel) fn record_direct_operation(operation: &str) {
    let path =
        std::env::var_os("RIGPANEL_SMOKE_DIRECT_IO_FILE").expect("isolated direct smoke log");
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .expect("open synthetic I/O log");
    writeln!(file, "{operation}").expect("record synthetic I/O");
}

#[test]
fn fixture_binding_does_not_name_a_real_device() {
    let values = vec![Setting::DeviceVolume(42)];
    let controls = Controls::fixture(values.clone(), None);
    assert_eq!(
        rigpanel_platform::apply_setting(
            &controls.binding,
            Setting::DeviceVolume(42),
            Setting::DeviceVolume(45),
        ),
        Err(CapabilityError::UnsupportedOperation)
    );
    let direct_controls = Controls::fixture(values, None).with_fixture_direct(
        ControlPermissions::default(),
        &[CapabilityId::AudioDeviceVolume],
    );
    assert_eq!(
        rigpanel_platform::apply_setting(
            &direct_controls.binding,
            Setting::DeviceVolume(42),
            Setting::DeviceVolume(45),
        ),
        Err(CapabilityError::PermissionDenied)
    );
}

#[test]
fn worker_fixture_session_encoding_matches_protocol_frames() {
    let curve = default_curve();
    let frame = encode_peq_frame(1, 0x30, &curve);
    assert_eq!(frame.len(), 63);
    assert_eq!(frame[0], 1);
    assert_eq!(frame[1], 0x30);
    assert_eq!(
        encode_i32_frame(0x13, -2_147_483_645),
        vec![1, 0x13, 3, 0, 0, 0x80]
    );

    let dir = tempfile::tempdir().unwrap();
    queue_fixture_session(dir.path(), json!("Discover"), vec![mic_query_exchange(-3)]);
    let raw: Vec<Value> =
        serde_json::from_slice(&fs::read(dir.path().join(FIXTURE_SCRIPT)).unwrap()).unwrap();
    assert_eq!(raw.len(), 1);
    assert_eq!(raw[0]["target"], json!("Discover"));
    queue_fixture_session(
        dir.path(),
        json!({ "Expected": FIXTURE_BINDING }),
        vec![mic_query_exchange(0)],
    );
    let raw: Vec<Value> =
        serde_json::from_slice(&fs::read(dir.path().join(FIXTURE_SCRIPT)).unwrap()).unwrap();
    assert_eq!(raw[0]["target"]["Expected"], json!(FIXTURE_BINDING));
}
