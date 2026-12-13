use super::*;
use rigpanel_platform::{
    Connection, ControlPermissions, EqBand, EqCurve, ObservedState, PresetGroup, PresetSource,
    Reason,
};

fn row(category: DeviceCategory, power_source: PowerSource) -> ModelRow {
    ModelRow {
        name: "Synthetic fixture".into(),
        vendor_id: 0xf103,
        product_id: 1,
        connection: Connection::Usb,
        category,
        power_source,
        image_asset: None,
        package_image_declared: false,
        package_presets_declared: false,
        connected_count: 1,
        connection_epoch: None,
        hid_interface: None,
        hid_topology: None,
        plugin_id: "fixture.device".into(),
        short_name: "Fixture".into(),
        inspect_capability: CapabilityId::DeviceFirmwareVersion,
        inspect_available: true,
        battery_available: power_source == PowerSource::Battery,
        content_sha256: None,
        declared_capabilities: Vec::new(),
        custom_settings: Vec::new(),
        installed: true,
        connected: true,
        controls_available: true,
        adjust_available: true,
        onboard_available: false,
        control_permissions: ControlPermissions {
            read: true,
            ..Default::default()
        },
        direct_permissions: Default::default(),
        direct_authorization: None,
        direct_inspect_authorization: None,
        direct_read_authorization: None,
        direct_available: Default::default(),
        direct_settings: Vec::new(),
        eq_sample_rate_hz: None,
    }
}

fn fixture() -> CardTelemetry {
    let curve = EqCurve {
        bands: [EqBand {
            frequency_hz: 1000,
            gain_cdb: 0,
            q_centi: 100,
        }; 10],
        preamp_db: 0,
    };
    let settings = [
        Setting::DeviceVolume(0),
        Setting::OutputGain(OutputGain::High),
        Setting::AmplifierMode(AmplifierMode::ClassH),
        Setting::Peq(curve.clone()),
    ];
    let presets = [EqPreset {
        name: "人声".into(),
        description: String::new(),
        group: PresetGroup::Custom,
        source: PresetSource::LocalCustom,
        curve,
    }];
    let mut telemetry = CardTelemetry::from_settings(&settings, &presets);
    telemetry.observe_inspection(&endpoints([Observation::Known(
        EndpointCounts {
            playback: 0,
            capture: 2,
        }
        .into(),
    )]));
    telemetry.battery = Some(BatteryTelemetry {
        percent: 86,
        charging: false,
    });
    telemetry.mouse = MouseTelemetry {
        dpi: Some(1600),
        report_rate_hz: Some(4000),
        profile: Some("竞技".into()),
    };
    telemetry.keyboard = KeyboardTelemetry {
        actuation_hundredths_mm: Some(35),
        rapid_trigger: Some(false),
        profile: Some("日常".into()),
    };
    telemetry
}

fn endpoints(results: impl IntoIterator<Item = Observation>) -> Inspection {
    let observations: Vec<_> = results
        .into_iter()
        .map(|result| ObservedState {
            capability: CapabilityId::AudioEndpointInventory,
            selector: None,
            result,
        })
        .collect();
    Inspection {
        total: observations.len(),
        observations,
    }
}

#[test]
fn all_card_categories_show_only_their_own_verified_metrics_and_battery_requires_battery_power() {
    let telemetry = fixture();
    for (category, metrics, detail) in [
        (
            DeviceCategory::DacAmp,
            vec![("音量", "0%"), ("功放", "CLASS-H"), ("增益", "高")],
            CardDetail::Metric(Metric::text("EQ", "人声")),
        ),
        (
            DeviceCategory::AudioBox,
            vec![("播放", "0"), ("麦克风", "2")],
            CardDetail::Status("Windows 已识别"),
        ),
        (
            DeviceCategory::Mouse,
            vec![("DPI", "1600"), ("回报率", "4000 Hz")],
            CardDetail::Metric(Metric::text("配置", "竞技")),
        ),
        (
            DeviceCategory::Keyboard,
            vec![("触发点", "0.35 mm"), ("RT", "关")],
            CardDetail::Metric(Metric::text("配置", "日常")),
        ),
    ] {
        for power_source in [PowerSource::WiredOnly, PowerSource::Battery] {
            let summary = summary(&row(category, power_source), Some(&telemetry), None).unwrap();
            let actual: Vec<_> = summary
                .metrics
                .iter()
                .map(|metric| (metric.label, metric.value.as_str()))
                .collect();
            assert_eq!(actual, metrics, "{category:?} / {power_source:?}");
            assert_eq!(summary.detail, Some(detail.clone()));
            assert_eq!(
                summary.battery,
                (power_source == PowerSource::Battery).then_some(BatteryReadout {
                    percent: 86,
                    charging: false,
                    tone: BatteryTone::Normal,
                }),
            );
        }
    }
}

