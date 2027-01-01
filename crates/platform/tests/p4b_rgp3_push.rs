//! End-to-end P4-B integration test over the real Windows `RGP3` Overlapped
//! Named Pipe using `rigpanel-worker-fixture.exe` (no hardware required).
#![cfg(all(windows, feature = "test-fixtures"))]

use rigpanel_platform::plugin_management::{
    PluginPermissions, commit_import_with, preview_direct_grant_with, preview_import_with,
    set_direct_permissions_with,
};
use rigpanel_platform::{
    ConnectionEpoch, ControlPermissions, DataDir, HidTopologyEpoch, LogicalDeviceId, ModelRow,
    PeripheralPushEvent, PeripheralPushPayload, PlatformContext, TelemetryEvent,
    controls_for_settings_with, offline_fixture_dashboard_with, probe_sub_devices_with,
    save_sub_device_grant_with, sub_device_grant_state_with, subscribe_reports_with,
    unsubscribe_reports_with, worker_fence_flush_count,
};
use rigpanel_plugin_api::{CanonicalInputId, CapabilityId, UsbId, mock::MockExchange};
use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
    sync::OnceLock,
    task::{Context, Poll, Waker},
    time::{Duration, Instant},
};

const SCRATCH: &str = "scoped-worker-fixture";
const SCRIPT: &str = "sessions.json";
const PUSH_SCRIPT: &str = "push_events.json";
const PROBE_SCRIPT: &str = "probe_sessions.json";
const BINDING: [u64; 8] = [253, 8732, 171, 7743, 456, 7780, 20, 30];

const TX75_PLUGIN: &str = r#"--[[rigpanel
schema_version = 4
version = "0.1.0"
grant_version = 1
plugin_id = "test.p4b-tx75-push"
device = "ASUS TX75 Analog Push Fixture"
short_name = "TX75 Push"
category = "keyboard"
power_source = "battery"

[[matches]]
vid = 0x0B05
pid = 0x1D6A
connection = "wireless_24g"
role = "receiver"
sub_device_probe = false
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
alias = "event"
role = "event_push"
interface = 3
usage_page = 0xFFC0
usage = 0x0001
input_bytes = 21
output_bytes = 0
input_report_id = 4

[input_surface]
triggers = [
    { input = "encoder_press:0", label = "Knob Press", remappable = true, source = "vendor_report" },
]

[[capabilities]]
id = "device.firmware_version"
type = "firmware_version"
access = "read"
readback = "exact"

[[capabilities]]
id = "keyboard.socd"
type = "bool"
access = ["read", "onboard"]
readback = "exact"
]]

local count = 0

return {
    read = function(hid, key)
        if key == "keyboard.socd" then
            local req = buffer.create(65)
            buffer.writeu8(req, 0, 2)
            buffer.writeu8(req, 1, 0x25)
            buffer.writeu8(req, 2, 0x01)
            local reply = hid.query(req, function(b)
                return buffer.len(b) == 64 and buffer.readu8(b, 0) == 2 and buffer.readu8(b, 1) == 0x25
            end)
            return buffer.readu8(reply, 5) == 1, nil
        end
        rigpanel.err("unsupported_capability")
    end,
    encode = function()
        rigpanel.err("unsupported_capability")
    end,
    on_report = function(ctx, report)
        count = count + 1
        assert(ctx.alias == "event")
        local b0 = buffer.readu8(report, 1)
        if b0 == 0x81 then
            local sub = buffer.readu8(report, 2) * 256 + buffer.readu8(report, 3)
            if sub == 0x0201 then
                return { { type = "telemetry", kind = "battery_percent", percent = buffer.readu8(report, 4) } }
            elseif sub == 0x0200 then
                return { { type = "telemetry", kind = "charging", charging = buffer.readu8(report, 4) == 1 } }
            elseif sub == 0x0300 then
                return { { type = "telemetry", kind = "wireless_connected", connected = buffer.readu8(report, 4) ~= 0, mode = "2.4g" } }
            end
        elseif b0 == 0x91 then
            return { { type = "vendor_input", input = "encoder_press:0", pressed = buffer.readu8(report, 2) == 1 } }
        elseif b0 == 0x92 then
            return { { type = "telemetry", kind = "dpi_active", stage = count } }
        end
        return nil
    end,
}
"#;

