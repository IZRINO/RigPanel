//! Schema-driven modular peripheral workbench state machine and domain views.
//!
//! All state modules (`surface`, `mouse`, `keyboard`, and this root module) are
//! pure Rust with zero GPUI dependencies so they are directly unit-testable.

use std::collections::{BTreeSet, HashMap};

use rigpanel_platform::{
    CapabilityError, CapabilityId, Controls, InputSurfaceSpec, ModelRow, OnboardMacroSpec,
    PatchSelector, SessionBinding, Setting,
};

pub(super) mod keyboard;
mod keyboard_view;
pub(super) mod mouse;
mod mouse_view;
mod overview;
pub(super) mod surface;
mod view;

pub(super) use keyboard::KeyboardState;
pub(super) use mouse::MouseState;
pub(super) use surface::SurfaceState;

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub(in crate::panel::controls) enum WorkbenchDomain {
    Overview,
    Audio,
    Mouse,
    Keyboard,
    Lighting,
    Power,
    Macro,
    Custom,
}

impl WorkbenchDomain {
    pub(in crate::panel::controls) const fn id(self) -> &'static str {
        match self {
            Self::Overview => "wb-tab-overview",
            Self::Audio => "wb-tab-audio",
            Self::Mouse => "wb-tab-mouse",
            Self::Keyboard => "wb-tab-keyboard",
            Self::Lighting => "wb-tab-lighting",
            Self::Power => "wb-tab-power",
            Self::Macro => "wb-tab-macro",
            Self::Custom => "wb-tab-custom",
        }
    }

    pub(in crate::panel::controls) const fn label(self) -> &'static str {
        match self {
            Self::Overview => "概览",
            Self::Audio => "音频与均衡器",
            Self::Mouse => "鼠标性能",
            Self::Keyboard => "磁轴按键",
            Self::Lighting => "灯光",
            Self::Power => "电源与配置",
            Self::Macro => "板载宏",
            Self::Custom => "专属设置",
        }
    }
}

pub(in crate::panel::controls) const fn domain_for_capability(
    id: CapabilityId,
) -> Option<WorkbenchDomain> {
    use CapabilityId::*;
    match id {
        AudioDeviceVolume | AudioDeviceMute | AudioOutputGain | AudioAmplifierMode
        | AudioDigitalFilter | AudioMicGain | AudioChannelBalance | AudioPeq => {
            Some(WorkbenchDomain::Audio)
        }
        MouseDpiStage | MouseDpiActive | MousePollingRate | MouseLod | MouseDebounce
        | MouseRemap | MouseMotionSync | MouseAngleSnap | MouseRippleControl | MouseSensorAngle
        | MouseSensorMode | MouseBhopDelay => Some(WorkbenchDomain::Mouse),
        KeyboardActuation | KeyboardRapidTrigger | KeyboardDeadZone | KeyboardSocd
        | KeyboardPollingRate | KeyboardRemap => Some(WorkbenchDomain::Keyboard),
        LightingEffect => Some(WorkbenchDomain::Lighting),
        PowerSleepTimeout | DeviceActiveProfile => Some(WorkbenchDomain::Power),
        MacroOnboard => Some(WorkbenchDomain::Macro),
        AudioEndpointInventory
        | DeviceFirmwareVersion
        | PowerBattery
        | AudioOutputVolume
        | AudioMicTest => None,
    }
}

/// Returns `true` when the device should render the schema-driven modular
/// peripheral workbench rather than the legacy PureAural `常规设置 / 均衡器` layout.
/// Audio-only PureAural packages stay strictly on the legacy layout for zero regression.
pub(in crate::panel::controls) fn is_workbench_device(
    row: &ModelRow,
    controls: Option<&Controls>,
    surface: Option<&InputSurfaceSpec>,
) -> bool {
    if surface.is_some() {
        return true;
    }
    row.declared_capabilities
        .iter()
        .copied()
        .any(CapabilityId::is_v4_only)
        || controls.is_some_and(|c| c.descriptors.iter().any(|desc| desc.id.is_v4_only()))
}

