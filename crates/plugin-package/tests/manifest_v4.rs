use rigpanel_plugin_api::{
    CanonicalPatch, CapabilityError, CapabilityId, Connection, ExternalMatch, HidCollectionRole,
    MACRO_IR_VERSION, MacroHidAction, MacroTriggerMode, OnboardMacroIr, PatchSelector,
    ReadbackRule, TriggerBindingValue, Value,
};
#[cfg(feature = "image-preflight")]
use rigpanel_plugin_package::loader::ResourcePreflightError;
use rigpanel_plugin_package::loader::{LoadError, PackageFormat, PackageIndex, parse};
use std::collections::BTreeMap;
use std::io::{Cursor, Write};
#[cfg(feature = "image-preflight")]
use std::time::{Duration, Instant};
use zip::{ZipWriter, write::SimpleFileOptions};

const PNG: &str = concat!(
    "89504e470d0a1a0a0000000d4948445200000002000000030806000000b9eade81",
    "0000001549444154789c63940eb9b58f818181810944a0300030e0020d18ba0a7a",
    "0000000049454e44ae426082",
);
#[cfg(feature = "image-preflight")]
const DAMAGED_PNG: &str = concat!(
    "89504e470d0a1a0a0000000d4948445200000002000000030806000000b9eade81",
    "0000000549444154789c07000100f08ac8",
    "0000000049454e44ae426082",
);

fn hex_bytes(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|index| u8::from_str_radix(&hex[index..index + 2], 16).unwrap())
        .collect()
}

fn single_file(manifest: &str) -> Vec<u8> {
    format!("--[[rigpanel\n{manifest}\n]]\nreturn {{ read = function() return nil end }}\n")
        .into_bytes()
}

fn zip_package(manifest: &str, assets: &[(&str, Vec<u8>)]) -> Vec<u8> {
    let mut cursor = Cursor::new(Vec::new());
    {
        let mut writer = ZipWriter::new(&mut cursor);
        let options =
            SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
        writer.start_file("manifest.toml", options).unwrap();
        writer.write_all(manifest.as_bytes()).unwrap();
        writer.start_file("plugin.luau", options).unwrap();
        writer
            .write_all(b"return { read = function() return nil end }\n")
            .unwrap();
        for (path, bytes) in assets {
            writer.start_file(*path, options).unwrap();
            writer.write_all(bytes).unwrap();
        }
        writer.finish().unwrap();
    }
    cursor.into_inner()
}

const ATK_DUAL_MODE_V4: &str = r#"
schema_version = 4
version = "0.1.0"
grant_version = 1
plugin_id = "atk.f1-extreme-2"
device = "ATK F1 EXTREME 2.0"
short_name = "F1 Extreme 2.0"
category = "mouse"
power_source = "battery"

[[matches]]
vid = 0x373B
pid = 0x11D8
connection = "wireless_24g"
role = "receiver"
sub_device_probe = true
control_report_id = 0x08

[[matches]]
vid = 0x373B
pid = 0x11E3
connection = "usb"
role = "direct"

[[hid_collections]]
alias = "control"
role = "control"
interface = 1
usage_page = 0xFF02
usage = 0x0002
input_bytes = 17
output_bytes = 17
input_report_id = 0x08
output_report_id = 0x08

[input_surface]
views = [
  { id = "top", image = "assets/preview-top.png" },
]
triggers = [
  { input = "mouse_left", label = "左键", remappable = true, source = "standard_hid", view = "top", hotspot_polygon = [[0.2, 0.1], [0.45, 0.1], [0.45, 0.35], [0.2, 0.35]] },
  { input = "mouse_back", label = "后退", remappable = false, source = "standard_hid" },
]

[onboard_macro]
supported_ops = ["key_down", "key_up", "mouse_down", "mouse_up", "delay"]
supported_triggers = ["hold_repeat", "toggle_repeat", "toggle_any_key", "repeat_count"]
max_slots = 12
max_events_per_slot = 70
delay_granularity_ms = 1
max_delay_ms = 65535
readback = "normalized"

[[capabilities]]
id = "device.firmware_version"
type = "firmware_version"
access = "read"
readback = "exact"

[[capabilities]]
id = "mouse.dpi.stage"
type = "dpi_stage"
selector = "stage"
access = ["read", "onboard"]
readback = "exact"

[[capabilities]]
id = "mouse.remap"
type = "trigger_binding"
selector = "trigger"
access = ["read", "onboard"]
readback = "exact"

