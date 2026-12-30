//! Manifest v4 sandboxed hooks:
//! - `plugin.on_report(ctx, report)`: pure single-transaction decoder producing
//!   typed telemetry or declared `CanonicalInputId` vendor-input events.
//! - `plugin.sub_device_probe(hid, ctx)`: read-only receiver sub-device discovery
//!   validated through `LogicalDeviceId::validate`.

use crate::runtime::{self, HidCall, Runtime};
use crate::transport::{HidPhase, HidTransport};
use mlua::{Table, Value as LuaValue};
use rigpanel_plugin_api::{
    BatteryReading, CanonicalInputId, CapabilityError, CapabilityId, Connection, HidCollectionRole,
    LogicalDeviceId, MAX_PUSH_EVENTS_PER_REPORT, MAX_SUB_DEVICES_PER_PROBE, MatchRole,
    PeripheralPushPayload, SettingKey, SubDeviceDescriptor, TelemetryEvent, UsbId,
    validate_sub_device_list,
};
use rigpanel_plugin_package::loader::Package;
use std::time::Instant;

const FIRMWARE_KEY: SettingKey = SettingKey::Standard(CapabilityId::DeviceFirmwareVersion);

/// Metadata passed to `plugin.on_report(ctx, report)`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReportContext {
    pub alias: String,
    pub usb: UsbId,
    pub subdevice_slot: u16,
}

/// Invoke `plugin.on_report(ctx, report)` inside a brand-new sandboxed Luau VM
/// (single-transaction state reset: zero mutable globals or upvalues survive
/// across reports). Strict 16 MiB / `deadline` sandbox; NO `hid` access.
pub fn invoke_on_report(
    package: &Package,
    bytecode: &[u8],
    ctx: &ReportContext,
    report: &[u8],
    deadline: Instant,
) -> Result<Vec<PeripheralPushPayload>, CapabilityError> {
    let manifest = package.manifest();
    manifest.validate()?;
    if manifest.schema_version < 4 {
        return Err(CapabilityError::UnsupportedOperation);
    }
    let collection = manifest
        .hid_collection(&ctx.alias)
        .ok_or(CapabilityError::PermissionDenied)?;
    if collection.role != HidCollectionRole::EventPush {
        return Err(CapabilityError::PermissionDenied);
    }
    let allowed_ids = collection.effective_input_report_ids();
    if report.len() != usize::from(collection.input_bytes)
        || !report.first().is_some_and(|id| allowed_ids.contains(id))
    {
        return Err(CapabilityError::InvalidResponse);
    }

    // Fresh VM per report guarantees zero mutable script state persists across reports.
    let runtime = Runtime::new_with_collections(
        None,
        Some(bytecode),
        package.source_layout(),
        deadline,
        None,
        false,
        false,
        false,
        Vec::new(),
    )?;
    let Some(on_report) = &runtime.on_report else {
        return Err(CapabilityError::UnsupportedOperation);
    };
    runtime.check_deadline()?;

    let ctx_table = runtime
        .lua
        .create_table_with_capacity(0, 6)
        .map_err(|_| CapabilityError::InvalidResponse)?;
    ctx_table
        .raw_set("alias", ctx.alias.as_str())
        .map_err(|_| CapabilityError::InvalidResponse)?;
    ctx_table
        .raw_set("role", "event_push")
        .map_err(|_| CapabilityError::InvalidResponse)?;
    ctx_table
        .raw_set("subdevice_slot", ctx.subdevice_slot)
        .map_err(|_| CapabilityError::InvalidResponse)?;
    ctx_table
        .raw_set("usb_vid", ctx.usb.vid)
        .map_err(|_| CapabilityError::InvalidResponse)?;
    ctx_table
        .raw_set("usb_pid", ctx.usb.pid)
        .map_err(|_| CapabilityError::InvalidResponse)?;
    ctx_table
        .raw_set("report_id", report[0])
        .map_err(|_| CapabilityError::InvalidResponse)?;
    ctx_table.set_readonly(true);

    let report_buf = runtime
        .lua
        .create_buffer(report)
        .map_err(|_| CapabilityError::InvalidResponse)?;
    let output: LuaValue = runtime.result(
        runtime.call(on_report, (ctx_table, report_buf)),
        CapabilityError::InvalidResponse,
    )?;
    let events = parse_push_events(output)?;
    for event in &events {
        event.validate(manifest)?;
    }
    Ok(events)
}