#[test]
fn battery_thresholds_are_inclusive_and_charging_never_hides_a_low_reading() {
    let row = row(DeviceCategory::Mouse, PowerSource::Battery);
    for (percent, charging, tone) in [
        (0, false, BatteryTone::Critical),
        (10, false, BatteryTone::Critical),
        (11, false, BatteryTone::Low),
        (20, false, BatteryTone::Low),
        (21, false, BatteryTone::Normal),
        (10, true, BatteryTone::Critical),
        (55, true, BatteryTone::Charging),
        (100, false, BatteryTone::Normal),
    ] {
        let telemetry = CardTelemetry {
            battery: Some(BatteryTelemetry { percent, charging }),
            ..Default::default()
        };
        assert_eq!(
            summary(&row, Some(&telemetry), None).unwrap().battery,
            Some(BatteryReadout {
                percent,
                charging,
                tone
            }),
        );
    }
    let invalid = CardTelemetry {
        battery: Some(BatteryTelemetry {
            percent: 101,
            charging: false,
        }),
        ..Default::default()
    };
    assert!(summary(&row, Some(&invalid), None).is_none());
    assert!(summary(&row, None, None).is_none());
}

#[test]
fn summaries_are_hidden_when_disabled_offline_or_not_authorized() {
    let telemetry = fixture();
    let mut device = row(DeviceCategory::DacAmp, PowerSource::WiredOnly);
    assert!(summary(&device, Some(&CardTelemetry::default()), None).is_none());
    device.installed = false;
    assert!(summary(&device, Some(&telemetry), None).is_none());
    device.installed = true;
    device.connected = false;
    assert!(summary(&device, Some(&telemetry), None).is_none());
    device.connected = true;
    device.control_permissions.read = false;
    assert!(summary(&device, Some(&telemetry), None).is_none());
    device.control_permissions.read = true;
    device.connected_count = 2;
    assert!(summary(&device, Some(&telemetry), None).is_none());

    for category in [DeviceCategory::Mouse, DeviceCategory::Keyboard] {
        let mut device = row(category, PowerSource::Battery);
        device.control_permissions.read = false;
        assert!(summary(&device, Some(&telemetry), None).is_none());
    }
}

#[test]
fn endpoint_totals_require_complete_evidence_for_the_current_online_count() {
    let known = |playback, capture| Observation::Known(EndpointCounts { playback, capture }.into());
    let mut device = row(DeviceCategory::AudioBox, PowerSource::WiredOnly);
    device.connected_count = 2;
    let mut telemetry = CardTelemetry::default();

    telemetry.observe_inspection(&endpoints([known(1, 0), known(3, 1)]));
    let grouped = summary(&device, Some(&telemetry), None).unwrap();
    assert_eq!(
        grouped.metrics,
        [Metric::number("播放", "4"), Metric::number("麦克风", "1")]
    );
    assert_eq!(grouped.detail, Some(CardDetail::Status("多台设备合计")));

    device.connected_count = 1;
    assert!(summary(&device, Some(&telemetry), None).is_none());
    device.connected_count = 2;
    telemetry.observe_inspection(&endpoints([
        known(1, 0),
        Observation::Unknown(Reason::IncompleteInventory),
    ]));
    assert!(summary(&device, Some(&telemetry), None).is_none());

    device.connected_count = 1;
    telemetry.observe_inspection(&endpoints([known(0, 0)]));
    let zero = summary(&device, Some(&telemetry), None).unwrap();
    assert_eq!(zero.detail, Some(CardDetail::Status("未找到播放或麦克风")));
}

#[test]
fn external_inspect_only_footer_prompts_direct_consent_instead_of_verified_enable() {
    let mut external = row(DeviceCategory::Keyboard, PowerSource::WiredOnly);
    external.content_sha256 = Some("a".repeat(64));
    external.installed = false;
    external.inspect_available = false;
    external.controls_available = false;
    external.direct_available.inspect = true;
    assert_eq!(
        super::super::uninstalled_footer_state(&external, false),
        ("已连接，可授权直通检查", "授权社区直通", false)
    );
    external.connected = false;
    assert_eq!(
        super::super::uninstalled_footer_state(&external, false),
        ("连接后可授权直通检查", "授权社区直通", true)
    );

    let mut bundled = row(DeviceCategory::Keyboard, PowerSource::WiredOnly);
    bundled.installed = false;
    bundled.controls_available = false;
    assert_eq!(
        super::super::uninstalled_footer_state(&bundled, false),
        ("已连接，可启用", "启用设备", false)
    );
}