[[capabilities]]
id = "macro.onboard"
type = "onboard_macro"
selector = "macro_slot"
access = ["read", "onboard"]
readback = "normalized"
"#;

#[test]
fn external_match_default_serializes_identically_to_legacy_schema() {
    let legacy = ExternalMatch::new(0x3302, 0x4322, Connection::UsbTypeC);
    let json = serde_json::to_string(&legacy).unwrap();
    assert_eq!(
        json,
        r#"{"vid":13058,"pid":17186,"connection":"usb_type_c"}"#
    );
}

#[test]
fn dual_mode_atk_v4_parses_indexes_both_pids_and_validates_selectors() {
    let pkg = parse(
        PackageFormat::Zip,
        &zip_package(
            ATK_DUAL_MODE_V4,
            &[("assets/preview-top.png", hex_bytes(PNG))],
        ),
    )
    .unwrap();
    assert_eq!(pkg.manifest().schema_version, 4);
    assert_eq!(pkg.manifest().all_matches().len(), 2);
    assert!(pkg.manifest().hid_collection("control").is_some());

    let index = PackageIndex::from_packages(vec![pkg]);
    assert_eq!(
        index.external_models(),
        vec![(0x373B, 0x11D8), (0x373B, 0x11E3)]
    );

    let manifest = index.find("atk.f1-extreme-2").unwrap().manifest();
    let mut dpi = BTreeMap::new();
    dpi.insert("x".into(), Value::Integer(800));
    dpi.insert("y".into(), Value::Integer(800));
    assert_eq!(
        manifest.validate_patch(&CanonicalPatch {
            capability: CapabilityId::MouseDpiStage,
            selector: Some(PatchSelector::Stage { index: 0 }),
            value: Value::Record(dpi.clone()),
        }),
        Ok(())
    );
    assert_eq!(
        manifest.validate_patch(&CanonicalPatch {
            capability: CapabilityId::MouseDpiStage,
            selector: None,
            value: Value::Record(dpi),
        }),
        Err(CapabilityError::ConstraintViolation)
    );
    assert_eq!(
        manifest.validate_patch(&CanonicalPatch {
            capability: CapabilityId::MouseRemap,
            selector: Some(PatchSelector::Trigger {
                input: "mouse_left".parse().unwrap(),
                profile: None,
                layer: None,
            }),
            value: Value::TriggerBinding(TriggerBindingValue::Passthrough),
        }),
        Ok(())
    );
    // Non-remappable trigger must be rejected.
    assert_eq!(
        manifest.validate_patch(&CanonicalPatch {
            capability: CapabilityId::MouseRemap,
            selector: Some(PatchSelector::Trigger {
                input: "mouse_back".parse().unwrap(),
                profile: None,
                layer: None,
            }),
            value: Value::TriggerBinding(TriggerBindingValue::Passthrough),
        }),
        Err(CapabilityError::ConstraintViolation)
    );

    let macro_ir = OnboardMacroIr {
        ir_version: MACRO_IR_VERSION,
        trigger_mode: MacroTriggerMode::RepeatCount,
        repeat_interval_ms: None,
        repeat_count: Some(2),
        events: vec![
            MacroHidAction::KeyDown {
                input: "KeyW".parse().unwrap(),
            },
            MacroHidAction::Delay { ms: 10 },
            MacroHidAction::KeyUp {
                input: "KeyW".parse().unwrap(),
            },
        ],
    };
    assert_eq!(
        manifest.validate_patch(&CanonicalPatch {
            capability: CapabilityId::MacroOnboard,
            selector: Some(PatchSelector::MacroSlot {
                slot: 11,
                profile: Some(0),
            }),
            value: Value::OnboardMacro(macro_ir.clone()),
        }),
        Ok(())
    );
    assert_eq!(
        manifest.validate_patch(&CanonicalPatch {
            capability: CapabilityId::MacroOnboard,
            selector: Some(PatchSelector::MacroSlot {
                slot: 12,
                profile: None,
            }),
            value: Value::OnboardMacro(macro_ir),
        }),
        Err(CapabilityError::ConstraintViolation)
    );
}

