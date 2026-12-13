//! Synthetic desktop exercise for the native smoke test; all operations stay in memory.

use std::{
    collections::HashMap,
    fs::{self, OpenOptions},
    io::Write,
    path::PathBuf,
    sync::{Arc, Mutex},
    time::Duration,
};

use gpui_kit::{Context, Window};
use rigpanel_platform::{
    AmplifierMode, CapabilityId, DigitalFilter, DirectAuthorizationEpoch, EqBand, EqPreset,
    GrantClass, OutputGain, PresetGroup, PresetSource, TrustPath,
    plugin_management::PluginPermissions,
};

use super::{
    ApplyResult, CapabilityError, Command, ControlPermissions, Controls, CustomSettingKey,
    CustomValue, DebugOutput, EqCurve, LoadedPluginPresets, ModelRow, PresetChange, ReadFailure,
    ReadRecovery, Setting, SettingsPanel, Update,
};

pub(super) fn refresh_custom_model(id: &str) -> Result<ModelRow, CapabilityError> {
    let mut row = rigpanel_platform::offline_fixture_dashboard()
        .map_err(|_| CapabilityError::EnumerationFailed)?
        .devices
        .into_iter()
        .find(|row| row.plugin_id == id)
        .ok_or(CapabilityError::TargetInvalid)?;
    super::super::smoke::mark_external_connected(&mut row);
    Ok(row)
}

#[derive(Clone)]
pub(super) struct Fixture(Arc<Mutex<State>>);

struct State {
    direct_permissions: PluginPermissions,
    auth_epoch: u64,
    inspect_epoch: u64,
    read_epoch: u64,
    values: Vec<Setting>,
    custom_values: HashMap<&'static str, CustomValue>,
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
            self.row.direct_permissions,
            self.row.direct_authorization,
            self.row.direct_inspect_authorization,
            self.row.direct_read_authorization,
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
        let mut view = Self::initial_view(device, firmware, debug_output, recovery, cx);
        view.fixture = Some(Fixture::new(view.row.direct_permissions));
        view.activate(prompt_on_entry, window, cx);
        view
    }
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

