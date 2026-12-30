use super::*;
use rigpanel_platform::{
    Connection, ConnectionEpoch, ControlPermissions, DirectAuthorizationEpoch, EqBand, EqCurve,
    HidTopologyEpoch, ObservedState, PresetGroup, PresetSource,
};

fn row(category: DeviceCategory, power_source: PowerSource) -> ModelRow {
    ModelRow {
        name: "Synthetic fixture".into(),
        vendor_id: 0xf103,
        product_id: 1,
        connection: Connection::Usb,
        category,
        power_source,
        package_image_declared: false,
        package_presets_declared: false,
        connected_count: 1,
        connection_epoch: Some(ConnectionEpoch::fixture(1)),
        hid_interface: Some(0),
        hid_topology: Some(HidTopologyEpoch::fixture([1, 1, 2, 1, 3, 1, 0, 0])),
        plugin_id: "fixture.device".into(),
        short_name: "Fixture".into(),
        inspect_capability: if category == DeviceCategory::AudioBox {
            CapabilityId::AudioEndpointInventory
        } else {
            CapabilityId::DeviceFirmwareVersion
        },
        content_sha256: Some("a".repeat(64)),
        declared_capabilities: Vec::new(),
        custom_settings: Vec::new(),
        connected: true,
        direct_permissions: rigpanel_platform::plugin_management::PluginPermissions {
            inspect: true,
            settings: ControlPermissions {
                read: true,
                adjust: true,
                onboard: false,
            },
            background_battery: false,
        },
        direct_authorization: Some(DirectAuthorizationEpoch::fixture(1)),
        direct_inspect_authorization: Some(DirectAuthorizationEpoch::fixture(1)),
        direct_read_authorization: Some(DirectAuthorizationEpoch::fixture(1)),
        direct_available: rigpanel_platform::plugin_management::PluginPermissions {
            inspect: true,
            settings: ControlPermissions {
                read: true,
                adjust: true,
                onboard: false,
            },
            background_battery: false,
        },
        direct_settings: Vec::new(),
        eq_sample_rate_hz: None,
        telemetry: rigpanel_platform::ModelTelemetryInfo::default(),
    }
}