#[test]
fn charging_s_twin_collections_and_tx75_asymmetric_event_push_disambiguate() {
    let charging_s = r#"
schema_version = 4
version = "0.1.0"
grant_version = 1
plugin_id = "atk.charging-s"
device = "ATK Charging-S"
short_name = "Charging-S"
category = "mouse"
power_source = "battery"

[match]
vid = 0x373B
pid = 0x1342
connection = "wireless_24g"
role = "receiver"
sub_device_probe = true

[[hid_collections]]
alias = "control"
role = "control"
interface = 1
usage_page = 0xFF02
usage = 0x0002
input_bytes = 17
output_bytes = 17
input_report_id = 0x08
output_report_id = 0x08

[[hid_collections]]
alias = "lcd"
role = "auxiliary"
interface = 1
usage_page = 0xFF02
usage = 0x0002
input_bytes = 42
output_bytes = 42
input_report_id = 0x0D
output_report_id = 0x0D

[[capabilities]]
id = "power.battery"
type = "battery_status"
access = "read"
readback = "exact"
"#;
    let pkg = parse(PackageFormat::SingleFile, &single_file(charging_s)).unwrap();
    assert_eq!(pkg.manifest().hid_collections.len(), 2);
    assert_eq!(
        pkg.manifest()
            .hid_collection("control")
            .unwrap()
            .input_report_id,
        0x08
    );
    assert_eq!(
        pkg.manifest()
            .hid_collection("lcd")
            .unwrap()
            .input_report_id,
        0x0D
    );

    let tx75 = r#"
schema_version = 4
version = "0.1.0"
grant_version = 1
plugin_id = "asus.tx75-analog"
device = "ASUS TX75 Analog"
short_name = "TX75"
category = "keyboard"
power_source = "battery"

[match]
vid = 0x0B05
pid = 0x1D6A
connection = "wireless_24g"
control_report_id = 2

[[hid_collections]]
alias = "control"
role = "control"
interface = 2
usage_page = 0xFF00
usage = 0x0001
input_bytes = 64
output_bytes = 65
input_report_id = 2
output_report_id = 2

[[hid_collections]]
alias = "events"
role = "event_push"
interface = 3
usage_page = 0xFFC0
usage = 0x0001
input_bytes = 21
input_report_id = 4

[[capabilities]]
id = "keyboard.actuation"
type = "integer"
unit = "micrometer"
min = 100
max = 3400
step = 10
access = ["read", "onboard"]
readback = "exact"
"#;
    let pkg = parse(PackageFormat::SingleFile, &single_file(tx75)).unwrap();
    assert_eq!(pkg.manifest().hid.input_bytes, 64);
    assert_eq!(pkg.manifest().hid.output_bytes, 65);
    assert_eq!(
        pkg.manifest().hid_collection("events").unwrap().role,
        HidCollectionRole::EventPush
    );
}

#[test]
fn v4_rejects_os_exclusive_mouse_and_keyboard_tlcs_and_legacy_rejects_v4_fields() {
    for (usage_page, usage) in [(0x0001, 0x0002), (0x0001, 0x0006)] {
        let bad = format!(
            r#"
schema_version = 4
version = "0.1.0"
grant_version = 1
plugin_id = "bad.tlc"
device = "Bad TLC"
short_name = "Bad"
category = "mouse"
power_source = "wired_only"

[match]
vid = 0x373B
pid = 0x11E3
connection = "usb"

[[hid_collections]]
alias = "control"
role = "control"
interface = 0
usage_page = {usage_page}
usage = {usage}
input_bytes = 8
output_bytes = 2

[[capabilities]]
id = "device.firmware_version"
type = "firmware_version"
access = "read"
readback = "exact"
"#
        );
        assert_eq!(
            parse(PackageFormat::SingleFile, &single_file(&bad)).unwrap_err(),
            LoadError::InvalidManifest
        );
    }

    let v3_with_v4_conn = r#"
schema_version = 3
version = "1.0.0"
grant_version = 1
plugin_id = "legacy.bad"
device = "Legacy"
short_name = "Legacy"
category = "mouse"
power_source = "wired_only"

[match]
vid = 0x373B
pid = 0x11D8
connection = "wireless_24g"

[hid]
interface = 1
usage_page = 0xFF02
usage = 0x0002
input_bytes = 17
output_bytes = 17
input_report_id = 0x08
output_report_id = 0x08

[[capabilities]]
id = "device.firmware_version"
type = "firmware_version"
access = "read"
readback = "exact"
"#;
    assert_eq!(
        parse(PackageFormat::SingleFile, &single_file(v3_with_v4_conn)).unwrap_err(),
        LoadError::InvalidManifest
    );

    let v3_with_normalized = r#"
schema_version = 3
version = "1.0.0"
grant_version = 1
plugin_id = "legacy.norm"
device = "Legacy"
short_name = "Legacy"
category = "mouse"
power_source = "wired_only"

[match]
vid = 0x373B
pid = 0x11D8
connection = "usb"

[hid]
interface = 1
usage_page = 0xFF02
usage = 0x0002
input_bytes = 17
output_bytes = 17
input_report_id = 0x08
output_report_id = 0x08

[[settings]]
id = "mode"
label = "Mode"
group = "General"
type = "bool"
access = "adjust"
readback = "normalized"
"#;
    assert_eq!(
        parse(PackageFormat::SingleFile, &single_file(v3_with_normalized)).unwrap_err(),
        LoadError::InvalidManifest
    );
}

