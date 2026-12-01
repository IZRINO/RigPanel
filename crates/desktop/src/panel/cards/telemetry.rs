use rigpanel_platform::{
    AmplifierMode, CapabilityId, DeviceCategory, EndpointCounts, EqPreset, FirmwareVersion,
    Inspection, ModelRow, Observation, OutputGain, PowerSource, Setting,
};
use rigpanel_presentation as text;

#[derive(Clone, Debug, Default)]
pub(in crate::panel) struct CardTelemetry {
    inspection: Option<InspectionTelemetry>,
    settings: SettingsTelemetry,
    pub(in crate::panel) battery: Option<BatteryTelemetry>,
    pub(in crate::panel) mouse: MouseTelemetry,
    pub(in crate::panel) keyboard: KeyboardTelemetry,
}

#[derive(Clone, Copy, Debug)]
pub(in crate::panel) struct BatteryTelemetry {
    pub(in crate::panel) percent: u8,
    pub(in crate::panel) charging: bool,
}

#[derive(Clone, Debug, Default)]
pub(in crate::panel) struct MouseTelemetry {
    pub(in crate::panel) dpi: Option<u32>,
    pub(in crate::panel) report_rate_hz: Option<u32>,
    pub(in crate::panel) profile: Option<String>,
}

#[derive(Clone, Debug, Default)]
pub(in crate::panel) struct KeyboardTelemetry {
    pub(in crate::panel) actuation_hundredths_mm: Option<u16>,
    pub(in crate::panel) rapid_trigger: Option<bool>,
    pub(in crate::panel) profile: Option<String>,
}

#[derive(Clone, Debug, Default)]
struct SettingsTelemetry {
    volume: Option<u8>,
    amplifier: Option<AmplifierMode>,
    gain: Option<OutputGain>,
    eq: Option<String>,
    firmware: Option<FirmwareVersion>,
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
    pub(in crate::panel) fn observe_inspection(&mut self, inspection: &Inspection) {
        self.inspection = InspectionTelemetry::new(inspection);
    }

    pub(in crate::panel) fn clear_inspection(&mut self) {
        self.inspection = None;
    }

    pub(in crate::panel) fn inspected_firmware(&self) -> Option<&FirmwareVersion> {
        match &self.inspection {
            Some(InspectionTelemetry::Firmware {
                devices: 1,
                version,
            }) => Some(version),
            _ => None,
        }
    }