const ATK_PLUGIN: &str = r#"--[[rigpanel
schema_version = 4
version = "0.1.0"
grant_version = 1
plugin_id = "test.p4b-atk-probe"
device = "ATK Receiver Probe Fixture"
short_name = "ATK Probe"
category = "mouse"
power_source = "battery"

[[matches]]
vid = 0x373B
pid = 0x11D8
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
id = "device.firmware_version"
type = "firmware_version"
access = "read"
readback = "exact"

[[capabilities]]
id = "mouse.motion_sync"
type = "bool"
access = ["read", "onboard"]
readback = "exact"
]]

return {
    read = function(hid, key)
        if key == "mouse.motion_sync" then
            local req = buffer.create(17)
            buffer.writeu8(req, 0, 0x08)
            buffer.writeu8(req, 1, 0x20)
            local reply = hid.query(req, function(b)
                return buffer.readu8(b, 0) == 0x08 and buffer.readu8(b, 1) == 0x20
            end)
            return buffer.readu8(reply, 2) == 1, nil
        end
        rigpanel.err("unsupported_capability")
    end,
    encode = function()
        rigpanel.err("unsupported_capability")
    end,
    sub_device_probe = function(hid, ctx)
        local req = buffer.create(17)
        buffer.writeu8(req, 0, 0x08)
        buffer.writeu8(req, 1, 0x10)
        local reply = hid.query(req, function(b)
            return buffer.readu8(b, 0) == 0x08 and buffer.readu8(b, 1) == 0x10
        end)
        return {
            {
                slot = 0,
                logical_device = {
                    plugin_id = ctx.plugin_id,
                    discriminator = string.format("%d,%d", buffer.readu8(reply, 2), buffer.readu8(reply, 3)),
                },
                display_name = "ATK F1 EXTREME 2.0",
                online = buffer.readu8(reply, 4) == 1,
            },
            {
                slot = 1,
                logical_device = {
                    plugin_id = ctx.plugin_id,
                    discriminator = "2,134",
                },
                display_name = "ATK A9 MAG",
                online = false,
            },
        }
    end,
}
"#;

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn resolve_fixture_worker() -> PathBuf {
    static FIXTURE_WORKER: OnceLock<PathBuf> = OnceLock::new();
    FIXTURE_WORKER
        .get_or_init(|| {
            if let Some(explicit) = std::env::var_os("RIGPANEL_TEST_WORKER_FIXTURE") {
                let path = PathBuf::from(explicit);
                assert!(
                    path.is_file(),
                    "RIGPANEL_TEST_WORKER_FIXTURE does not point to a file: {}",
                    path.display()
                );
                return path;
            }
            let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            let status = Command::new("cargo")
                .current_dir(&workspace)
                .args([
                    "build",
                    "--locked",
                    "-p",
                    "rigpanel-worker",
                    "--features",
                    "test-fixtures",
                    "--bin",
                    "rigpanel-worker-fixture",
                ])
                .status()
                .expect("failed to invoke cargo build for rigpanel-worker-fixture");
            assert!(status.success(), "building rigpanel-worker-fixture failed");
            let target_dir = std::env::var_os("CARGO_TARGET_DIR")
                .map(PathBuf::from)
                .map(|dir| {
                    if dir.is_absolute() {
                        dir
                    } else {
                        workspace.join(dir)
                    }
                })
                .unwrap_or_else(|| workspace.join("target"));
            let built = target_dir.join("debug").join("rigpanel-worker-fixture.exe");
            assert!(
                built.is_file(),
                "expected built fixture binary at {}",
                built.display()
            );
            built
        })
        .clone()
}