#[test]
fn bundled_settings_prefer_exact_preset_matches_and_fall_back_to_inspected_firmware() {
    let mut telemetry = CardTelemetry::default();
    let version = FirmwareVersion::parse("0.10").unwrap();
    telemetry.observe_inspection(&Inspection {
        total: 1,
        observations: vec![ObservedState {
            capability: CapabilityId::DeviceFirmwareVersion,
            selector: None,
            result: Observation::Known(version.clone().into()),
        }],
    });
    let mut device = row(DeviceCategory::DacAmp, PowerSource::WiredOnly);
    device.control_permissions.read = false;
    assert_eq!(
        summary(&device, Some(&telemetry), None).unwrap().detail,
        Some(CardDetail::Metric(Metric::number("固件", "0.10")))
    );

    device.control_permissions.read = true;
    let original = EqCurve {
        bands: [EqBand {
            frequency_hz: 250,
            gain_cdb: 150,
            q_centi: 75,
        }; 10],
        preamp_db: -1,
    };
    let presets = [EqPreset {
        name: "匹配预设".into(),
        description: String::new(),
        group: PresetGroup::Custom,
        source: PresetSource::LocalCustom,
        curve: original.clone(),
    }];
    let with_setting = |curve| CardTelemetry::from_settings(&[Setting::Peq(curve)], &presets);
    telemetry.replace_settings(with_setting(original.clone()));
    assert_eq!(
        summary(&device, Some(&telemetry), None).unwrap().detail,
        Some(CardDetail::Metric(Metric::text("EQ", "匹配预设")))
    );
    let mut different_preamp = original;
    different_preamp.preamp_db = 0;
    telemetry.replace_settings(with_setting(different_preamp));
    assert_eq!(
        summary(&device, Some(&telemetry), None).unwrap().detail,
        Some(CardDetail::Metric(Metric::text("EQ", "已确认曲线")))
    );
    telemetry.replace_settings(CardTelemetry::default());
    assert_eq!(
        summary(&device, Some(&telemetry), None).unwrap().detail,
        Some(CardDetail::Metric(Metric::number("固件", "0.10")))
    );
}

