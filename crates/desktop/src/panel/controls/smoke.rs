//! Synthetic desktop exercise for the native smoke test; all operations stay in memory.

use std::sync::{Arc, Mutex};

use gpui_kit::{Context, Window};
use rigpanel_platform::{AmplifierMode, DigitalFilter, EqBand, OutputGain, PresetGroup};

use super::{
    ApplyResult, CapabilityError, Command, ControlPermissions, Controls, EqCurve, EqPreset,
    FirmwareVersion, GrantClass, ModelRow, PresetChange, Setting, SettingsPanel, Update,
};

#[derive(Clone)]
pub(super) struct Fixture(Arc<Mutex<State>>);

struct State {
    permissions: ControlPermissions,
    values: Vec<Setting>,
    presets: Vec<EqPreset>,
}

impl SettingsPanel {
    pub(in crate::panel) fn smoke_permissions(&self) -> ControlPermissions {
        self.permissions
    }

    pub(in crate::panel) fn smoke(
        device: &ModelRow,
        firmware: Option<FirmwareVersion>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view = Self::initial_view(device, firmware, cx);
        view.fixture = Some(Fixture::new(view.permissions));
        view.activate(window, cx);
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
            Setting::MicGain(0),
            Setting::ChannelBalance(0),
            Setting::Peq(curve.clone()),
        ];
        let presets = vec![EqPreset {
            name: "烟测曲线".into(),
            description: "此曲线来自合成测试。".into(),
            group: PresetGroup::Music,
            curve,
            source_index: None,
        }];
        Self(Arc::new(Mutex::new(State {
            permissions,
            values,
            presets,
        })))
    }

    pub(super) fn execute(&self, command: Command) -> Update {
        let mut state = self.0.lock().unwrap();
        match command {
            Command::Read => Update::Read(if state.permissions.read {
                Ok(Controls::fixture(
                    state.permissions,
                    state.values.clone(),
                    Some(FirmwareVersion::parse("0.5").unwrap()),
                ))
            } else {
                Err(CapabilityError::PermissionDenied)
            }),
            Command::SetPermission { class, allow } => {
                let result = match class {
                    GrantClass::Inspect => Ok(&mut state.permissions.read),
                    GrantClass::Adjust => Ok(&mut state.permissions.adjust),
                    GrantClass::Onboard => Ok(&mut state.permissions.onboard),
                    GrantClass::SampleMic => Err(CapabilityError::UnsupportedOperation),
                }
                .map(|permission| *permission = allow);
                Update::Permission {
                    class,
                    allow,
                    result,
                }
            }
            Command::Apply {
                expected, desired, ..
            } => Update::Applied {
                result: state.apply(&expected, &desired),
                setting: desired,
            },
            Command::LoadPresets => Update::Presets {
                changed: PresetChange::Load,
                result: Ok(state.presets.clone()),
            },
            Command::RefreshPresets => Update::Presets {
                changed: PresetChange::Refresh,
                result: Ok(state.presets.clone()),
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
        }
    }
}

impl State {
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