/// Invoke `plugin.sub_device_probe(hid, ctx)` for a `MatchRole::Receiver` match
/// declaring `sub_device_probe = true`. Enforces strictly read-only HID access
/// (no `send`) and validates every descriptor through `LogicalDeviceId::validate`.
pub fn invoke_sub_device_probe<T: HidTransport>(
    package: &Package,
    bytecode: &[u8],
    transport: &mut T,
    usb: UsbId,
    deadline: Instant,
) -> Result<Vec<SubDeviceDescriptor>, CapabilityError> {
    let manifest = package.manifest();
    manifest.validate()?;
    if manifest.schema_version < 4 {
        return Err(CapabilityError::UnsupportedOperation);
    }
    let matched = manifest
        .find_usb_match(usb)
        .ok_or(CapabilityError::TargetInvalid)?;
    if matched.role != MatchRole::Receiver || !matched.sub_device_probe {
        return Err(CapabilityError::UnsupportedOperation);
    }

    let runtime = Runtime::new_with_collections(
        None,
        Some(bytecode),
        package.source_layout(),
        deadline,
        None,
        transport.is_direct(),
        false,
        false,
        manifest.hid_collections.clone(),
    )?;
    let Some(probe) = &runtime.sub_device_probe else {
        return Err(CapabilityError::UnsupportedOperation);
    };
    runtime.check_deadline()?;

    let conn_name = match matched.connection {
        Connection::UsbTypeCAudioBox => "usb_type_c_audio_box",
        Connection::UsbTypeC => "usb_type_c",
        Connection::Usb => "usb",
        Connection::Wireless24g => "wireless_24g",
        Connection::Ble => "ble",
    };
    let ctx_table = runtime
        .lua
        .create_table_with_capacity(0, 4)
        .map_err(|_| CapabilityError::InvalidResponse)?;
    ctx_table
        .raw_set("plugin_id", manifest.plugin_id.as_str())
        .map_err(|_| CapabilityError::InvalidResponse)?;
    ctx_table
        .raw_set("usb_vid", usb.vid)
        .map_err(|_| CapabilityError::InvalidResponse)?;
    ctx_table
        .raw_set("usb_pid", usb.pid)
        .map_err(|_| CapabilityError::InvalidResponse)?;
    ctx_table
        .raw_set("connection", conn_name)
        .map_err(|_| CapabilityError::InvalidResponse)?;
    ctx_table.set_readonly(true);

    let access = HidCall {
        key: &FIRMWARE_KEY,
        phase: HidPhase::Inspect,
        report: manifest.hid,
        binding: transport.binding(),
        frames: None,
        preflight: None,
        error: CapabilityError::InvalidResponse,
        read_only: true,
    };
    let output: LuaValue =
        runtime.call_with_hid(transport, access, probe, |hid| (hid, ctx_table))?;
    let sub_devices = parse_sub_devices(output, &manifest.plugin_id)?;
    validate_sub_device_list(&sub_devices, &manifest.plugin_id)?;
    Ok(sub_devices)
}

fn plain_table(value: LuaValue) -> Result<Table, CapabilityError> {
    match value {
        LuaValue::Table(table) if !table.has_metatable() => Ok(table),
        _ => Err(CapabilityError::ConstraintViolation),
    }
}

fn parse_push_events(value: LuaValue) -> Result<Vec<PeripheralPushPayload>, CapabilityError> {
    if matches!(value, LuaValue::Nil) {
        return Ok(Vec::new());
    }
    let table = plain_table(value)?;
    let count = table.raw_len();
    if count > MAX_PUSH_EVENTS_PER_REPORT {
        return Err(CapabilityError::ConstraintViolation);
    }
    let mut visited = 0usize;
    for pair in table.pairs::<LuaValue, LuaValue>() {
        let (k, _) = pair.map_err(|_| CapabilityError::ConstraintViolation)?;
        let idx = runtime::integer::<usize>(k)?;
        if !(1..=count).contains(&idx) {
            return Err(CapabilityError::ConstraintViolation);
        }
        visited += 1;
    }
    if visited != count {
        return Err(CapabilityError::ConstraintViolation);
    }
    let mut out = Vec::with_capacity(count);
    for idx in 1..=count {
        let item = table
            .raw_get::<LuaValue>(idx)
            .map_err(|_| CapabilityError::ConstraintViolation)?;
        out.push(parse_single_push_event(item)?);
    }
    Ok(out)
}