#[test]
fn direct_hid_home_card_matches_exact_unique_bundled_or_custom_preset_and_isolates_index() {
    use rigpanel_platform::{
        ConnectionEpoch, Controls, CustomSettingKey, CustomValue, DirectAuthorizationEpoch,
        DirectSetting, GrantClass, HidTopologyEpoch,
    };

    let sample_curve = |top_hz: u16, gain_cdb: i16, q_centi: u16, preamp_db: i8| {
        let mut bands =
            [31, 62, 125, 250, 500, 1_000, 2_000, 4_000, 8_000, top_hz].map(|frequency_hz| {
                EqBand {
                    frequency_hz,
                    gain_cdb: 0,
                    q_centi: 100,
                }
            });
        bands[5].gain_cdb = gain_cdb;
        bands[5].q_centi = q_centi;
        EqCurve { bands, preamp_db }
    };

    let bundled_curve = sample_curve(16_000, 175, 100, -2);
    let custom_curve = sample_curve(16_000, -150, 140, 1);
    let bundled_preset = EqPreset {
        name: "包内合成".into(),
        description: String::new(),
        group: PresetGroup::Music,
        source: PresetSource::Plugin,
        curve: bundled_curve.clone(),
    };
    let custom_preset = EqPreset {
        name: "本机自建".into(),
        description: String::new(),
        group: PresetGroup::Custom,
        source: PresetSource::LocalCustom,
        curve: custom_curve.clone(),
    };

    let mut device = row(DeviceCategory::DacAmp, PowerSource::WiredOnly);
    device.installed = false;
    device.controls_available = false;
    device.control_permissions = ControlPermissions::default();
    device.content_sha256 = Some("d".repeat(64));
    device.eq_sample_rate_hz = Some(96_000);
    device.connection_epoch = Some(ConnectionEpoch::fixture(1));
    device.hid_topology = Some(HidTopologyEpoch::fixture([1, 1, 2, 1, 3, 1, 0, 0]));
    device.direct_available.settings = ControlPermissions {
        read: true,
        adjust: false,
        onboard: true,
    };
    device.direct_permissions.settings = device.direct_available.settings;
    device.direct_read_authorization = Some(DirectAuthorizationEpoch::fixture(1));
    device.direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));
    device.direct_settings = vec![DirectSetting {
        capability: CapabilityId::AudioPeq,
        write: Some(GrantClass::Onboard),
    }];

    let direct_controls = |readings: Vec<Setting>, preset_index: Option<i32>| {
        let mut controls = Controls::fixture(ControlPermissions::default(), readings, None)
            .with_fixture_direct(
                device.direct_permissions.settings,
                &[CapabilityId::AudioPeq],
            );
        if let Some(index) = preset_index {
            controls.custom_readings.push((
                CustomSettingKey {
                    plugin_id: device.plugin_id.clone(),
                    id: "peq_preset_index".into(),
                },
                Ok(CustomValue::Integer(index)),
            ));
        }
        controls
    };

    // Unique match with bundled preset + ignored peq_preset_index.
    let library = vec![bundled_preset.clone(), custom_preset.clone()];
    let controls = direct_controls(vec![Setting::Peq(bundled_curve.clone())], Some(7));
    let cache = CardTelemetry::from_controls(&device, &controls, Some(&library));
    assert_eq!(
        summary(&device, Some(&cache), None).unwrap().detail,
        Some(CardDetail::Metric(Metric::text("EQ", "包内合成")))
    );

    // Unique match with local custom preset.
    let controls_custom = direct_controls(vec![Setting::Peq(custom_curve.clone())], Some(0));
    let cache_custom = CardTelemetry::from_controls(&device, &controls_custom, Some(&library));
    assert_eq!(
        summary(&device, Some(&cache_custom), None).unwrap().detail,
        Some(CardDetail::Metric(Metric::text("EQ", "本机自建")))
    );

    // Any single field difference (preamp_db, frequency_hz, gain_cdb, q_centi) falls back to "已确认曲线".
    let mut diff_preamp = bundled_curve.clone();
    diff_preamp.preamp_db = 0;
    let mut diff_freq = bundled_curve.clone();
    diff_freq.bands[0].frequency_hz = 32;
    let mut diff_gain = bundled_curve.clone();
    diff_gain.bands[5].gain_cdb = 176;
    let mut diff_q = bundled_curve.clone();
    diff_q.bands[5].q_centi = 101;
    for variant in [diff_preamp, diff_freq, diff_gain, diff_q] {
        let controls = direct_controls(vec![Setting::Peq(variant)], Some(1));
        let cache = CardTelemetry::from_controls(&device, &controls, Some(&library));
        assert_eq!(
            summary(&device, Some(&cache), None).unwrap().detail,
            Some(CardDetail::Metric(Metric::text("EQ", "已确认曲线")))
        );
    }

    // LoadPresets race: controls arrives before presets -> initially "已确认曲线", then resolves via update_eq_presets.
    let mut race_cache = CardTelemetry::from_controls(&device, &controls, None);
    assert!(race_cache.has_confirmed_eq(&device));
    assert_eq!(
        summary(&device, Some(&race_cache), None).unwrap().detail,
        Some(CardDetail::Metric(Metric::text("EQ", "已确认曲线")))
    );
    assert!(race_cache.update_eq_presets(library.clone()));
    assert!(!race_cache.update_eq_presets(library.clone()));
    assert_eq!(
        summary(&device, Some(&race_cache), None).unwrap().detail,
        Some(CardDetail::Metric(Metric::text("EQ", "包内合成")))
    );

    // Duplicate across bundled + local custom, or same-source duplicates -> "已确认曲线".
    let duplicate_cross = vec![
        bundled_preset.clone(),
        EqPreset {
            name: "包内副本".into(),
            description: String::new(),
            group: PresetGroup::Custom,
            source: PresetSource::LocalCustom,
            curve: bundled_curve.clone(),
        },
    ];
    assert!(race_cache.update_eq_presets(duplicate_cross));
    assert_eq!(
        summary(&device, Some(&race_cache), None).unwrap().detail,
        Some(CardDetail::Metric(Metric::text("EQ", "已确认曲线")))
    );
    let duplicate_same_source = vec![
        bundled_preset.clone(),
        EqPreset {
            name: "同源重曲线".into(),
            group: PresetGroup::Game,
            ..bundled_preset.clone()
        },
    ];
    assert!(race_cache.update_eq_presets(duplicate_same_source));
    assert_eq!(
        summary(&device, Some(&race_cache), None).unwrap().detail,
        Some(CardDetail::Metric(Metric::text("EQ", "已确认曲线")))
    );

    // Dynamic recomputation on rename / delete restores unique match.
    assert!(race_cache.update_eq_presets(vec![EqPreset {
        name: "已改名包内".into(),
        ..bundled_preset
    }]));
    assert_eq!(
        summary(&device, Some(&race_cache), None).unwrap().detail,
        Some(CardDetail::Metric(Metric::text("EQ", "已改名包内")))
    );
    assert!(race_cache.update_eq_presets(vec![custom_preset]));
    assert_eq!(
        summary(&device, Some(&race_cache), None).unwrap().detail,
        Some(CardDetail::Metric(Metric::text("EQ", "已确认曲线")))
    );

    // Nyquist incompatible sample rate excludes matching even when curve equals preset.
    let mut strict_device = device.clone();
    strict_device.eq_sample_rate_hz = Some(24_000);
    let cache_24k = CardTelemetry::from_controls(&strict_device, &controls, Some(&library));
    assert_eq!(
        summary(&strict_device, Some(&cache_24k), None)
            .unwrap()
            .detail,
        Some(CardDetail::Metric(Metric::text("EQ", "已确认曲线")))
    );

    // Missing or errored AudioPeq hides EQ completely.
    let mut missing_peq = direct_controls(vec![Setting::DeviceVolume(42)], Some(3));
    missing_peq.readings.push((
        CapabilityId::AudioPeq,
        Err(rigpanel_platform::CapabilityError::TimedOut),
    ));
    let missing_cache = CardTelemetry::from_controls(&device, &missing_peq, Some(&library));
    assert!(!missing_cache.has_confirmed_eq(&device));
    let missing_summary = summary(&device, Some(&missing_cache), None).unwrap();
    assert_eq!(missing_summary.metrics, [Metric::number("音量", "42%")]);
    assert_eq!(missing_summary.detail, None);

    // Replacing package fingerprint clears old DirectHid curve and cached presets.
    let mut replaced = device;
    replaced.content_sha256 = Some("e".repeat(64));
    let mut retained = race_cache;
    retained.retain_for(&replaced, true);
    assert!(retained.is_empty());
    assert!(!retained.has_confirmed_eq(&replaced));
}

