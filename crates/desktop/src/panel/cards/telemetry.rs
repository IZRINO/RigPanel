use rigpanel_platform::{
    AmplifierMode, CapabilityId, Controls, DeviceCategory, EndpointCounts, EqCurve, EqPreset,
    FirmwareVersion, Inspection, ModelRow, Observation, OutputGain, PowerSource, Setting,
};
use rigpanel_presentation as text;

use crate::panel::readbacks::{ReadEvidence, Scope};

#[derive(Clone, Default)]
pub(in crate::panel) struct CardTelemetry {
    inspection: Option<InspectionTelemetry>,
    inspection_evidence: Option<ReadEvidence>,
    direct_settings: Option<(ReadEvidence, SettingsTelemetry)>,
    eq_presets: Option<Vec<EqPreset>>,
    pub(in crate::panel) battery: Option<BatteryTelemetry>,
}

#[derive(Clone, Copy, Debug)]
pub(in crate::panel) struct BatteryTelemetry {
    pub(in crate::panel) percent: u8,
    pub(in crate::panel) charging: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::panel) struct MouseTelemetry {
    pub(in crate::panel) dpi: Option<(u32, u32)>,
    pub(in crate::panel) report_rate_hz: Option<u32>,
    pub(in crate::panel) profile: Option<String>,
}

impl MouseTelemetry {
    fn is_empty(&self) -> bool {
        self.dpi.is_none() && self.report_rate_hz.is_none() && self.profile.is_none()
    }