#[test]
fn v4_enforces_exact_64_settings_16_groups_and_32_choices_boundaries() {
    fn build_settings(count: usize, groups: usize, choices: usize) -> String {
        let mut out = String::from(
            r#"
schema_version = 4
version = "1.0.0"
grant_version = 1
plugin_id = "test.limits"
device = "Limits"
short_name = "Limits"
category = "mouse"
power_source = "wired_only"

[match]
vid = 0x1234
pid = 0x5678
connection = "usb"

[hid]
interface = 1
usage_page = 0xFF02
usage = 0x0002
input_bytes = 17
output_bytes = 17
input_report_id = 0x08
output_report_id = 0x08
"#,
        );
        for index in 0..count {
            let group = index % groups;
            out.push_str(&format!(
                "\n[[settings]]\nid = \"s{index}\"\nlabel = \"Setting {index}\"\ngroup = \"Group {group}\"\n"
            ));
            if index == 0 {
                let values: Vec<String> = (0..choices)
                    .map(|c| format!("{{ id = \"v{c}\", label = \"Val {c}\" }}"))
                    .collect();
                out.push_str(&format!(
                    "type = \"choice\"\nvalues = [{}]\naccess = \"adjust\"\nreadback = \"exact\"\n",
                    values.join(", ")
                ));
            } else {
                out.push_str("type = \"bool\"\naccess = \"read\"\nreadback = \"exact\"\n");
            }
        }
        out
    }

    let ok = parse(
        PackageFormat::SingleFile,
        &single_file(&build_settings(64, 16, 32)),
    )
    .unwrap();
    assert_eq!(ok.manifest().settings.len(), 64);
    assert_eq!(ok.manifest().settings[0].readback(), ReadbackRule::Exact);

    assert_eq!(
        parse(
            PackageFormat::SingleFile,
            &single_file(&build_settings(65, 16, 4))
        )
        .unwrap_err(),
        LoadError::InvalidManifest
    );
    assert_eq!(
        parse(
            PackageFormat::SingleFile,
            &single_file(&build_settings(17, 17, 4))
        )
        .unwrap_err(),
        LoadError::InvalidManifest
    );
    assert_eq!(
        parse(
            PackageFormat::SingleFile,
            &single_file(&build_settings(1, 1, 33))
        )
        .unwrap_err(),
        LoadError::InvalidManifest
    );
}