#[test]
fn compatibility_probe_is_not_a_fixed_firmware_inspection() {
    use rigpanel_platform::{ConnectionEpoch, Controls};

    let mut device = row(DeviceCategory::DacAmp, PowerSource::WiredOnly);
    device.connection_epoch = Some(ConnectionEpoch::fixture(1));
    let controls = Controls::fixture(
        device.control_permissions,
        vec![Setting::DeviceVolume(42)],
        Some(FirmwareVersion::parse("0.5").unwrap()),
    );

    let cache = CardTelemetry::from_controls(&device, &controls, Some(&[]));
    let visible = summary(&device, Some(&cache), None).unwrap();
    assert_eq!(visible.metrics, [Metric::number("音量", "42%")]);
    assert_eq!(visible.detail, None);
    assert!(cache.firmware_readback().is_none());
}

#[test]
fn direct_battery_only_card_shares_confirmed_readout_and_hides_when_cleared_or_wired() {
    use crate::panel::battery::Readout;
    use rigpanel_platform::DirectAuthorizationEpoch;

    let mut device = row(DeviceCategory::Mouse, PowerSource::Battery);
    device.installed = false;
    device.battery_available = false;
    device.control_permissions = ControlPermissions::default();
    device.content_sha256 = Some("a".repeat(64));
    device.direct_available.settings.read = true;
    device.direct_available.background_battery = true;
    device.direct_permissions.settings.read = true;
    device.direct_permissions.background_battery = true;
    device.direct_authorization = Some(DirectAuthorizationEpoch::fixture(1));

    let shared = Readout {
        device: device.name.clone(),
        percent: 62,
        charging: true,
    };
    let card = summary(&device, None, Some(&shared)).unwrap();
    assert!(card.metrics.is_empty());
    assert!(card.detail.is_none());
    assert_eq!(
        card.battery,
        Some(BatteryReadout {
            percent: 62,
            charging: true,
            tone: BatteryTone::Charging,
        })
    );

    // Clearing the shared readout removes the card battery immediately.
    assert!(summary(&device, None, None).is_none());

    // Ambiguous count or wired power never displays a battery badge.
    device.connected_count = 2;
    assert!(summary(&device, None, Some(&shared)).is_none());
    device.connected_count = 1;
    device.power_source = PowerSource::WiredOnly;
    assert!(summary(&device, None, Some(&shared)).is_none());
}