    fn dpi_text(&self) -> Option<String> {
        let (x, y) = self.dpi?;
        Some(if x == y {
            x.to_string()
        } else {
            format!("{x} / {y}")
        })
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(in crate::panel) struct KeyboardTelemetry {
    pub(in crate::panel) actuation_hundredths_mm: Option<u16>,
    pub(in crate::panel) rapid_trigger: Option<bool>,
    pub(in crate::panel) profile: Option<String>,
}

impl KeyboardTelemetry {
    fn is_empty(&self) -> bool {
        self.actuation_hundredths_mm.is_none()
            && self.rapid_trigger.is_none()
            && self.profile.is_none()
    }
}

#[derive(Clone, Debug, Default)]
struct SettingsTelemetry {
    volume: Option<u8>,
    amplifier: Option<AmplifierMode>,
    gain: Option<OutputGain>,
    eq: Option<EqCurve>,
    mouse: MouseTelemetry,
    keyboard: KeyboardTelemetry,
}

#[derive(Clone, Debug)]
enum InspectionTelemetry {
    Endpoints {
        devices: usize,
        playback: u64,
        capture: u64,
    },
    Firmware {
        devices: usize,
        version: FirmwareVersion,
    },
}

impl InspectionTelemetry {
    fn new(report: &Inspection) -> Option<Self> {
        let capability = report.observations.first()?.capability;
        if report.total != report.observations.len() {
            return None;
        }
        let mut values = report.observations.iter().map(|state| match &state.result {
            Observation::Known(value)
                if state.capability == capability && state.selector.is_none() =>
            {
                Some(value)
            }
            _ => None,
        });
        match capability {
            CapabilityId::AudioEndpointInventory => {
                let (playback, capture) = values.try_fold((0_u64, 0_u64), |(p, c), value| {
                    let counts = EndpointCounts::try_from(value?).ok()?;
                    Some((
                        p.checked_add(u64::from(counts.playback))?,
                        c.checked_add(u64::from(counts.capture))?,
                    ))
                })?;
                Some(Self::Endpoints {
                    devices: report.total,
                    playback,
                    capture,
                })
            }
            CapabilityId::DeviceFirmwareVersion => {
                let version = FirmwareVersion::try_from(values.next()??).ok()?;
                values
                    .all(|value| {
                        value
                            .and_then(|value| FirmwareVersion::try_from(value).ok())
                            .as_ref()
                            == Some(&version)
                    })
                    .then_some(Self::Firmware {
                        devices: report.total,
                        version,
                    })
            }
            _ => None,
        }
    }
}

impl CardTelemetry {
    pub(in crate::panel) fn record_inspection(
        &mut self,
        inspection: &Inspection,
        evidence: ReadEvidence,
    ) {
        self.inspection = InspectionTelemetry::new(inspection);
        self.inspection_evidence = self.inspection.as_ref().map(|_| evidence);
    }

    pub(in crate::panel) fn clear_inspection(&mut self) {
        self.inspection = None;
        self.inspection_evidence = None;
    }

    fn inspected_firmware(&self) -> Option<&FirmwareVersion> {
        match &self.inspection {
            Some(InspectionTelemetry::Firmware {
                devices: 1,
                version,
            }) => Some(version),
            _ => None,
        }
    }

    pub(in crate::panel) fn firmware_readback(&self) -> Option<(FirmwareVersion, ReadEvidence)> {
        Some((
            self.inspected_firmware()?.clone(),
            self.inspection_evidence.clone()?,
        ))
    }

    pub(in crate::panel) fn record_firmware(
        &mut self,
        firmware: FirmwareVersion,
        evidence: ReadEvidence,
    ) {
        self.inspection = Some(InspectionTelemetry::Firmware {
            devices: 1,
            version: firmware,
        });
        self.inspection_evidence = Some(evidence);
    }

    pub(in crate::panel) fn retain_for(&mut self, row: &ModelRow, same_connection: bool) {
        if !self
            .inspection_evidence
            .as_ref()
            .is_some_and(|evidence| evidence.matches(row))
        {
            self.clear_inspection();
        }
        if !(same_connection && row.direct_permissions.settings.read && row.connected_count == 1) {
            self.battery = None;
            self.direct_settings = None;
        }
        if self
            .direct_settings
            .as_ref()
            .is_some_and(|(evidence, _)| !evidence.matches(row))
        {
            self.direct_settings = None;
        }
        let has_eq = self
            .direct_settings
            .as_ref()
            .is_some_and(|(_, settings)| settings.eq.is_some());
        if !has_eq {
            self.eq_presets = None;
        }
    }

    fn update_read_settings(
        &mut self,
        evidence: ReadEvidence,
        label: &'static str,
        update: impl FnOnce(&mut SettingsTelemetry),
    ) {
        match evidence.scope() {
            Scope::Read => {
                if let Some((existing, settings)) = self.direct_settings.as_mut()
                    && *existing == evidence
                {
                    update(settings);
                } else {
                    let mut settings = SettingsTelemetry::default();
                    update(&mut settings);
                    self.direct_settings = Some((evidence, settings));
                }
            }
            Scope::Inspect => unreachable!("{label} telemetry needs read evidence"),
        }
    }

    pub(in crate::panel) fn record_mouse(&mut self, evidence: ReadEvidence, mouse: MouseTelemetry) {
        self.update_read_settings(evidence, "mouse", |settings| settings.mouse = mouse);
    }

    #[cfg(test)]
    pub(in crate::panel) fn record_keyboard(
        &mut self,
        evidence: ReadEvidence,
        keyboard: KeyboardTelemetry,
    ) {
        self.update_read_settings(evidence, "keyboard", |settings| {
            settings.keyboard = keyboard;
        });
    }

    #[cfg(test)]
    pub(in crate::panel) fn mouse(&self, row: &ModelRow) -> Option<&MouseTelemetry> {
        self.valid_settings(row).map(|settings| &settings.mouse)
    }

    pub(in crate::panel) fn record_settings<'a>(
        &mut self,
        evidence: ReadEvidence,
        values: impl IntoIterator<Item = &'a Setting>,
        presets: Option<&[EqPreset]>,
    ) {
        match evidence.scope() {
            Scope::Read => {
                let mut next = SettingsTelemetry::from_values(values);
                if let Some((existing, previous)) = self.direct_settings.as_ref()
                    && *existing == evidence
                {
                    next.mouse = previous.mouse.clone();
                    next.keyboard = previous.keyboard.clone();
                }
                self.direct_settings = Some((evidence, next));
            }
            Scope::Inspect => unreachable!("settings need read evidence"),
        }
        if let Some(presets) = presets
            && self
                .direct_settings
                .as_ref()
                .is_some_and(|(_, settings)| settings.eq.is_some())
        {
            self.eq_presets = Some(presets.to_vec());
        }
    }

    pub(in crate::panel) fn from_controls(
        row: &ModelRow,
        confirmed: &Controls,
        presets: Option<&[EqPreset]>,
    ) -> Self {
        let mut telemetry = Self::default();
        if let Some(evidence) = ReadEvidence::capture(row, Scope::Read) {
            telemetry.record_settings(
                evidence.clone(),
                confirmed
                    .readings
                    .iter()
                    .filter_map(|(_, reading)| reading.as_ref().ok()),
                presets,
            );
            if row.category == DeviceCategory::Mouse {
                telemetry.record_mouse(evidence, MouseTelemetry::from_controls(confirmed));
            }
        }
        telemetry
    }

    pub(in crate::panel) fn replace_settings(&mut self, fresh: Self) {
        self.direct_settings = fresh.direct_settings;
        self.eq_presets = fresh.eq_presets;
    }

    fn valid_settings<'a>(&'a self, row: &ModelRow) -> Option<&'a SettingsTelemetry> {
        self.direct_settings
            .as_ref()
            .filter(|(evidence, _)| evidence.matches(row))
            .map(|(_, settings)| settings)
    }

    pub(in crate::panel) fn has_confirmed_eq(&self, row: &ModelRow) -> bool {
        row.connected
            && row.category == DeviceCategory::DacAmp
            && self
                .valid_settings(row)
                .is_some_and(|settings| settings.eq.is_some())
    }

    pub(in crate::panel) fn update_eq_presets(&mut self, presets: Vec<EqPreset>) -> bool {
        if self.eq_presets.as_ref() == Some(&presets) {
            return false;
        }
        self.eq_presets = Some(presets);
        true
    }

    pub(in crate::panel) fn is_empty(&self) -> bool {
        self.inspection.is_none()
            && self
                .direct_settings
                .as_ref()
                .is_none_or(|(_, settings)| settings.is_empty())
            && self.battery.is_none()
    }
}