fn fixture(device: &ModelRow) -> CardTelemetry {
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
    let mut telemetry = CardTelemetry::default();
    if let Some(evidence) = ReadEvidence::capture(device, Scope::Read) {
        telemetry.record_settings(evidence.clone(), &settings, Some(&presets));
        telemetry.record_mouse(
            evidence.clone(),
            MouseTelemetry {
                dpi: Some((1600, 1600)),
                report_rate_hz: Some(4000),
                profile: Some("竞技".into()),
            },
        );
        telemetry.record_keyboard(
            evidence,
            KeyboardTelemetry {
                actuation_hundredths_mm: Some(35),
                rapid_trigger: Some(false),
                profile: Some("日常".into()),
            },
        );
    }
    if let Some(evidence) = ReadEvidence::capture(device, Scope::Inspect) {
        telemetry.record_inspection(
            &endpoints([Observation::Known(
                EndpointCounts {
                    playback: 0,
                    capture: 2,
                }
                .into(),
            )]),
            evidence,
        );
    }
    telemetry.battery = Some(BatteryTelemetry {
        percent: 86,
        charging: false,
    });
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
    for (category, metrics, detail) in [
        (
            DeviceCategory::DacAmp,
            vec![("音量", "0%"), ("功放", "Class H"), ("增益", "高")],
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
            let device = row(category, power_source);
            let telemetry = fixture(&device);
            let summary = summary(&device, Some(&telemetry), None).unwrap();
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
    let mut device = row(DeviceCategory::DacAmp, PowerSource::WiredOnly);
    let telemetry = fixture(&device);
    assert!(summary(&device, Some(&CardTelemetry::default()), None).is_none());
    device.connected = false;
    assert!(summary(&device, Some(&telemetry), None).is_none());
    device.connected = true;
    device.direct_permissions.settings.read = false;
    device.direct_read_authorization = None;
    assert!(summary(&device, Some(&telemetry), None).is_none());
    device.direct_permissions.settings.read = true;
    device.direct_read_authorization = Some(DirectAuthorizationEpoch::fixture(1));
    device.connected_count = 2;
    assert!(summary(&device, Some(&telemetry), None).is_none());

    for category in [DeviceCategory::Mouse, DeviceCategory::Keyboard] {
        let mut device = row(category, PowerSource::Battery);
        let telemetry = fixture(&device);
        device.direct_permissions.settings.read = false;
        assert!(summary(&device, Some(&telemetry), None).is_none());
    }
}

#[test]
fn endpoint_totals_require_unique_evidence_for_the_current_online_device() {
    let known = |playback, capture| Observation::Known(EndpointCounts { playback, capture }.into());
    let mut device = row(DeviceCategory::AudioBox, PowerSource::WiredOnly);
    let evidence = ReadEvidence::capture(&device, Scope::Inspect).unwrap();
    let mut telemetry = CardTelemetry::default();

    telemetry.record_inspection(&endpoints([known(1, 3)]), evidence.clone());
    let single = summary(&device, Some(&telemetry), None).unwrap();
    assert_eq!(
        single.metrics,
        [Metric::number("播放", "1"), Metric::number("麦克风", "3")]
    );
    assert_eq!(single.detail, Some(CardDetail::Status("Windows 已识别")));

    device.connected_count = 2;
    assert!(summary(&device, Some(&telemetry), None).is_none());

    device.connected_count = 1;
    telemetry.record_inspection(&endpoints([known(0, 0)]), evidence);
    let zero = summary(&device, Some(&telemetry), None).unwrap();
    assert_eq!(zero.detail, Some(CardDetail::Status("未找到播放或麦克风")));
}

#[test]
fn external_inspect_only_footer_prompts_direct_consent_without_legacy_enable() {
    let mut external = row(DeviceCategory::Keyboard, PowerSource::WiredOnly);
    external.direct_permissions = Default::default();
    external.direct_authorization = None;
    external.direct_inspect_authorization = None;
    external.direct_read_authorization = None;
    external.direct_available.settings = Default::default();
    assert_eq!(
        super::super::uninstalled_footer_state(&external, false),
        ("已连接，授权后可检测状态", "允许操控设备", false)
    );
    external.connected = false;
    assert_eq!(
        super::super::uninstalled_footer_state(&external, false),
        ("连接后可授权检测状态", "允许操控设备", true)
    );
}

#[test]
fn direct_settings_prefer_exact_preset_matches_and_fall_back_to_inspected_firmware() {
    let mut device = row(DeviceCategory::DacAmp, PowerSource::WiredOnly);
    let mut telemetry = CardTelemetry::default();
    let version = FirmwareVersion::parse("0.10").unwrap();
    let inspect_evidence = ReadEvidence::capture(&device, Scope::Inspect).unwrap();
    telemetry.record_firmware(version, inspect_evidence);

    device.direct_permissions.settings.read = false;
    device.direct_read_authorization = None;
    assert_eq!(
        summary(&device, Some(&telemetry), None).unwrap().detail,
        Some(CardDetail::Metric(Metric::number("固件", "0.10")))
    );

    device.direct_permissions.settings.read = true;
    device.direct_read_authorization = Some(DirectAuthorizationEpoch::fixture(1));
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
    let read_evidence = ReadEvidence::capture(&device, Scope::Read).unwrap();
    telemetry.record_settings(
        read_evidence.clone(),
        &[Setting::Peq(original.clone())],
        Some(&presets),
    );
    let exact = summary(&device, Some(&telemetry), None).unwrap();
    assert_eq!(
        exact.detail,
        Some(CardDetail::Metric(Metric::text("EQ", "匹配预设")))
    );
    assert_eq!(exact.metrics, [Metric::number("固件", "0.10")]);

    let mut different_preamp = original;
    different_preamp.preamp_db = 0;
    telemetry.record_settings(
        read_evidence,
        &[Setting::Peq(different_preamp)],
        Some(&presets),
    );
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
        let mut controls = Controls::fixture(readings, None).with_fixture_direct(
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
    use rigpanel_platform::Controls;

    let device = row(DeviceCategory::DacAmp, PowerSource::WiredOnly);
    let controls = Controls::fixture(
        vec![Setting::DeviceVolume(42)],
        Some(FirmwareVersion::parse("0.5").unwrap()),
    )
    .with_fixture_direct(
        device.direct_permissions.settings,
        &[CapabilityId::AudioDeviceVolume],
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

#[test]
fn battery_visual_preserves_critical_and_low_warnings_while_charging() {
    use super::super::battery_visual;
    use gpui_kit::assets::IconName as AssetIcon;

    let critical_charging = battery_visual(BatteryReadout {
        percent: 8,
        charging: true,
        tone: BatteryTone::Critical,
    });
    assert_eq!(critical_charging.icon, AssetIcon::BatteryWarning);
    assert_eq!(critical_charging.visible_label, Some("电量过低 · 充电中"));

    let low_charging = battery_visual(BatteryReadout {
        percent: 18,
        charging: true,
        tone: BatteryTone::Low,
    });
    assert_eq!(low_charging.icon, AssetIcon::BatteryLow);
    assert_eq!(low_charging.visible_label, Some("低电量 · 充电中"));

    let normal_charging = battery_visual(BatteryReadout {
        percent: 65,
        charging: true,
        tone: BatteryTone::Charging,
    });
    assert_eq!(normal_charging.icon, AssetIcon::BatteryCharging);
    assert_eq!(normal_charging.visible_label, Some("充电中"));
}

#[test]
fn mouse_telemetry_extracts_active_dpi_polling_rate_and_profile_from_v4_controls() {
    use rigpanel_platform::{PatchSelector, Value};
    use std::collections::BTreeMap;

    let mut row = row(DeviceCategory::Mouse, PowerSource::Battery);
    row.connected = true;
    row.connected_count = 1;
    row.connection_epoch = Some(ConnectionEpoch::fixture(1));
    row.direct_permissions.settings.read = true;

    let mut controls = Controls::fixture(Vec::new(), None);
    controls.readings.push((
        CapabilityId::MousePollingRate,
        Ok(Setting::from_value(
            CapabilityId::MousePollingRate,
            &Value::Choice("4000".into()),
        )
        .unwrap()),
    ));
    controls.readings.push((
        CapabilityId::MouseDpiActive,
        Ok(Setting::from_value(CapabilityId::MouseDpiActive, &Value::Integer(2)).unwrap()),
    ));
    controls.readings.push((
        CapabilityId::DeviceActiveProfile,
        Ok(Setting::from_value(CapabilityId::DeviceActiveProfile, &Value::Integer(3)).unwrap()),
    ));
    let mut stage0 = BTreeMap::new();
    stage0.insert("x".into(), Value::Integer(800));
    stage0.insert("y".into(), Value::Integer(800));
    let mut stage1 = BTreeMap::new();
    stage1.insert("x".into(), Value::Integer(1600));
    stage1.insert("y".into(), Value::Integer(1600));
    controls.indexed_readings.push((
        CapabilityId::MouseDpiStage,
        PatchSelector::Stage { index: 0 },
        Ok(Setting::from_value(CapabilityId::MouseDpiStage, &Value::Record(stage0)).unwrap()),
    ));
    controls.indexed_readings.push((
        CapabilityId::MouseDpiStage,
        PatchSelector::Stage { index: 1 },
        Ok(Setting::from_value(CapabilityId::MouseDpiStage, &Value::Record(stage1)).unwrap()),
    ));

    let telemetry = CardTelemetry::from_controls(&row, &controls, None);
    let mouse = telemetry.mouse(&row).expect("valid read evidence");
    assert_eq!(mouse.dpi, Some((1600, 1600)));
    assert_eq!(mouse.report_rate_hz, Some(4000));
    assert_eq!(mouse.profile.as_deref(), Some("配置 3"));
}

#[test]
fn mouse_telemetry_enforces_read_evidence_shows_asymmetric_xy_and_never_fabricates_stage0() {
    use rigpanel_platform::{PatchSelector, Value};
    use std::collections::BTreeMap;

    let base_row = row(DeviceCategory::Mouse, PowerSource::Battery);
    let stage = |index: u16, x: i64, y: i64| {
        let mut fields = BTreeMap::new();
        fields.insert("x".into(), Value::Integer(x));
        fields.insert("y".into(), Value::Integer(y));
        (
            CapabilityId::MouseDpiStage,
            PatchSelector::Stage { index },
            Ok(Setting::from_value(CapabilityId::MouseDpiStage, &Value::Record(fields)).unwrap()),
        )
    };
    let make_controls = |active: Option<i64>, stages: Vec<_>| {
        let mut controls = Controls::fixture(Vec::new(), None);
        controls.readings.push((
            CapabilityId::MousePollingRate,
            Ok(Setting::from_value(
                CapabilityId::MousePollingRate,
                &Value::Choice("4000".into()),
            )
            .unwrap()),
        ));
        if let Some(stage_num) = active {
            controls.readings.push((
                CapabilityId::MouseDpiActive,
                Ok(
                    Setting::from_value(CapabilityId::MouseDpiActive, &Value::Integer(stage_num))
                        .unwrap(),
                ),
            ));
        }
        controls.indexed_readings = stages;
        controls
    };

    // Asymmetric X/Y must display both axes.
    let asym = CardTelemetry::from_controls(
        &base_row,
        &make_controls(Some(2), vec![stage(1, 1600, 1800)]),
        None,
    );
    let asym_summary = summary(&base_row, Some(&asym), None).unwrap();
    let asym_metrics: Vec<_> = asym_summary
        .metrics
        .iter()
        .map(|m| (m.label, m.value.as_str()))
        .collect();
    assert_eq!(
        asym_metrics,
        vec![("DPI", "1600 / 1800"), ("回报率", "4000 Hz")]
    );

    // Symmetric X/Y displays a single number.
    let sym = CardTelemetry::from_controls(
        &base_row,
        &make_controls(Some(2), vec![stage(1, 1600, 1600)]),
        None,
    );
    let sym_summary = summary(&base_row, Some(&sym), None).unwrap();
    assert_eq!(sym_summary.metrics[0].value, "1600");

    // Evidence invalidation under the same connection_epoch.
    for mutate in [
        (|r: &mut ModelRow| r.content_sha256 = Some("b".repeat(64))) as fn(&mut ModelRow),
        |r: &mut ModelRow| r.direct_read_authorization = Some(DirectAuthorizationEpoch::fixture(2)),
        |r: &mut ModelRow| {
            r.hid_topology = Some(HidTopologyEpoch::fixture([9, 9, 9, 9, 9, 9, 0, 0]))
        },
    ] {
        let mut changed = base_row.clone();
        mutate(&mut changed);
        assert!(summary(&changed, Some(&asym), None).is_none());
        let mut retained = asym.clone();
        retained.retain_for(&changed, true);
        assert!(retained.is_empty());
    }

    // Missing active stage or unmatched active stage must never fabricate stage 0.
    let no_active = CardTelemetry::from_controls(
        &base_row,
        &make_controls(None, vec![stage(0, 800, 800)]),
        None,
    );
    let no_active_summary = summary(&base_row, Some(&no_active), None).unwrap();
    assert!(no_active_summary.metrics.iter().all(|m| m.label != "DPI"));

    let mismatch_active = CardTelemetry::from_controls(
        &base_row,
        &make_controls(Some(3), vec![stage(0, 800, 800)]),
        None,
    );
    let mismatch_summary = summary(&base_row, Some(&mismatch_active), None).unwrap();
    assert!(mismatch_summary.metrics.iter().all(|m| m.label != "DPI"));
}

#[test]
fn card_battery_summary_applies_configured_low_threshold() {
    let device = row(DeviceCategory::Mouse, PowerSource::Battery);
    let telemetry = CardTelemetry {
        battery: Some(BatteryTelemetry {
            percent: 25,
            charging: true,
        }),
        ..Default::default()
    };
    assert_eq!(
        summary_with_threshold(&device, Some(&telemetry), None, 30)
            .unwrap()
            .battery
            .unwrap()
            .tone,
        BatteryTone::Low
    );
    assert_eq!(
        summary_with_threshold(&device, Some(&telemetry), None, 20)
            .unwrap()
            .battery
            .unwrap()
            .tone,
        BatteryTone::Charging
    );
}