#[test]
fn v4_rejects_relaxed_readback_on_custom_and_scalar_capabilities_and_allows_choice_physical_caps() {
    let custom_normalized = r#"
schema_version = 4
version = "1.0.0"
grant_version = 1
plugin_id = "bad.custom-norm"
device = "Bad"
short_name = "Bad"
category = "mouse"
power_source = "wired_only"

[match]
vid = 0x373B
pid = 0x11E3
connection = "usb"

[hid]
interface = 1
usage_page = 0xFF02
usage = 0x0002
input_bytes = 17
output_bytes = 17
input_report_id = 0x08
output_report_id = 0x08

[[settings]]
id = "mode"
label = "Mode"
group = "General"
type = "bool"
access = "adjust"
readback = "normalized"
"#;
    assert_eq!(
        parse(PackageFormat::SingleFile, &single_file(custom_normalized)).unwrap_err(),
        LoadError::InvalidManifest
    );

    let custom_slot_digest = custom_normalized.replace("normalized", "slot_digest");
    assert_eq!(
        parse(PackageFormat::SingleFile, &single_file(&custom_slot_digest)).unwrap_err(),
        LoadError::InvalidManifest
    );

    let scalar_normalized = r#"
schema_version = 4
version = "1.0.0"
grant_version = 1
plugin_id = "bad.scalar-norm"
device = "Bad"
short_name = "Bad"
category = "mouse"
power_source = "wired_only"

[match]
vid = 0x373B
pid = 0x11E3
connection = "usb"

[hid]
interface = 1
usage_page = 0xFF02
usage = 0x0002
input_bytes = 17
output_bytes = 17
input_report_id = 0x08
output_report_id = 0x08

[[capabilities]]
id = "mouse.polling_rate"
type = "choice"
values = ["125", "250", "500", "1000", "2000", "4000", "8000"]
access = ["read", "onboard"]
readback = "normalized"
"#;
    assert_eq!(
        parse(PackageFormat::SingleFile, &single_file(scalar_normalized)).unwrap_err(),
        LoadError::InvalidManifest
    );

    let valid_choice_rates =
        scalar_normalized.replace(r#"readback = "normalized""#, r#"readback = "exact""#);
    assert!(parse(PackageFormat::SingleFile, &single_file(&valid_choice_rates)).is_ok());

    let out_of_range_choice = valid_choice_rates.replace(r#""8000""#, r#""16000""#);
    assert_eq!(
        parse(
            PackageFormat::SingleFile,
            &single_file(&out_of_range_choice)
        )
        .unwrap_err(),
        LoadError::InvalidManifest
    );

    let remap_normalized = r#"
schema_version = 4
version = "1.0.0"
grant_version = 1
plugin_id = "bad.remap-norm"
device = "Bad"
short_name = "Bad"
category = "mouse"
power_source = "wired_only"

[match]
vid = 0x373B
pid = 0x11E3
connection = "usb"

[hid]
interface = 1
usage_page = 0xFF02
usage = 0x0002
input_bytes = 17
output_bytes = 17
input_report_id = 0x08
output_report_id = 0x08

[input_surface]
triggers = [
  { input = "mouse_back", label = "后退", remappable = true, source = "standard_hid" },
]

[[capabilities]]
id = "mouse.remap"
type = "trigger_binding"
selector = "trigger"
access = ["read", "onboard"]
readback = "normalized"
"#;
    assert_eq!(
        parse(PackageFormat::SingleFile, &single_file(remap_normalized)).unwrap_err(),
        LoadError::InvalidManifest
    );
}

#[test]
fn package_index_external_models_excludes_ble_matches() {
    let manifest = r#"
schema_version = 4
version = "1.0.0"
grant_version = 1
plugin_id = "test.trimode"
device = "Tri-Mode Mouse"
short_name = "Tri-Mode"
category = "mouse"
power_source = "battery"

[[matches]]
vid = 0x373B
pid = 0x11D8
connection = "wireless_24g"
role = "receiver"

[[matches]]
vid = 0x373B
pid = 0x11E3
connection = "usb"

[[matches]]
vid = 0x373B
pid = 0x11FF
connection = "ble"

[hid]
interface = 1
usage_page = 0xFF02
usage = 0x0002
input_bytes = 17
output_bytes = 17
input_report_id = 0x08
output_report_id = 0x08

[[capabilities]]
id = "device.firmware_version"
type = "firmware_version"
access = "read"
readback = "exact"
"#;
    let pkg = parse(PackageFormat::SingleFile, &single_file(manifest)).unwrap();
    let index = PackageIndex::from_packages(vec![pkg]);
    assert_eq!(
        index.external_models(),
        vec![(0x373B, 0x11D8), (0x373B, 0x11E3)]
    );
}

#[cfg(feature = "image-preflight")]
#[test]
fn v4_zip_preflights_input_surface_view_images() {
    let valid_zip = zip_package(
        ATK_DUAL_MODE_V4,
        &[("assets/preview-top.png", hex_bytes(PNG))],
    );
    let pkg = parse(PackageFormat::Zip, &valid_zip).unwrap();
    assert!(
        pkg.preflight_resources(Instant::now() + Duration::from_secs(5))
            .is_ok()
    );

    let missing_img_zip = zip_package(ATK_DUAL_MODE_V4, &[]);
    assert_eq!(
        parse(PackageFormat::Zip, &missing_img_zip).unwrap_err(),
        LoadError::MissingResource
    );

    let corrupt_img_zip = zip_package(
        ATK_DUAL_MODE_V4,
        &[("assets/preview-top.png", hex_bytes(DAMAGED_PNG))],
    );
    let corrupt_pkg = parse(PackageFormat::Zip, &corrupt_img_zip).unwrap();
    assert_eq!(
        corrupt_pkg.preflight_resources(Instant::now() + Duration::from_secs(5)),
        Err(ResourcePreflightError::ImageDecode)
    );
}

#[test]
fn v3_readonly_capability_rejects_normalized_readback() {
    let manifest = r#"
schema_version = 3
version = "0.1.0"
grant_version = 1
plugin_id = "fixture.v3-normalized"
device = "Synthetic V3"
short_name = "Synthetic"
category = "dac_amp"
power_source = "bus"

[match]
vid = 0xF102
pid = 0xAA03
connection = "usb_type_c"

[hid]
interface = 0
usage_page = 0xFF01
usage = 1
input_bytes = 64
output_bytes = 64
input_report_id = 1
output_report_id = 1

[[capabilities]]
id = "device.firmware_version"
type = "firmware_version"
access = "read"
readback = "normalized"
"#;
    assert_eq!(
        parse(PackageFormat::SingleFile, &single_file(manifest)).unwrap_err(),
        LoadError::InvalidManifest
    );
}

#[test]
fn v3_custom_setting_rejects_v4_units() {
    for unit in [
        "hertz",
        "millisecond",
        "second",
        "degree",
        "dpi",
        "micrometer",
    ] {
        for (schema_version, expect_ok) in [(3, false), (4, true)] {
            let manifest = format!(
                r#"
schema_version = {schema_version}
version = "0.1.0"
grant_version = 1
plugin_id = "test.unit-{unit}-v{schema_version}"
device = "Synthetic Unit Device"
short_name = "UnitDev"
category = "mouse"
power_source = "wired_only"

[match]
vid = 0x1234
pid = 0x5678
connection = "usb"

[hid]
interface = 0
usage_page = 0xFF00
usage = 1
input_bytes = 64
output_bytes = 64
input_report_id = 1
output_report_id = 1

[[settings]]
id = "custom_value"
label = "Custom"
group = "General"
type = "integer"
unit = "{unit}"
min = 1
max = 100
step = 1
access = "adjust"
readback = "exact"
"#
            );
            let result = parse(PackageFormat::SingleFile, &single_file(&manifest));
            if expect_ok {
                assert!(
                    result.is_ok(),
                    "v4 should accept custom setting unit {unit}: {result:?}"
                );
            } else {
                assert_eq!(
                    result.unwrap_err(),
                    LoadError::InvalidManifest,
                    "v3 must reject custom setting unit {unit}"
                );
            }
        }
    }
}

#[test]
fn v4_named_hid_collection_multi_report_ids_disambiguation_and_rejections() {
    let base = |collections: &str| {
        format!(
            r#"
schema_version = 4
version = "0.1.0"
grant_version = 1
plugin_id = "test.multi-id"
device = "Synthetic Multi ID"
short_name = "MultiID"
category = "mouse"
power_source = "wired_only"

[match]
vid = 0x373B
pid = 0x11E3
connection = "usb"

{collections}

[[capabilities]]
id = "device.firmware_version"
type = "firmware_version"
access = "read"
readback = "exact"
"#
        )
    };

    let control = r#"
[[hid_collections]]
alias = "control"
role = "control"
interface = 1
usage_page = 0xFF02
usage = 0x0002
input_bytes = 17
output_bytes = 17
input_report_id = 0x08
output_report_id = 0x08
"#;

    // Multi-ID [0x06, 0x07] on auxiliary collection accepted.
    let valid_multi = base(&format!(
        r#"{control}
[[hid_collections]]
alias = "aux"
role = "auxiliary"
interface = 1
usage_page = 0xFF02
usage = 0x0002
input_bytes = 64
output_bytes = 64
input_report_ids = [0x06, 0x07]
output_report_ids = [0x06, 0x07]
feature_bytes = 32
feature_report_ids = [0x09, 0x0A]
"#
    ));
    let pkg = parse(PackageFormat::SingleFile, &single_file(&valid_multi)).unwrap();
    let aux = pkg.manifest().hid_collection("aux").unwrap();
    assert_eq!(aux.input_report_id, 0x06);
    assert_eq!(aux.input_report_ids, vec![0x06, 0x07]);
    assert_eq!(aux.effective_input_report_ids(), vec![0x06, 0x07]);
    assert_eq!(aux.effective_feature_report_ids(), vec![0x09, 0x0A]);
    assert!(aux.to_hid_collection_spec().is_none());

    // feature_bytes disambiguates otherwise identical auxiliary collections.
    let feature_disambig = base(&format!(
        r#"{control}
[[hid_collections]]
alias = "feat_a"
role = "auxiliary"
interface = 2
usage_page = 0xFF03
usage = 0x0001
feature_bytes = 32
feature_report_id = 0x05

[[hid_collections]]
alias = "feat_b"
role = "auxiliary"
interface = 2
usage_page = 0xFF03
usage = 0x0001
feature_bytes = 64
feature_report_id = 0x05
"#
    ));
    assert!(parse(PackageFormat::SingleFile, &single_file(&feature_disambig)).is_ok());

    let too_many_ids = (1..=33)
        .map(|id| id.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let invalid_cases = [
        // Primary control collection with multiple input IDs cannot map to HidCollectionSpec.
        (
            "control multi-id",
            base(
                r#"
[[hid_collections]]
alias = "control"
role = "control"
interface = 1
usage_page = 0xFF02
usage = 0x0002
input_bytes = 17
output_bytes = 17
input_report_ids = [0x06, 0x07]
output_report_id = 0x08
"#,
            ),
        ),
        // Duplicate IDs within array.
        (
            "duplicate in array",
            base(&format!(
                r#"{control}
[[hid_collections]]
alias = "aux"
role = "auxiliary"
interface = 1
usage_page = 0xFF03
usage = 0x0001
input_bytes = 16
input_report_ids = [0x06, 0x06]
"#
            )),
        ),
        // Duplicate sets across collections regardless of order.
        (
            "duplicate reordered sets",
            base(&format!(
                r#"{control}
[[hid_collections]]
alias = "aux_a"
role = "auxiliary"
interface = 1
usage_page = 0xFF03
usage = 0x0001
input_bytes = 16
input_report_ids = [0x06, 0x07]

[[hid_collections]]
alias = "aux_b"
role = "auxiliary"
interface = 1
usage_page = 0xFF03
usage = 0x0001
input_bytes = 16
input_report_ids = [0x07, 0x06]
"#
            )),
        ),
        // Singular + plural conflict in the same direction (including singular = 0).
        (
            "singular and plural conflict",
            base(&format!(
                r#"{control}
[[hid_collections]]
alias = "aux"
role = "auxiliary"
interface = 1
usage_page = 0xFF03
usage = 0x0001
input_bytes = 16
input_report_id = 0
input_report_ids = [0x06, 0x07]
"#
            )),
        ),
        // Cannot mix unnumbered 0x00 with numbered IDs.
        (
            "mix zero with numbered",
            base(&format!(
                r#"{control}
[[hid_collections]]
alias = "aux"
role = "auxiliary"
interface = 1
usage_page = 0xFF03
usage = 0x0001
input_bytes = 16
input_report_ids = [0x00, 0x06]
"#
            )),
        ),
        // Zero bytes with non-zero singular ID.
        (
            "zero feature_bytes with nonzero id",
            base(&format!(
                r#"{control}
[[hid_collections]]
alias = "aux"
role = "auxiliary"
interface = 1
usage_page = 0xFF03
usage = 0x0001
input_bytes = 16
feature_bytes = 0
feature_report_id = 0x01
"#
            )),
        ),
        // Zero bytes with non-empty plural array.
        (
            "zero feature_bytes with plural array",
            base(&format!(
                r#"{control}
[[hid_collections]]
alias = "aux"
role = "auxiliary"
interface = 1
usage_page = 0xFF03
usage = 0x0001
input_bytes = 16
feature_bytes = 0
feature_report_ids = [0x00]
"#
            )),
        ),
        // Exceeds MAX_COLLECTION_REPORT_IDS (32).
        (
            "too many report ids",
            base(&format!(
                r#"{control}
[[hid_collections]]
alias = "aux"
role = "auxiliary"
interface = 1
usage_page = 0xFF03
usage = 0x0001
input_bytes = 16
input_report_ids = [{too_many_ids}]
"#
            )),
        ),
    ];

    for (label, manifest) in invalid_cases {
        assert_eq!(
            parse(PackageFormat::SingleFile, &single_file(&manifest)).unwrap_err(),
            LoadError::InvalidManifest,
            "expected rejection for {label}"
        );
    }
}