fn parse_single_push_event(value: LuaValue) -> Result<PeripheralPushPayload, CapabilityError> {
    let table = plain_table(value)?;
    let kind = runtime::required_string(
        table
            .raw_get("type")
            .map_err(|_| CapabilityError::ConstraintViolation)?,
        32,
    )?;
    let field_count = table.pairs::<LuaValue, LuaValue>().count();
    match kind.as_str() {
        "vendor_input" if field_count == 3 => {
            let input_str = runtime::required_string(
                table
                    .raw_get("input")
                    .map_err(|_| CapabilityError::ConstraintViolation)?,
                48,
            )?;
            let input = CanonicalInputId::parse(&input_str)?;
            let LuaValue::Boolean(pressed) = table
                .raw_get("pressed")
                .map_err(|_| CapabilityError::ConstraintViolation)?
            else {
                return Err(CapabilityError::ConstraintViolation);
            };
            Ok(PeripheralPushPayload::VendorInput { input, pressed })
        }
        "telemetry" => {
            let event_kind = runtime::required_string(
                table
                    .raw_get("kind")
                    .map_err(|_| CapabilityError::ConstraintViolation)?,
                32,
            )?;
            let telemetry = match event_kind.as_str() {
                "battery" if field_count == 4 => {
                    let percent = runtime::integer::<u8>(
                        table
                            .raw_get("percent")
                            .map_err(|_| CapabilityError::ConstraintViolation)?,
                    )?;
                    let LuaValue::Boolean(charging) = table
                        .raw_get("charging")
                        .map_err(|_| CapabilityError::ConstraintViolation)?
                    else {
                        return Err(CapabilityError::ConstraintViolation);
                    };
                    TelemetryEvent::Battery(BatteryReading::new(percent, charging)?)
                }
                "battery_percent" if field_count == 3 => TelemetryEvent::BatteryPercent {
                    percent: runtime::integer::<u8>(
                        table
                            .raw_get("percent")
                            .map_err(|_| CapabilityError::ConstraintViolation)?,
                    )?,
                },
                "charging" if field_count == 3 => {
                    let LuaValue::Boolean(charging) = table
                        .raw_get("charging")
                        .map_err(|_| CapabilityError::ConstraintViolation)?
                    else {
                        return Err(CapabilityError::ConstraintViolation);
                    };
                    TelemetryEvent::Charging { charging }
                }
                "power_saving" if field_count == 3 => {
                    let LuaValue::Boolean(enabled) = table
                        .raw_get("enabled")
                        .map_err(|_| CapabilityError::ConstraintViolation)?
                    else {
                        return Err(CapabilityError::ConstraintViolation);
                    };
                    TelemetryEvent::PowerSaving { enabled }
                }
                "wireless_connected" if matches!(field_count, 3 | 4) => {
                    let LuaValue::Boolean(connected) = table
                        .raw_get("connected")
                        .map_err(|_| CapabilityError::ConstraintViolation)?
                    else {
                        return Err(CapabilityError::ConstraintViolation);
                    };
                    let mode = match table
                        .raw_get::<LuaValue>("mode")
                        .map_err(|_| CapabilityError::ConstraintViolation)?
                    {
                        LuaValue::Nil if field_count == 3 => None,
                        other if field_count == 4 => Some(runtime::required_string(other, 16)?),
                        _ => return Err(CapabilityError::ConstraintViolation),
                    };
                    TelemetryEvent::WirelessConnected { connected, mode }
                }
                "dpi_active" if field_count == 3 => TelemetryEvent::DpiActive {
                    stage: runtime::integer::<u16>(
                        table
                            .raw_get("stage")
                            .map_err(|_| CapabilityError::ConstraintViolation)?,
                    )?,
                },
                "polling_rate" if field_count == 3 => TelemetryEvent::PollingRate {
                    hz: runtime::integer::<u32>(
                        table
                            .raw_get("hz")
                            .map_err(|_| CapabilityError::ConstraintViolation)?,
                    )?,
                },
                "active_profile" if field_count == 3 => TelemetryEvent::ActiveProfile {
                    index: runtime::integer::<u16>(
                        table
                            .raw_get("index")
                            .map_err(|_| CapabilityError::ConstraintViolation)?,
                    )?,
                },
                "socd" if field_count == 3 => {
                    let LuaValue::Boolean(enabled) = table
                        .raw_get("enabled")
                        .map_err(|_| CapabilityError::ConstraintViolation)?
                    else {
                        return Err(CapabilityError::ConstraintViolation);
                    };
                    TelemetryEvent::Socd { enabled }
                }
                _ => return Err(CapabilityError::ConstraintViolation),
            };
            telemetry.validate()?;
            Ok(PeripheralPushPayload::Telemetry(telemetry))
        }
        _ => Err(CapabilityError::ConstraintViolation),
    }
}