    pub(in crate::panel) fn from_settings<'a>(
        values: impl IntoIterator<Item = &'a Setting>,
        firmware: Option<&FirmwareVersion>,
        presets: &[EqPreset],
    ) -> Self {
        let mut telemetry = Self::default();
        telemetry.set_firmware(firmware.cloned());
        telemetry.observe_settings(values, presets);
        telemetry
    }

    pub(in crate::panel) fn set_firmware(&mut self, firmware: Option<FirmwareVersion>) {
        self.settings.firmware = firmware;
    }

    pub(in crate::panel) fn observe_settings<'a>(
        &mut self,
        values: impl IntoIterator<Item = &'a Setting>,
        presets: &[EqPreset],
    ) {
        for value in values {
            match value {
                Setting::DeviceVolume(value) => self.settings.volume = Some(*value),
                Setting::AmplifierMode(value) => self.settings.amplifier = Some(*value),
                Setting::OutputGain(value) => self.settings.gain = Some(*value),
                Setting::Peq(curve) => {
                    self.settings.eq = Some(
                        presets
                            .iter()
                            .find(|preset| &preset.curve == curve)
                            .map_or_else(|| "自定义".into(), |preset| preset.name.clone()),
                    );
                }
                _ => {}
            }
        }
    }

    pub(in crate::panel) fn replace_settings(&mut self, fresh: Self) {
        self.settings = fresh.settings;
    }

    pub(in crate::panel) fn clear_settings(&mut self) {
        self.settings = SettingsTelemetry::default();
        self.battery = None;
        self.mouse = MouseTelemetry::default();
        self.keyboard = KeyboardTelemetry::default();
    }

    pub(in crate::panel) fn is_empty(&self) -> bool {
        self.inspection.is_none()
            && self.settings.volume.is_none()
            && self.settings.amplifier.is_none()
            && self.settings.gain.is_none()
            && self.settings.eq.is_none()
            && self.settings.firmware.is_none()
            && self.battery.is_none()
            && self.mouse.dpi.is_none()
            && self.mouse.report_rate_hz.is_none()
            && self.mouse.profile.is_none()
            && self.keyboard.actuation_hundredths_mm.is_none()
            && self.keyboard.rapid_trigger.is_none()
            && self.keyboard.profile.is_none()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BatteryTone {
    Critical,
    Low,
    Charging,
    Normal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct BatteryReadout {
    pub(super) percent: u8,
    pub(super) charging: bool,
    pub(super) tone: BatteryTone,
}

impl BatteryReadout {
    fn new(battery: BatteryTelemetry) -> Option<Self> {
        let tone = match battery.percent {
            0..=10 => BatteryTone::Critical,
            11..=20 => BatteryTone::Low,
            21..=100 if battery.charging => BatteryTone::Charging,
            21..=100 => BatteryTone::Normal,
            _ => return None,
        };
        Some(Self {
            percent: battery.percent,
            charging: battery.charging,
            tone,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) struct Metric {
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

    fn text(label: &'static str, value: impl Into<String>) -> Self {
        Self {
            label,
            value: value.into(),
            numeric: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(super) enum CardDetail {
    Metric(Metric),
    Status(&'static str),
}

#[derive(Debug)]
pub(super) struct CardSummary {
    pub(super) metrics: Vec<Metric>,
    pub(super) detail: Option<CardDetail>,
    pub(super) battery: Option<BatteryReadout>,
}

pub(super) fn summary(row: &ModelRow, telemetry: Option<&CardTelemetry>) -> Option<CardSummary> {
    let telemetry = telemetry.filter(|_| row.installed && row.connected)?;
    let single = row.connected_count == 1;
    let single_readable = single && row.control_permissions.read;
    let battery = if row.power_source == PowerSource::Battery && single_readable {
        telemetry.battery.and_then(BatteryReadout::new)
    } else {
        None
    };
    let mut metrics = Vec::new();
    let inspected_firmware = match &telemetry.inspection {
        Some(InspectionTelemetry::Firmware { devices, version })
            if *devices == row.connected_count =>
        {
            Some(version)
        }
        _ => None,
    };
    let detail = match row.category {
        DeviceCategory::DacAmp => {
            let mut eq = None;
            let mut firmware = inspected_firmware;
            if single_readable {
                let settings = &telemetry.settings;
                if let Some(value) = settings.volume {
                    metrics.push(Metric::number("音量", format!("{value}%")));
                }
                if let Some(value) = settings.amplifier {
                    metrics.push(Metric::text(
                        "功放",
                        text::setting(&Setting::AmplifierMode(value)),
                    ));
                }
                if let Some(value) = settings.gain {
                    metrics.push(Metric::text(
                        "增益",
                        text::setting(&Setting::OutputGain(value)),
                    ));
                }
                eq = settings.eq.as_deref();
                firmware = settings.firmware.as_ref().or(firmware);
            }
            eq.map(|eq| CardDetail::Metric(Metric::text("EQ", eq)))
                .or_else(|| {
                    firmware
                        .map(|version| CardDetail::Metric(Metric::number("固件", version.as_str())))
                })
        }
        DeviceCategory::AudioBox => match &telemetry.inspection {
            Some(InspectionTelemetry::Endpoints {
                devices,
                playback,
                capture,
            }) if *devices == row.connected_count => {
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
            if let Some(dpi) = telemetry.mouse.dpi {
                metrics.push(Metric::number("DPI", dpi.to_string()));
            }
            if let Some(rate) = telemetry.mouse.report_rate_hz {
                metrics.push(Metric::number("回报率", format!("{rate} Hz")));
            }
            telemetry.mouse.profile.as_deref().map(profile)
        }
        DeviceCategory::Keyboard if single_readable => {
            if let Some(actuation) = telemetry.keyboard.actuation_hundredths_mm {
                metrics.push(Metric::number(
                    "触发点",
                    format!("{}.{:02} mm", actuation / 100, actuation % 100),
                ));
            }
            if let Some(rt) = telemetry.keyboard.rapid_trigger {
                metrics.push(Metric::text("RT", if rt { "开" } else { "关" }));
            }
            telemetry.keyboard.profile.as_deref().map(profile)
        }
        DeviceCategory::Mouse | DeviceCategory::Keyboard => None,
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