fn install_and_grant(ctx: &PlatformContext, source_name: &str, source: &str) -> ModelRow {
    let src_path = ctx.data_dir().root().join(source_name);
    fs::create_dir_all(ctx.data_dir().root()).unwrap();
    fs::write(&src_path, source.as_bytes()).unwrap();
    let preview = preview_import_with(ctx, &src_path).unwrap();
    let plugin_id = preview.summary().plugin_id.clone();
    let content_sha256 = preview.summary().content_sha256.clone();
    commit_import_with(ctx, &preview).unwrap();
    let grant_preview = preview_direct_grant_with(ctx, &plugin_id, &content_sha256).unwrap();
    set_direct_permissions_with(
        ctx,
        &grant_preview,
        PluginPermissions {
            inspect: true,
            settings: ControlPermissions {
                read: true,
                adjust: false,
                onboard: true,
            },
            background_battery: false,
        },
    )
    .unwrap();
    let dash = offline_fixture_dashboard_with(ctx).unwrap();
    let mut row = dash
        .devices
        .into_iter()
        .find(|d| d.plugin_id == plugin_id)
        .unwrap();
    row.connected = true;
    row.connected_count = 1;
    row.connection_epoch = Some(ConnectionEpoch::fixture_for_target(BINDING));
    row.hid_topology = Some(HidTopologyEpoch::fixture(BINDING));
    row
}

fn run_in_isolated_subproc(test_name: &str, inner: impl FnOnce(&Path)) {
    if std::env::var_os("RIGPANEL_P4B_SUBPROC").is_some() {
        let data = PathBuf::from(std::env::var_os("LOCALAPPDATA").unwrap());
        inner(&data);
        return;
    }
    let _worker = resolve_fixture_worker();
    let data = tempfile::tempdir().unwrap();
    fs::write(data.path().join(SCRATCH), []).unwrap();
    let status = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test_name, "--nocapture"])
        .env("LOCALAPPDATA", data.path())
        .env("RIGPANEL_P4B_SUBPROC", "1")
        .status()
        .unwrap();
    assert!(status.success(), "subprocess {test_name} failed");
}