fn parse_sub_devices(
    value: LuaValue,
    default_plugin_id: &str,
) -> Result<Vec<SubDeviceDescriptor>, CapabilityError> {
    let table = plain_table(value)?;
    let count = table.raw_len();
    if count > MAX_SUB_DEVICES_PER_PROBE {
        return Err(CapabilityError::ConstraintViolation);
    }
    let mut visited = 0usize;
    for pair in table.pairs::<LuaValue, LuaValue>() {
        let (k, _) = pair.map_err(|_| CapabilityError::ConstraintViolation)?;
        let idx = runtime::integer::<usize>(k)?;
        if !(1..=count).contains(&idx) {
            return Err(CapabilityError::ConstraintViolation);
        }
        visited += 1;
    }
    if visited != count {
        return Err(CapabilityError::ConstraintViolation);
    }
    let mut out = Vec::with_capacity(count);
    for idx in 1..=count {
        let row = plain_table(
            table
                .raw_get(idx)
                .map_err(|_| CapabilityError::ConstraintViolation)?,
        )?;
        let mut slot = None;
        let mut logical_device = None;
        let mut display_name = None;
        let mut online = false;
        for pair in row.pairs::<LuaValue, LuaValue>() {
            let (k, v) = pair.map_err(|_| CapabilityError::ConstraintViolation)?;
            match runtime::required_string(k, 32)?.as_str() {
                "slot" => slot = Some(runtime::integer::<u16>(v)?),
                "display_name" => display_name = Some(runtime::required_string(v, 64)?),
                "online" => {
                    let LuaValue::Boolean(b) = v else {
                        return Err(CapabilityError::ConstraintViolation);
                    };
                    online = b;
                }
                "logical_device" => {
                    let ld = plain_table(v)?;
                    let mut plugin_id = None;
                    let mut discriminator = None;
                    for ld_pair in ld.pairs::<LuaValue, LuaValue>() {
                        let (lk, lv) = ld_pair.map_err(|_| CapabilityError::ConstraintViolation)?;
                        match runtime::required_string(lk, 32)?.as_str() {
                            "plugin_id" => plugin_id = Some(runtime::required_string(lv, 80)?),
                            "discriminator" => {
                                discriminator = Some(runtime::required_string(lv, 64)?)
                            }
                            _ => return Err(CapabilityError::ConstraintViolation),
                        }
                    }
                    let id = LogicalDeviceId {
                        plugin_id: plugin_id.unwrap_or_else(|| default_plugin_id.to_owned()),
                        discriminator,
                    };
                    id.validate()?;
                    logical_device = Some(id);
                }
                _ => return Err(CapabilityError::ConstraintViolation),
            }
        }
        out.push(SubDeviceDescriptor {
            slot: slot.ok_or(CapabilityError::ConstraintViolation)?,
            logical_device: logical_device.ok_or(CapabilityError::ConstraintViolation)?,
            display_name: display_name.ok_or(CapabilityError::ConstraintViolation)?,
            online,
        });
    }
    Ok(out)
}