/// Dynamically assemble visible workbench domain tabs strictly from declared
/// capabilities, custom settings, loaded `[input_surface]`, and `[onboard_macro]`.
pub(in crate::panel::controls) fn assemble_domains(
    row: &ModelRow,
    controls: Option<&Controls>,
    surface: Option<&InputSurfaceSpec>,
    onboard_macro: Option<&OnboardMacroSpec>,
) -> Vec<WorkbenchDomain> {
    let mut present = BTreeSet::new();
    for &cap in &row.declared_capabilities {
        if let Some(domain) = domain_for_capability(cap) {
            present.insert(domain as u8);
        }
    }
    if let Some(controls) = controls {
        for desc in &controls.descriptors {
            if let Some(domain) = domain_for_capability(desc.id) {
                present.insert(domain as u8);
            }
        }
    }
    let has_audio =
        present.contains(&(WorkbenchDomain::Audio as u8)) || row.package_presets_declared;
    let has_mouse = present.contains(&(WorkbenchDomain::Mouse as u8));
    let has_keyboard = present.contains(&(WorkbenchDomain::Keyboard as u8));
    let has_lighting = present.contains(&(WorkbenchDomain::Lighting as u8));
    let has_power = present.contains(&(WorkbenchDomain::Power as u8));
    let has_macro = present.contains(&(WorkbenchDomain::Macro as u8)) && onboard_macro.is_some();
    let has_custom = !row.custom_settings.is_empty()
        || controls.is_some_and(|c| !c.custom_descriptors.is_empty());

    let mut domains = Vec::with_capacity(8);
    if surface.is_some() || has_mouse || has_keyboard || has_lighting || has_power || has_macro {
        domains.push(WorkbenchDomain::Overview);
    }
    if has_audio {
        domains.push(WorkbenchDomain::Audio);
    }
    if has_mouse {
        domains.push(WorkbenchDomain::Mouse);
    }
    if has_keyboard {
        domains.push(WorkbenchDomain::Keyboard);
    }
    if has_lighting {
        domains.push(WorkbenchDomain::Lighting);
    }
    if has_power {
        domains.push(WorkbenchDomain::Power);
    }
    if has_macro {
        domains.push(WorkbenchDomain::Macro);
    }
    if has_custom {
        domains.push(WorkbenchDomain::Custom);
    }
    domains
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::panel::controls) struct SelectorApplyStatus {
    pub(in crate::panel::controls) capability: CapabilityId,
    pub(in crate::panel::controls) selector: PatchSelector,
    pub(in crate::panel::controls) ok: bool,
    pub(in crate::panel::controls) message: String,
}

#[derive(Default)]
pub(in crate::panel::controls) struct WorkbenchState {
    pub(in crate::panel::controls) active_domain: Option<WorkbenchDomain>,
    pub(in crate::panel::controls) domains: Vec<WorkbenchDomain>,
    pub(in crate::panel::controls) surface: SurfaceState,
    pub(in crate::panel::controls) onboard_macro: Option<OnboardMacroSpec>,
    pub(in crate::panel::controls) mouse: MouseState,
    pub(in crate::panel::controls) keyboard: KeyboardState,
    pub(in crate::panel::controls) indexed_readings:
        HashMap<(CapabilityId, PatchSelector), Result<Setting, CapabilityError>>,
    pub(in crate::panel::controls) indexed_writable: BTreeSet<(CapabilityId, PatchSelector)>,
    pub(in crate::panel::controls) indexed_bindings:
        HashMap<(CapabilityId, PatchSelector), SessionBinding>,
    pub(in crate::panel::controls) selector_status: Option<SelectorApplyStatus>,
    pub(in crate::panel::controls) fallback_to_line_art: bool,
}

impl WorkbenchState {
    pub(in crate::panel::controls) fn refresh_domains(
        &mut self,
        row: &ModelRow,
        controls: Option<&Controls>,
    ) {
        self.domains = assemble_domains(
            row,
            controls,
            self.surface.spec(),
            self.onboard_macro.as_ref(),
        );
        if self
            .active_domain
            .is_none_or(|active| !self.domains.contains(&active))
        {
            self.active_domain = self.domains.first().copied();
        }
    }