#[test]
fn rgp3_tx75_report_push_demuxes_with_rpc_zero_polling_and_zero_steady_flushes() {
    run_in_isolated_subproc(
        "rgp3_tx75_report_push_demuxes_with_rpc_zero_polling_and_zero_steady_flushes",
        |data| {
            let worker = resolve_fixture_worker();
            let ctx = PlatformContext::new(DataDir::from_local_app_data(data).unwrap())
                .with_worker_executable(worker);
            let row = install_and_grant(&ctx, "tx75.rgp.luau", TX75_PLUGIN);

            let mut socd_req = vec![0u8; 65];
            socd_req[0..3].copy_from_slice(&[2, 0x25, 0x01]);
            let mut socd_reply = vec![0u8; 64];
            socd_reply[0..6].copy_from_slice(&[2, 0x25, 0x01, 0, 0, 1]);
            fs::write(
                data.join(SCRIPT),
                serde_json::to_vec(&serde_json::json!([{
                    "target": "Either",
                    "exchanges": [MockExchange::Query {
                        request: socd_req,
                        replies: vec![socd_reply],
                    }]
                }]))
                .unwrap(),
            )
            .unwrap();

            let mut r_bat = vec![0u8; 21];
            r_bat[0..5].copy_from_slice(&[4, 0x81, 0x02, 0x01, 82]);
            let mut r_chg = vec![0u8; 21];
            r_chg[0..5].copy_from_slice(&[4, 0x81, 0x02, 0x00, 1]);
            let mut r_wire = vec![0u8; 21];
            r_wire[0..5].copy_from_slice(&[4, 0x81, 0x03, 0x00, 1]);
            let mut r_enc = vec![0u8; 21];
            r_enc[0..3].copy_from_slice(&[4, 0x91, 1]);
            let mut r_cnt1 = vec![0u8; 21];
            r_cnt1[0..2].copy_from_slice(&[4, 0x92]);
            let mut r_cnt2 = vec![0u8; 21];
            r_cnt2[0..2].copy_from_slice(&[4, 0x92]);

            fs::write(
                data.join(PUSH_SCRIPT),
                serde_json::to_vec(&serde_json::json!([{
                    "alias": "event",
                    "subdevice_slot": 0,
                    "reports": [
                        hex(&r_bat),
                        hex(&r_chg),
                        hex(&r_wire),
                        hex(&r_enc),
                        hex(&r_cnt1),
                        hex(&r_cnt2),
                    ]
                }]))
                .unwrap(),
            )
            .unwrap();

            let sub = ctx.subscribe_peripheral_push();
            let flushes_before = worker_fence_flush_count();
            // Non-spawning fast path: unsubscribing with no live worker never spawns or fences.
            unsubscribe_reports_with(&ctx, &row, "event").unwrap();
            assert_eq!(worker_fence_flush_count(), flushes_before);

            subscribe_reports_with(&ctx, &row, "event").unwrap();
            let flushes_after_spawn = worker_fence_flush_count();

            // Execute RPC concurrently while unsolicited ReportPush frames arrive.
            let controls = controls_for_settings_with(&ctx, &row).unwrap();
            assert_eq!(controls.readings[0].0, CapabilityId::KeyboardSocd);
            assert!(controls.readings[0].1.is_ok());

            let deadline = Instant::now() + Duration::from_secs(5);
            let mut events: Vec<PeripheralPushEvent> = Vec::new();
            while events.len() < 6 && Instant::now() < deadline {
                if let Some(ev) = sub.try_recv() {
                    events.push(ev);
                } else {
                    // Verify pure-std async future polls cleanly as Pending when empty.
                    let waker = Waker::noop();
                    let mut cx = Context::from_waker(waker);
                    let mut fut = std::pin::pin!(sub.next_event());
                    if let Poll::Ready(Some(ev)) = fut.as_mut().poll(&mut cx) {
                        events.push(ev);
                    } else {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                }
            }
            assert_eq!(events.len(), 6, "received events: {events:?}");
            assert_eq!(events[0].collection_alias, "event");
            assert_eq!(
                events[0].usb,
                UsbId {
                    vid: 0x0B05,
                    pid: 0x1D6A
                }
            );
            assert_eq!(
                events[0].payload,
                PeripheralPushPayload::Telemetry(TelemetryEvent::BatteryPercent { percent: 82 })
            );
            assert_eq!(
                events[1].payload,
                PeripheralPushPayload::Telemetry(TelemetryEvent::Charging { charging: true })
            );
            assert_eq!(
                events[2].payload,
                PeripheralPushPayload::Telemetry(TelemetryEvent::WirelessConnected {
                    connected: true,
                    mode: Some("2.4g".into())
                })
            );
            assert_eq!(
                events[3].payload,
                PeripheralPushPayload::VendorInput {
                    input: CanonicalInputId::parse("encoder_press:0").unwrap(),
                    pressed: true
                }
            );
            // Both counter reports MUST report stage == 1 (single-transaction Luau reset!).
            assert_eq!(
                events[4].payload,
                PeripheralPushPayload::Telemetry(TelemetryEvent::DpiActive { stage: 1 })
            );
            assert_eq!(
                events[5].payload,
                PeripheralPushPayload::Telemetry(TelemetryEvent::DpiActive { stage: 1 })
            );

            // Steady-state RPC + ReportPush incurred ZERO extra FlushFileBuffers.
            assert_eq!(worker_fence_flush_count(), flushes_after_spawn);

            unsubscribe_reports_with(&ctx, &row, "event").unwrap();
            assert_eq!(worker_fence_flush_count(), flushes_after_spawn);
            ctx.evict_device_worker(rigpanel_plugin_api::PhysicalDeviceKey::new(0x0B05, 0x1D6A));
            // Evicted worker -> non-spawning fast path again (zero extra fence flushes).
            unsubscribe_reports_with(&ctx, &row, "event").unwrap();
            assert_eq!(worker_fence_flush_count(), flushes_after_spawn);
            ctx.shutdown_workers();
        },
    );
}

#[test]
fn rgp3_atk_sub_device_probe_and_independent_logical_device_grants() {
    run_in_isolated_subproc(
        "rgp3_atk_sub_device_probe_and_independent_logical_device_grants",
        |data| {
            let worker = resolve_fixture_worker();
            let ctx = PlatformContext::new(DataDir::from_local_app_data(data).unwrap())
                .with_worker_executable(worker);
            let row = install_and_grant(&ctx, "atk.rgp.luau", ATK_PLUGIN);
            let sha = row.content_sha256.as_deref().unwrap();

            let mut probe_req = vec![0u8; 17];
            probe_req[0..2].copy_from_slice(&[0x08, 0x10]);
            let mut probe_reply = vec![0u8; 17];
            probe_reply[0..5].copy_from_slice(&[0x08, 0x10, 1, 7, 1]);
            fs::write(
                data.join(PROBE_SCRIPT),
                serde_json::to_vec(&serde_json::json!([{
                    "exchanges": [MockExchange::Query {
                        request: probe_req,
                        replies: vec![probe_reply],
                    }]
                }]))
                .unwrap(),
            )
            .unwrap();

            let mut sync_req = vec![0u8; 17];
            sync_req[0..2].copy_from_slice(&[0x08, 0x20]);
            let mut sync_reply = vec![0u8; 17];
            sync_reply[0..3].copy_from_slice(&[0x08, 0x20, 1]);
            fs::write(
                data.join(SCRIPT),
                serde_json::to_vec(&serde_json::json!([{
                    "target": "Either",
                    "exchanges": [MockExchange::Query {
                        request: sync_req,
                        replies: vec![sync_reply],
                    }]
                }]))
                .unwrap(),
            )
            .unwrap();

            let sub_devices = probe_sub_devices_with(&ctx, &row).unwrap();
            assert_eq!(sub_devices.len(), 2);
            let sub_f1 = sub_devices[0].logical_device.clone();
            let sub_a9 = sub_devices[1].logical_device.clone();
            assert_eq!(
                sub_f1,
                LogicalDeviceId::with_discriminator("test.p4b-atk-probe", "1,7")
            );
            assert!(sub_devices[0].online);
            assert_eq!(
                sub_a9,
                LogicalDeviceId::with_discriminator("test.p4b-atk-probe", "2,134")
            );
            assert!(!sub_devices[1].online);

            let flushes_after_probe = worker_fence_flush_count();
            let controls = controls_for_settings_with(&ctx, &row).unwrap();
            assert_eq!(worker_fence_flush_count(), flushes_after_probe);

            // Independent per-LogicalDeviceId grants + SessionBinding isolation.
            let s1_init = sub_device_grant_state_with(&ctx, &row.plugin_id, sha, &sub_f1).unwrap();
            let s2_init = sub_device_grant_state_with(&ctx, &row.plugin_id, sha, &sub_a9).unwrap();
            assert_eq!(s1_init.permissions, PluginPermissions::default());
            assert_eq!(s2_init.permissions, PluginPermissions::default());

            let read_onboard = PluginPermissions {
                settings: ControlPermissions {
                    read: true,
                    adjust: false,
                    onboard: true,
                },
                ..PluginPermissions::default()
            };
            let id1 = save_sub_device_grant_with(
                &ctx,
                &row.plugin_id,
                sha,
                &sub_f1,
                s1_init.authorization,
                read_onboard,
            )
            .unwrap();
            assert_eq!(id1.logical_device.as_ref(), Some(&sub_f1));

            let s1_state = sub_device_grant_state_with(&ctx, &row.plugin_id, sha, &sub_f1).unwrap();
            let s2_state = sub_device_grant_state_with(&ctx, &row.plugin_id, sha, &sub_a9).unwrap();
            assert_eq!(s1_state.permissions, read_onboard);
            assert_eq!(s2_state.permissions, PluginPermissions::default());

            let bind_f1 = controls
                .binding
                .with_sub_device(&sub_f1, s1_state.authorization)
                .unwrap();
            assert_eq!(bind_f1.attachment().sub_device(), Some("1,7"));
            assert!(bind_f1.matches_sub_device(&row, &sub_f1, s1_state.authorization));
            assert!(!bind_f1.matches_sub_device(&row, &sub_a9, s2_state.authorization));
            assert!(!bind_f1.matches_model(&row));

            ctx.shutdown_workers();
        },
    );
}
