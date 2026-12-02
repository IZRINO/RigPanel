//! Synthetic desktop exercise for the native smoke test; all operations stay in memory.

use std::{
    fs::OpenOptions,
    io::Write,
    sync::{Arc, Mutex},
};

use gpui_kit::{Context, Window};
use rigpanel_platform::{
    AmplifierMode, CapabilityId, DigitalFilter, EqBand, OutputGain, PresetGroup, TrustPath,
};

use super::{
    ApplyResult, CapabilityError, Command, ControlPermissions, Controls, DebugOutput, EqCurve,
    EqPreset, FirmwareVersion, ModelRow, PresetChange, ReadFailure, ReadRecovery, Setting,
    SettingsPanel, Update,
};

#[derive(Clone)]
pub(super) struct Fixture(Arc<Mutex<State>>);

struct State {
    permissions: ControlPermissions,
    values: Vec<Setting>,
    presets: Vec<EqPreset>,
    official: Vec<EqPreset>,
}

impl SettingsPanel {
    pub(in crate::panel) fn smoke_permissions(&self) -> ControlPermissions {
        self.row.control_permissions
    }

    pub(in crate::panel) fn smoke(
        device: &ModelRow,
        firmware: Option<FirmwareVersion>,
        prompt_on_entry: bool,
        debug_output: gpui_kit::Entity<DebugOutput>,
        recovery: ReadRecovery,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self::initial_view(device, firmware, debug_output, recovery, cx);
        view.fixture = Some(Fixture::new(view.row.control_permissions));
        view.activate(prompt_on_entry, window, cx);
        view
    }
}

impl Fixture {
    fn new(permissions: ControlPermissions) -> Self {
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
        let official = [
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
            let mut curve = curve.clone();
            curve.bands[0].gain_cdb = index as i16 * 100;
            EqPreset {
                name: name.into(),
                description: "此曲线来自合成测试。".into(),
                group,
                curve,
                source_index: Some(index as u8),
            }
        })
        .collect();
        Self(Arc::new(Mutex::new(State {
            permissions,
            values,
            presets: Vec::new(),
            official,
        })))
    }

    pub(super) fn execute(&self, command: Command, row: &ModelRow) -> Update {
        let mut state = self.0.lock().unwrap();
        if row.plugin_id == "smoke.webp" {
            return state.execute_direct(command, row);
        }
        match command {
            Command::Read | Command::ReadForeground { .. } => {
                Update::Read(Box::new(if state.permissions.read {
                    Ok(Controls::fixture(
                        state.permissions,
                        state.values.clone(),
                        Some(FirmwareVersion::parse("0.5").unwrap()),
                    ))
                } else {
                    Err(ReadFailure {
                        path: Some(TrustPath::Verified),
                        error: CapabilityError::PermissionDenied,
                    })
                }))
            }
            Command::SetControlPermission { allow } => {
                state.permissions = ControlPermissions {
                    read: allow,
                    adjust: allow,
                    onboard: allow,
                };
                Update::Permission {
                    allow,
                    result: Ok(()),
                }
            }
            Command::Apply {
                expected, desired, ..
            } => Update::Applied {
                path: TrustPath::Verified,
                result: state.apply(&expected, &desired),
                setting: desired,
            },
            Command::LoadPresets => Update::Presets {
                changed: PresetChange::Load,
                result: Ok(state.presets.clone()),
            },
            Command::RefreshPresets => {
                state.presets.retain(|p| p.group == PresetGroup::Custom);
                let official = state.official.clone();
                state.presets.extend(official);
                Update::Presets {
                    changed: PresetChange::Refresh,
                    result: Ok(state.presets.clone()),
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
                    curve,
                    source_index: None,
                };
                let result = state.save(replacing.as_deref(), preset);
                Update::Presets {
                    changed: PresetChange::Save(name),
                    result: result.map(|()| state.presets.clone()),
                }
            }
            Command::DeletePreset { name } => {
                state
                    .presets
                    .retain(|p| p.group != PresetGroup::Custom || p.name != name);
                Update::Presets {
                    changed: PresetChange::Delete(name),
                    result: Ok(state.presets.clone()),
                }
            }
            Command::PreviewDirect | Command::SetDirectPermission { .. } => Update::DirectPreview(
                Err(rigpanel_platform::plugin_management::ManagementError::PluginUnavailable),
            ),
        }
    }
}

impl State {
    fn execute_direct(&mut self, command: Command, row: &ModelRow) -> Update {
        match command {
            Command::ReadForeground { .. } => {
                let permissions = row.direct_permissions.settings;
                if !permissions.read {
                    return Update::Read(Box::new(Err(ReadFailure {
                        path: Some(TrustPath::DirectHid),
                        error: CapabilityError::PermissionDenied,
                    })));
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
                Update::Read(Box::new(Ok(controls)))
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
                    result,
                }
            }
            // Consent and package preview use the production functions against
            // the isolated LOCALAPPDATA. These command variants do not run HID.
            Command::PreviewDirect | Command::SetDirectPermission { .. } | Command::LoadPresets => {
                command.execute(row)
            }
            Command::Read => Update::Read(Box::new(Err(ReadFailure {
                path: Some(TrustPath::Verified),
                error: CapabilityError::PermissionDenied,
            }))),
            Command::SetControlPermission { allow } => Update::Permission {
                allow,
                result: Err(CapabilityError::PermissionDenied),
            },
            _ => unreachable!("direct package offers only its bundled EQ presets"),
        }
    }

    fn apply(
        &mut self,
        expected: &Setting,
        desired: &Setting,
    ) -> Result<ApplyResult, CapabilityError> {
        let writable = if matches!(desired, Setting::Peq(_)) {
            self.permissions.onboard
        } else {
            self.permissions.adjust
        };
        if !self.permissions.read || !writable {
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

fn record_direct_operation(operation: &str) {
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
    let controls = Controls::fixture(ControlPermissions::default(), values, None);
    assert_eq!(
        rigpanel_platform::apply_setting(
            &controls.binding,
            Setting::DeviceVolume(42),
            Setting::DeviceVolume(45),
        ),
        Err(CapabilityError::UnsupportedCapability)
    );
}