    pub(in crate::panel::controls) fn set_input_surface(
        &mut self,
        surface: Option<InputSurfaceSpec>,
        onboard_macro: Option<OnboardMacroSpec>,
        row: &ModelRow,
        controls: Option<&Controls>,
    ) {
        self.surface.set_spec(surface);
        self.onboard_macro = onboard_macro;
        self.refresh_domains(row, controls);
        self.sync_domain_drafts(controls);
    }

    pub(in crate::panel::controls) fn set_domain(&mut self, domain: WorkbenchDomain) -> bool {
        if !self.domains.contains(&domain) {
            return false;
        }
        self.active_domain = Some(domain);
        true
    }

    pub(in crate::panel::controls) fn ingest_controls(
        &mut self,
        row: &ModelRow,
        controls: &Controls,
    ) {
        for (cap, selector, reading) in &controls.indexed_readings {
            let key = (*cap, selector.clone());
            self.indexed_readings.insert(key.clone(), reading.clone());
            self.indexed_bindings.insert(key, controls.binding.clone());
        }
        for (cap, selector) in &controls.indexed_writable {
            self.indexed_writable.insert((*cap, selector.clone()));
        }
        self.refresh_domains(row, Some(controls));
        self.sync_domain_drafts(Some(controls));
    }

    pub(in crate::panel::controls) fn clear_readings(&mut self) {
        self.indexed_readings.clear();
        self.indexed_writable.clear();
        self.indexed_bindings.clear();
        self.selector_status = None;
        for stage in &mut self.mouse.stages {
            stage.writable = false;
            stage.confirmed = None;
            stage.error = None;
        }
        for remap in &mut self.mouse.remaps {
            remap.writable = false;
            remap.confirmed = None;
            remap.error = None;
        }
        for slot in &mut self.mouse.macro_slots {
            slot.writable = false;
            slot.confirmed = None;
            slot.error = None;
        }
        self.keyboard.actuation_confirmed = None;
        self.keyboard.dead_zone_confirmed = None;
        for rt in &mut self.keyboard.rapid_triggers {
            rt.writable = false;
            rt.confirmed = None;
            rt.error = None;
        }
        for remap in &mut self.keyboard.remaps {
            remap.writable = false;
            remap.confirmed = None;
            remap.error = None;
        }
    }

    pub(in crate::panel::controls) fn sync_domain_drafts(&mut self, controls: Option<&Controls>) {
        let surface = self.surface.spec();
        self.mouse.sync_from_controls(
            controls,
            surface,
            self.onboard_macro.as_ref(),
            &self.indexed_readings,
            &self.indexed_writable,
        );
        self.keyboard.sync_from_controls(
            controls,
            surface,
            &self.indexed_readings,
            &self.indexed_writable,
        );
    }

    pub(in crate::panel::controls) fn confirm_indexed_write(
        &mut self,
        selector: PatchSelector,
        desired: Setting,
        message: String,
    ) {
        let cap = desired.capability();
        self.indexed_readings
            .insert((cap, selector.clone()), Ok(desired.clone()));
        match (&selector, &desired) {
            (
                PatchSelector::Stage { index },
                Setting::Canonical {
                    capability: CapabilityId::MouseDpiStage,
                    value,
                },
            ) => {
                if let Some((x, y)) = value.as_dpi_stage()
                    && let Some(stage) = self.mouse.stage_mut(*index)
                {
                    stage.confirm(x, y);
                }
            }
            (
                PatchSelector::Trigger { input, .. },
                Setting::Canonical {
                    capability: CapabilityId::MouseRemap,
                    value: rigpanel_platform::Value::TriggerBinding(binding),
                },
            ) => {
                if let Some(remap) = self.mouse.remap_mut(input) {
                    remap.confirm(binding.clone());
                }
            }
            (
                PatchSelector::Trigger { input, .. },
                Setting::Canonical {
                    capability: CapabilityId::KeyboardRemap,
                    value: rigpanel_platform::Value::TriggerBinding(binding),
                },
            ) => {
                if let Some(remap) = self.keyboard.remap_mut(input) {
                    remap.confirm(binding.clone());
                }
            }
            (
                PatchSelector::Trigger { input, .. },
                Setting::Canonical {
                    capability: CapabilityId::KeyboardRapidTrigger,
                    value,
                },
            ) => {
                if let Some(parsed) = keyboard::RapidTriggerValues::from_value(value)
                    && let Some(rt) = self.keyboard.rapid_trigger_mut(input)
                {
                    rt.confirm(parsed);
                }
            }
            (
                PatchSelector::MacroSlot { slot, .. },
                Setting::Canonical {
                    capability: CapabilityId::MacroOnboard,
                    value: rigpanel_platform::Value::OnboardMacro(ir),
                },
            ) => {
                if let Some(entry) = self.mouse.macro_slot_mut(*slot) {
                    entry.confirm(ir.clone());
                }
            }
            _ => {}
        }
        self.selector_status = Some(SelectorApplyStatus {
            capability: cap,
            selector,
            ok: true,
            message,
        });
    }