impl MouseTelemetry {
    fn from_controls(controls: &Controls) -> Self {
        let summary = controls.mouse_summary();
        Self {
            dpi: summary.dpi,
            report_rate_hz: summary.report_rate_hz,
            profile: summary.profile.as_ref().map(text::mouse_profile),
        }
    }
}

impl SettingsTelemetry {
    fn from_values<'a>(values: impl IntoIterator<Item = &'a Setting>) -> Self {
        let mut settings = Self::default();
        for value in values {
            match value {
                Setting::DeviceVolume(value) => settings.volume = Some(*value),
                Setting::AmplifierMode(value) => settings.amplifier = Some(*value),
                Setting::OutputGain(value) => settings.gain = Some(*value),
                Setting::Peq(curve) => settings.eq = Some(curve.clone()),
                _ => {}
            }
        }
        settings
    }

    fn is_empty(&self) -> bool {
        self.volume.is_none()
            && self.amplifier.is_none()
            && self.gain.is_none()
            && self.eq.is_none()
            && self.mouse.is_empty()
            && self.keyboard.is_empty()
    }
}

pub(super) use crate::theme::BatteryTone;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct BatteryReadout {
    pub(super) percent: u8,
    pub(super) charging: bool,
    pub(super) tone: BatteryTone,
}