impl Fixture {
    fn new(direct_permissions: PluginPermissions) -> Self {
        let mut curve = EqCurve {
            bands: [32, 63, 125, 250, 500, 1_000, 2_000, 4_000, 8_000, 16_000].map(
                |frequency_hz| EqBand {
                    frequency_hz,
                    gain_cdb: 0,
                    q_centi: 100,
                },
            ),
            preamp_db: 0,
        };
        curve.bands[1].gain_cdb = 320;
        curve.bands[4].gain_cdb = -160;
        curve.bands[6].gain_cdb = 235;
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
            direct_permissions,
            auth_epoch: 1,
            inspect_epoch: 1,
            read_epoch: 1,
            values,
            custom_values: HashMap::from([
                ("preset_index", CustomValue::Integer(7)),
                ("standby", CustomValue::Bool(false)),
                ("offset", CustomValue::Integer(-2_147_483_645)),
                ("mode", CustomValue::Choice("normal".into())),
            ]),
            presets,
        })))
    }

    pub(super) fn execute(&self, command: Command, row: &ModelRow) -> Update {
        if row.plugin_id == "smoke.microphone-gain" {
            return execute_microphone_gain(command, row);
        }
        let mut state = self.0.lock().unwrap();
        if row.plugin_id == "smoke.webp" {
            return state.execute_direct(command, row);
        }
        if matches!(
            row.plugin_id.as_str(),
            "smoke.custom-read" | "smoke.custom-mixed"
        ) {
            return state.execute_custom(command, row);
        }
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
                Update::read(if state.direct_permissions.settings.read {
                    let perms = state.direct_permissions.settings;
                    let mut controls =
                        Controls::fixture(Default::default(), state.values.clone(), None)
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
                    Err(ReadFailure {
                        path: Some(TrustPath::DirectHid),
                        error: CapabilityError::PermissionDenied,
                    })
                })
            }
            Command::Apply {
                expected, desired, ..
            } => Update::Applied {
                path: TrustPath::DirectHid,
                write: super::WriteReadback::without_snapshot(state.apply(&expected, &desired)),
                setting: desired,
            },
            Command::LoadPresets => Update::Presets {
                changed: PresetChange::Load,
                result: Ok(LoadedPluginPresets {
                    presets: state.presets.clone(),
                    custom_error: None,
                }),
            },
            Command::RefreshPresets => {
                state.presets.retain(|p| p.group == PresetGroup::Custom);
                let plugin_presets = match state.values.iter().find_map(|v| match v {
                    Setting::Peq(curve) => Some(curve),
                    _ => None,
                }) {
                    Some(curve) => fixture_plugin_presets(curve),
                    None => Vec::new(),
                };
                state.presets.extend(plugin_presets);
                Update::Presets {
                    changed: PresetChange::Refresh,
                    result: Ok(LoadedPluginPresets {
                        presets: state.presets.clone(),
                        custom_error: None,
                    }),
                }
            }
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
                let result = state.save(replacing.as_deref(), preset);
                Update::Presets {
                    changed: PresetChange::Save(name),
                    result: result.map(|()| LoadedPluginPresets {
                        presets: state.presets.clone(),
                        custom_error: None,
                    }),
                }
            }
            Command::DeletePreset { name } => {
                state
                    .presets
                    .retain(|p| p.group != PresetGroup::Custom || p.name != name);
                Update::Presets {
                    changed: PresetChange::Delete(name),
                    result: Ok(LoadedPluginPresets {
                        presets: state.presets.clone(),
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
                let previous = state.direct_permissions;
                state.direct_permissions = selected;
                if selected != previous {
                    state.auth_epoch += 1;
                }
                if selected.inspect != previous.inspect {
                    state.inspect_epoch += 1;
                }
                if selected.settings.read != previous.settings.read {
                    state.read_epoch += 1;
                }
                let mut updated = row.clone();
                updated.direct_permissions = selected;
                updated.direct_authorization = (selected != PluginPermissions::default())
                    .then(|| DirectAuthorizationEpoch::fixture(state.auth_epoch));
                updated.direct_inspect_authorization = selected
                    .inspect
                    .then(|| DirectAuthorizationEpoch::fixture(state.inspect_epoch));
                updated.direct_read_authorization = selected
                    .settings
                    .read
                    .then(|| DirectAuthorizationEpoch::fixture(state.read_epoch));
                Update::DirectPermission {
                    result: Ok(()),
                    current: Ok(Box::new(updated)),
                }
            }
            Command::Inspect => {
                let result = crate::panel::readbacks::ReadEvidence::capture(
                    row,
                    crate::panel::readbacks::Scope::Inspect(TrustPath::DirectHid),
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
}

fn execute_microphone_gain(command: Command, row: &ModelRow) -> Update {
    let path = PathBuf::from(
        std::env::var_os("RIGPANEL_SMOKE_DIRECT_IO_FILE").expect("isolated direct smoke log"),
    )
    .with_file_name("microphone-gain-ticks.txt");
    let id = CapabilityId::AudioMicGain;
    let permissions = row.direct_permissions.settings;
    let current = || {
        Setting::MicGainHalfDb(
            fs::read_to_string(&path)
                .expect("read synthetic microphone state")
                .parse()
                .expect("synthetic microphone gain in integer ticks"),
        )
    };
    let fixture = |value: Setting| {
        let mut controls = Controls::fixture(Default::default(), vec![value.clone()], None)
            .with_fixture_direct(permissions, &[id]);
        if !permissions.adjust
            || controls.descriptors[0]
                .value
                .validate(&value.to_value())
                .is_err()
        {
            controls.writable.clear();
        }
        controls
    };
    match command {
        Command::ReadForeground { .. } if permissions.read => {
            record_direct_operation("mic-read");
            Update::read(Ok(fixture(current())))
        }
        Command::ReadForeground { .. } => Update::read(Err(ReadFailure {
            path: Some(TrustPath::DirectHid),
            error: CapabilityError::PermissionDenied,
        })),
        Command::Apply {
            expected, desired, ..
        } => {
            let result = (|| {
                let Setting::MicGainHalfDb(ticks) = desired else {
                    return Err(CapabilityError::ConstraintViolation);
                };
                record_direct_operation(&format!("mic-apply:{ticks}"));
                if !permissions.read || !permissions.adjust {
                    return Err(CapabilityError::PermissionDenied);
                }
                let before = current();
                if before != expected {
                    return Err(CapabilityError::ExternalChange);
                }
                let controls = fixture(before);
                if !controls.writable.contains(&id) {
                    return Err(CapabilityError::UnsafeWrite);
                }
                controls.descriptors[0]
                    .value
                    .validate(&desired.to_value())?;
                fs::write(&path, ticks.to_string()).expect("write synthetic microphone state");
                if current() == desired {
                    Ok(ApplyResult::Applied)
                } else {
                    Err(CapabilityError::ReadbackMismatch)
                }
            })();
            Update::Applied {
                setting: desired,
                path: TrustPath::DirectHid,
                write: super::WriteReadback::without_snapshot(result),
            }
        }
        Command::PreviewDirect => command.execute(row),
        Command::SetDirectPermission { preview, selected } => set_direct(row, &preview, selected),
        _ => unreachable!("the microphone fixture offers only standard microphone gain"),
    }
}

impl State {
    fn execute_custom(&mut self, command: Command, row: &ModelRow) -> Update {
        let permissions = row.direct_permissions.settings;
        let mixed = row.plugin_id == "smoke.custom-mixed";
        let allow_write = |class| match class {
            Some(GrantClass::Adjust) => permissions.adjust,
            Some(GrantClass::Onboard) => permissions.onboard,
            _ => false,
        };
        match command {
            Command::ReadForeground { .. } if permissions.read => {
                record_direct_operation(if mixed {
                    "custom-mixed-read"
                } else {
                    "custom-read"
                });
                let standard_ids = mixed.then_some(CapabilityId::AudioDeviceVolume);
                let standard_values = mixed.then_some(Setting::DeviceVolume(42));
                let mut controls = Controls::fixture(
                    Default::default(),
                    standard_values.into_iter().collect(),
                    None,
                )
                .with_fixture_direct(permissions, standard_ids.as_slice());
                controls.writable.clear();
                controls.custom_descriptors.clone_from(&row.custom_settings);
                for descriptor in &row.custom_settings {
                    let key = CustomSettingKey {
                        plugin_id: row.plugin_id.clone(),
                        id: descriptor.id.clone(),
                    };
                    let current = self
                        .custom_values
                        .get(descriptor.id.as_str())
                        .cloned()
                        .ok_or(CapabilityError::InvalidResponse);
                    if current.is_ok() && allow_write(descriptor.write_grant()) {
                        controls.custom_writable.push(key.clone());
                    }
                    controls.custom_readings.push((key, current));
                }
                Update::read(Ok(controls))
            }
            Command::ApplyCustom {
                key,
                expected,
                desired,
                ..
            } => {
                let result = (|| {
                    let descriptor = row
                        .custom_settings
                        .iter()
                        .find(|setting| setting.id == key.id && row.plugin_id == key.plugin_id)
                        .ok_or(CapabilityError::UnsupportedCapability)?;
                    if !permissions.read || !allow_write(descriptor.write_grant()) {
                        return Err(CapabilityError::PermissionDenied);
                    }
                    descriptor.validate_value(&desired)?;
                    let current = self
                        .custom_values
                        .get_mut(key.id.as_str())
                        .ok_or(CapabilityError::InvalidResponse)?;
                    if *current == desired {
                        return Ok(ApplyResult::AlreadySet);
                    }
                    if *current != expected {
                        return Err(CapabilityError::ExternalChange);
                    }
                    let sent = match &desired {
                        CustomValue::Bool(value) => value.to_string(),
                        CustomValue::Integer(value) => value.to_string(),
                        CustomValue::Choice(id) => id.clone(),
                    };
                    record_direct_operation(&format!("custom-apply:{}:{sent}", key.id));
                    // Give UI Automation a deterministic observation window for busy state.
                    std::thread::sleep(Duration::from_millis(850));
                    if key.id == "mode" && sent == "night" {
                        return Err(CapabilityError::ReadbackMismatch);
                    }
                    *current = desired.clone();
                    Ok(ApplyResult::Applied)
                })();
                Update::CustomApplied {
                    write: super::WriteReadback::without_snapshot(result),
                    key,
                    value: desired,
                }
            }
            Command::PreviewDirect => command.execute(row),
            Command::SetDirectPermission { preview, selected } => {
                set_direct(row, &preview, selected)
            }
            Command::ReadForeground { .. } => {
                record_direct_operation("custom-unexpected-read");
                Update::read(Err(ReadFailure {
                    path: Some(TrustPath::DirectHid),
                    error: CapabilityError::PermissionDenied,
                }))
            }
            _ => unreachable!("the custom fixtures offer settings only"),
        }
    }

    fn execute_direct(&mut self, command: Command, row: &ModelRow) -> Update {
        match command {
            Command::ReadForeground { .. } => {
                let permissions = row.direct_permissions.settings;
                if !permissions.read {
                    return Update::read(Err(ReadFailure {
                        path: Some(TrustPath::DirectHid),
                        error: CapabilityError::PermissionDenied,
                    }));
                }
                record_direct_operation("read");
                let readings = self
                    .values
                    .iter()
                    .filter(|setting| setting.capability() == CapabilityId::AudioPeq)
                    .cloned()
                    .collect();
                let mut controls = Controls::fixture(Default::default(), readings, None)
                    .with_fixture_direct(permissions, &[CapabilityId::AudioPeq]);
                if !permissions.onboard {
                    controls.writable.clear();
                }
                Update::read(Ok(controls))
            }
            Command::Apply { desired, .. } => {
                let permissions = row.direct_permissions;
                let result = if permissions.settings.read && permissions.settings.onboard {
                    record_direct_operation("apply");
                    if let Some(value) = self
                        .values
                        .iter_mut()
                        .find(|setting| setting.capability() == CapabilityId::AudioPeq)
                    {
                        *value = desired.clone();
                    }
                    Ok(ApplyResult::Unconfirmed)
                } else {
                    Err(CapabilityError::PermissionDenied)
                };
                Update::Applied {
                    setting: desired,
                    path: TrustPath::DirectHid,
                    write: super::WriteReadback::without_snapshot(result),
                }
            }
            // Consent and package/local presets use the production functions against
            // the isolated LOCALAPPDATA. These command variants do not run HID.
            Command::PreviewDirect
            | Command::LoadPresets
            | Command::SavePreset { .. }
            | Command::DeletePreset { .. } => command.execute(row),
            Command::SetDirectPermission { preview, selected } => {
                set_direct(row, &preview, selected)
            }
            _ => unreachable!("direct package offers only its bundled EQ presets"),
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

fn set_direct(
    row: &ModelRow,
    preview: &super::DirectGrantPreview,
    selected: super::PluginPermissions,
) -> Update {
    Update::DirectPermission {
        result: rigpanel_platform::plugin_management::set_direct_permissions(preview, selected),
        current: refresh_custom_model(&row.plugin_id).map(Box::new),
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
    let controls = Controls::fixture(ControlPermissions::default(), values.clone(), None);
    assert_eq!(
        rigpanel_platform::apply_setting(
            &controls.binding,
            Setting::DeviceVolume(42),
            Setting::DeviceVolume(45),
        ),
        Err(CapabilityError::UnsupportedOperation)
    );
    let direct_controls = Controls::fixture(ControlPermissions::default(), values, None)
        .with_fixture_direct(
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