    pub(in crate::panel::controls) fn rollback_indexed_write(
        &mut self,
        capability: CapabilityId,
        selector: PatchSelector,
        message: String,
    ) {
        match (capability, &selector) {
            (CapabilityId::MouseDpiStage, PatchSelector::Stage { index }) => {
                if let Some(stage) = self.mouse.stage_mut(*index) {
                    stage.rollback();
                }
            }
            (CapabilityId::MouseRemap, PatchSelector::Trigger { input, .. }) => {
                if let Some(remap) = self.mouse.remap_mut(input) {
                    remap.rollback();
                }
            }
            (CapabilityId::KeyboardRemap, PatchSelector::Trigger { input, .. }) => {
                if let Some(remap) = self.keyboard.remap_mut(input) {
                    remap.rollback();
                }
            }
            (CapabilityId::KeyboardRapidTrigger, PatchSelector::Trigger { input, .. }) => {
                if let Some(rt) = self.keyboard.rapid_trigger_mut(input) {
                    rt.rollback();
                }
            }
            (CapabilityId::MacroOnboard, PatchSelector::MacroSlot { slot, .. }) => {
                if let Some(entry) = self.mouse.macro_slot_mut(*slot) {
                    entry.rollback();
                }
            }
            _ => {}
        }
        self.selector_status = Some(SelectorApplyStatus {
            capability,
            selector,
            ok: false,
            message,
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::panel::smoke::model;
    use rigpanel_platform::{
        CanonicalInputId, Connection, DeviceCategory, ExternalSetting, InputSurfaceView,
        InputTriggerSpec, MacroOpKind, MacroTriggerMode, PowerSource, ReadbackRule, TriggerSource,
    };

    fn sample_macro_spec() -> OnboardMacroSpec {
        OnboardMacroSpec {
            supported_ops: vec![MacroOpKind::KeyTap, MacroOpKind::Delay],
            supported_triggers: vec![MacroTriggerMode::OnceOnPress],
            max_slots: 12,
            max_events_per_slot: 70,
            delay_granularity_ms: 1,
            max_delay_ms: 65_535,
            readback: ReadbackRule::Normalized,
        }
    }

    fn sample_surface() -> InputSurfaceSpec {
        InputSurfaceSpec {
            views: vec![InputSurfaceView {
                id: "top".into(),
                image: "assets/preview-top.png".into(),
            }],
            triggers: vec![InputTriggerSpec {
                input: CanonicalInputId::parse("mouse_left").unwrap(),
                label: "左键".into(),
                remappable: true,
                source: TriggerSource::StandardHid,
                view: Some("top".into()),
                hotspot_polygon: vec![[0.1, 0.1], [0.5, 0.1], [0.5, 0.5], [0.1, 0.5]],
            }],
        }
    }

    #[test]
    fn pure_aural_audio_only_stays_off_workbench_layout() {
        let mut audio = model(
            "nicehck.pureaural",
            "PureAural",
            DeviceCategory::DacAmp,
            PowerSource::WiredOnly,
            1,
            false,
        );
        audio.package_presets_declared = true;
        audio.declared_capabilities = vec![
            CapabilityId::AudioDeviceVolume,
            CapabilityId::AudioOutputGain,
            CapabilityId::AudioPeq,
        ];
        assert!(!is_workbench_device(&audio, None, None));
    }

    #[test]
    fn assemble_domains_hides_absent_domains_for_mouse_and_keyboard() {
        let mut mouse = model(
            "example.atk-f1-extreme-demo",
            "ATK F1",
            DeviceCategory::Mouse,
            PowerSource::Battery,
            1,
            false,
        );
        mouse.declared_capabilities = vec![
            CapabilityId::MouseDpiActive,
            CapabilityId::MouseDpiStage,
            CapabilityId::MousePollingRate,
            CapabilityId::MouseRemap,
            CapabilityId::MacroOnboard,
        ];
        assert!(is_workbench_device(&mouse, None, Some(&sample_surface())));
        assert_eq!(
            assemble_domains(
                &mouse,
                None,
                Some(&sample_surface()),
                Some(&sample_macro_spec()),
            ),
            vec![
                WorkbenchDomain::Overview,
                WorkbenchDomain::Mouse,
                WorkbenchDomain::Macro,
            ]
        );

        let mut kb = model(
            "example.asus-tx75-analog-demo",
            "TX75",
            DeviceCategory::Keyboard,
            PowerSource::Battery,
            1,
            false,
        );
        kb.declared_capabilities = vec![
            CapabilityId::KeyboardActuation,
            CapabilityId::KeyboardDeadZone,
            CapabilityId::KeyboardRapidTrigger,
            CapabilityId::KeyboardSocd,
            CapabilityId::DeviceActiveProfile,
            CapabilityId::KeyboardRemap,
        ];
        assert_eq!(
            assemble_domains(&kb, None, Some(&sample_surface()), None),
            vec![
                WorkbenchDomain::Overview,
                WorkbenchDomain::Keyboard,
                WorkbenchDomain::Power,
            ]
        );
    }

    #[test]
    fn workbench_supports_64_custom_settings_16_groups_32_enum_options_and_dual_mode_switch() {
        let mut row = model(
            "example.full-custom",
            "Full Custom",
            DeviceCategory::Mouse,
            PowerSource::Battery,
            1,
            false,
        );
        row.connection = Connection::Wireless24g;
        row.declared_capabilities = vec![
            CapabilityId::LightingEffect,
            CapabilityId::PowerSleepTimeout,
        ];
        let options: String = (0..32)
            .map(|i| format!(r#"{{"id":"opt_{i}","label":"选项 {i}"}}"#))
            .collect::<Vec<_>>()
            .join(",");
        for idx in 0..64 {
            let group = idx % 16;
            let setting: ExternalSetting = serde_json::from_str(&format!(
                r#"{{"id":"s_{idx}","label":"设置 {idx}","group":"分组 {group}","type":"choice","values":[{options}],"access":"read","readback":"exact"}}"#
            ))
            .unwrap();
            assert_eq!(setting.options().len(), 32);
            row.custom_settings.push(setting);
        }
        assert_eq!(row.custom_settings.len(), 64);

        let mut state = WorkbenchState::default();
        state.set_input_surface(Some(sample_surface()), None, &row, None);
        assert_eq!(
            state.domains,
            vec![
                WorkbenchDomain::Overview,
                WorkbenchDomain::Lighting,
                WorkbenchDomain::Power,
                WorkbenchDomain::Custom,
            ]
        );
        assert!(state.set_domain(WorkbenchDomain::Custom));

        // Dual-mode switch (2.4G -> USB) preserves selected domain and input surface state.
        let mut usb_row = row.clone();
        usb_row.connection = Connection::Usb;
        state.refresh_domains(&usb_row, None);
        assert_eq!(state.active_domain, Some(WorkbenchDomain::Custom));
        assert_eq!(state.surface.all_triggers().len(), 1);
    }
}