impl BatteryReadout {
    fn new_with_threshold(battery: BatteryTelemetry, low_threshold: u8) -> Option<Self> {
        let tone = crate::theme::battery_tone_with_threshold(
            battery.percent,
            battery.charging,
            low_threshold,
        )?;
        Some(Self {
            percent: battery.percent,
            charging: battery.charging,
            tone,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::panel) struct Metric {
    pub(super) label: &'static str,
    pub(super) value: String,
    pub(super) numeric: bool,
}

impl Metric {
    fn number(label: &'static str, value: impl Into<String>) -> Self {
        Self {
            label,
            value: value.into(),
            numeric: true,
        }
    }

    pub(in crate::panel) fn text(label: &'static str, value: impl Into<String>) -> Self {
        Self {
            label,
            value: value.into(),
            numeric: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(in crate::panel) enum CardDetail {
    Metric(Metric),
    Status(&'static str),
}

#[derive(Debug)]
pub(in crate::panel) struct CardSummary {
    pub(super) metrics: Vec<Metric>,
    pub(in crate::panel) detail: Option<CardDetail>,
    pub(super) battery: Option<BatteryReadout>,
}

fn eq_card_label(
    curve: &EqCurve,
    presets: Option<&[EqPreset]>,
    sample_rate_hz: Option<u32>,
) -> String {
    presets
        .and_then(|presets| {
            rigpanel_platform::unique_matching_preset(curve, presets, sample_rate_hz)
        })
        .map_or_else(|| "已确认曲线".into(), |preset| preset.name.clone())
}

pub(in crate::panel) fn summary(
    row: &ModelRow,
    telemetry: Option<&CardTelemetry>,
    shared_battery: Option<&crate::panel::battery::Readout>,
) -> Option<CardSummary> {
    summary_with_threshold(
        row,
        telemetry,
        shared_battery,
        crate::theme::low_battery_threshold(),
    )
}

pub(in crate::panel) fn summary_with_threshold(
    row: &ModelRow,
    telemetry: Option<&CardTelemetry>,
    shared_battery: Option<&crate::panel::battery::Readout>,
    low_threshold: u8,
) -> Option<CardSummary> {
    if !row.connected {
        return None;
    }
    let single = row.connected_count == 1;
    let single_readable = single && row.direct_permissions.settings.read;
    let battery = if let Some(readout) = shared_battery.filter(|_| single && row.supports_battery())
    {
        BatteryReadout::new_with_threshold(
            BatteryTelemetry {
                percent: readout.percent,
                charging: readout.charging,
            },
            low_threshold,
        )
    } else if row.power_source == PowerSource::Battery && single_readable {
        telemetry
            .and_then(|telemetry| telemetry.battery)
            .and_then(|battery| BatteryReadout::new_with_threshold(battery, low_threshold))
    } else {
        None
    };
    let mut metrics = Vec::new();
    let detail = if let Some(telemetry) = telemetry {
        let inspection_available = telemetry
            .inspection_evidence
            .as_ref()
            .is_some_and(|evidence| evidence.matches(row));
        let inspected_firmware = match &telemetry.inspection {
            Some(InspectionTelemetry::Firmware { devices, version })
                if inspection_available && *devices == row.connected_count =>
            {
                Some(version)
            }
            _ => None,
        };
        let detail = match row.category {
            DeviceCategory::DacAmp => {
                let settings = telemetry.valid_settings(row);
                if let Some(value) = settings.and_then(|settings| settings.volume) {
                    metrics.push(Metric::number("音量", format!("{value}%")));
                }
                if let Some(value) = settings.and_then(|settings| settings.amplifier) {
                    metrics.push(Metric::text(
                        "功放",
                        text::setting(&Setting::AmplifierMode(value)),
                    ));
                }
                if let Some(value) = settings.and_then(|settings| settings.gain) {
                    metrics.push(Metric::text(
                        "增益",
                        text::setting(&Setting::OutputGain(value)),
                    ));
                }
                let eq = settings.and_then(|settings| settings.eq.as_ref());
                eq.map(|curve| {
                    CardDetail::Metric(Metric::text(
                        "EQ",
                        eq_card_label(
                            curve,
                            telemetry.eq_presets.as_deref(),
                            row.eq_sample_rate_hz,
                        ),
                    ))
                })
            }
            DeviceCategory::AudioBox => match &telemetry.inspection {
                Some(InspectionTelemetry::Endpoints {
                    devices,
                    playback,
                    capture,
                }) if inspection_available && *devices == row.connected_count => {
                    metrics.push(Metric::number("播放", playback.to_string()));
                    metrics.push(Metric::number("麦克风", capture.to_string()));
                    Some(CardDetail::Status(match (*devices, *playback, *capture) {
                        (_, 0, 0) => "未找到播放或麦克风",
                        (1, _, _) => "Windows 已识别",
                        _ => "多台设备合计",
                    }))
                }
                _ => None,
            },
            DeviceCategory::Mouse if single_readable => {
                let mouse = telemetry
                    .valid_settings(row)
                    .map(|settings| &settings.mouse);
                if let Some(dpi) = mouse.and_then(MouseTelemetry::dpi_text) {
                    metrics.push(Metric::number("DPI", dpi));
                }
                if let Some(rate) = mouse.and_then(|m| m.report_rate_hz) {
                    metrics.push(Metric::number("回报率", format!("{rate} Hz")));
                }
                mouse.and_then(|m| m.profile.as_deref()).map(profile)
            }
            DeviceCategory::Keyboard if single_readable => {
                let keyboard = telemetry
                    .valid_settings(row)
                    .map(|settings| &settings.keyboard);
                if let Some(actuation) = keyboard.and_then(|k| k.actuation_hundredths_mm) {
                    metrics.push(Metric::number(
                        "触发点",
                        format!("{}.{:02} mm", actuation / 100, actuation % 100),
                    ));
                }
                if let Some(rt) = keyboard.and_then(|k| k.rapid_trigger) {
                    metrics.push(Metric::text("RT", if rt { "开" } else { "关" }));
                }
                keyboard.and_then(|k| k.profile.as_deref()).map(profile)
            }
            DeviceCategory::Mouse | DeviceCategory::Keyboard => None,
        };
        match (detail, inspected_firmware) {
            (None, Some(version)) => {
                Some(CardDetail::Metric(Metric::number("固件", version.as_str())))
            }
            (Some(detail), Some(version)) => {
                metrics.push(Metric::number("固件", version.as_str()));
                Some(detail)
            }
            (detail, _) => detail,
        }
    } else {
        None
    };
    if metrics.is_empty() && detail.is_none() && battery.is_none() {
        return None;
    }
    Some(CardSummary {
        metrics,
        detail,
        battery,
    })
}

fn profile(name: &str) -> CardDetail {
    CardDetail::Metric(Metric::text("配置", name))
}

#[cfg(test)]
#[path = "tests.rs"]
mod tests;
