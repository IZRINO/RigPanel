//! Worker-side Manifest v4 multi-collection runtime:
//! - Per-attachment `EventPush` Overlapped Interrupt-IN pump invoking
//!   single-transaction-reset `plugin.on_report(ctx, report)`.
//! - Read-only `ProbeSubDevices` invoking `plugin.sub_device_probe(hid, ctx)`.

use rigpanel_devices::{
    DirectHidTarget, EventReadOutcome, HidEventStopHandle, open_direct_hid_event_reader,
    open_direct_hid_matcher,
};
use rigpanel_plugin_api::{
    CapabilityError, DEVICE_BUDGET, HidCollectionRole, MatchRole, UsbId, validate_sub_device_list,
};
use rigpanel_plugin_host::{
    ExternalTarget, HostError, ReportPushSender,
    protocol::{grant_reader, scoped_wire},
    rgp3::{
        ProbeSubDevicesRequest, ProbeSubDevicesResponse, ReportPushFrame, SubscribeReportsRequest,
        UnsubscribeReportsRequest,
    },
};
use rigpanel_plugin_luau::{
    BytecodeCache, HidTransport, ReportContext, ScopedDirectHidTransport, direct_hid_error,
    invoke_on_report, invoke_sub_device_probe,
};
use rigpanel_plugin_package::loader::{self, Package};
use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread,
    time::{Duration, Instant, SystemTime},
};

const PUSH_SEND_TIMEOUT: Duration = Duration::from_secs(2);
const EVENT_WAIT_SLICE: Duration = Duration::from_secs(30);

struct PumpHandle {
    stop_flag: Arc<AtomicBool>,
    hid_stop: Option<HidEventStopHandle>,
    join: Option<thread::JoinHandle<()>>,
}

impl PumpHandle {
    fn stop_and_join(&mut self) {
        self.stop_flag.store(true, Ordering::Release);
        if let Some(hid_stop) = &self.hid_stop {
            hid_stop.stop();
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }
}

impl Drop for PumpHandle {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}

#[derive(Default)]
pub(crate) struct WorkerV4State {
    active_attachment: Option<(String, String, UsbId, Option<[u64; 8]>)>,
    pumps: BTreeMap<String, PumpHandle>,
}

impl WorkerV4State {
    pub(crate) fn shutdown_all(&mut self) {
        let pumps = std::mem::take(&mut self.pumps);
        for (_, mut pump) in pumps {
            pump.stop_and_join();
        }
        self.active_attachment = None;
    }

    pub(crate) fn handle_subscribe(
        &mut self,
        grants_root: &Path,
        plugins_dir: &Path,
        target: ExternalTarget<'_>,
        text: &str,
        bytecode_cache: &mut BytecodeCache,
        push_sender: &ReportPushSender,
    ) -> Result<String, HostError> {
        let req: SubscribeReportsRequest =
            serde_json::from_str(text).map_err(|_| HostError::InvalidResponse)?;
        let usb = UsbId {
            vid: req.usb.0,
            pid: req.usb.1,
        };
        let (package, bytecode) = load_authorized_v4(
            grants_root,
            plugins_dir,
            target,
            usb,
            req.generation,
            bytecode_cache,
        )
        .map_err(|_| HostError::OperationFailed)?;
        let manifest = package.manifest();
        let Some(col) = manifest.hid_collection(&req.alias) else {
            return Err(HostError::InvalidResponse);
        };
        if col.role != HidCollectionRole::EventPush {
            return Err(HostError::InvalidResponse);
        }
        let attachment_key = (
            target.plugin_id().to_owned(),
            target.expected_sha256().to_owned(),
            usb,
            req.target,
        );
        if self.active_attachment.as_ref() != Some(&attachment_key) {
            self.shutdown_all();
            self.active_attachment = Some(attachment_key);
        } else if let Some(mut existing) = self.pumps.remove(&req.alias) {
            existing.stop_and_join();
        }

        let matcher = col.to_hid_collection_matcher();
        let target_spec = req
            .target
            .map_or(DirectHidTarget::Discover, DirectHidTarget::Bound);
        let deadline = Instant::now() + DEVICE_BUDGET;
        let mut reader = open_direct_hid_event_reader(usb, &matcher, target_spec, deadline)
            .map_err(|_| HostError::OperationFailed)?;
        let binding = reader.binding();
        let hid_stop = reader.stop_handle();
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop_flag);
        let grants_bg: PathBuf = grants_root.to_path_buf();
        let plugin_id = target.plugin_id().to_owned();
        let expected_sha = target.expected_sha256().to_owned();
        let alias = req.alias.clone();
        let sender = push_sender.clone();
        let expected_gen = req.generation;
        let subdevice_slot = req.subdevice_slot;
        let pkg_path = package.path().ok_or(HostError::OperationFailed)?;
        let mut pinned_stamp =
            PinnedPackageStamp::capture(pkg_path).map_err(|_| HostError::OperationFailed)?;

        let join = thread::Builder::new()
            .name("rigpanel-worker-hid-pump".into())
            .spawn(move || {
                while !stop_bg.load(Ordering::Acquire) {
                    let outcome = match reader.wait_next_report(EVENT_WAIT_SLICE) {
                        Ok(outcome) => outcome,
                        Err(_) => break,
                    };
                    match outcome {
                        EventReadOutcome::Stopped => break,
                        EventReadOutcome::Timeout => {
                            if !grant_still_valid(
                                &grants_bg,
                                &package,
                                &expected_sha,
                                expected_gen,
                                &mut pinned_stamp,
                                true,
                            ) {
                                break;
                            }
                        }
                        EventReadOutcome::Report(bytes) => {
                            if !grant_still_valid(
                                &grants_bg,
                                &package,
                                &expected_sha,
                                expected_gen,
                                &mut pinned_stamp,
                                false,
                            ) {
                                break;
                            }
                            let ctx = ReportContext {
                                alias: alias.clone(),
                                usb,
                                subdevice_slot,
                            };
                            let events = match invoke_on_report(
                                &package,
                                &bytecode,
                                &ctx,
                                &bytes,
                                Instant::now() + DEVICE_BUDGET,
                            ) {
                                Ok(events) => events,
                                Err(_) => continue,
                            };
                            if events.is_empty() {
                                continue;
                            }
                            let frame = ReportPushFrame {
                                plugin_id: plugin_id.clone(),
                                alias: alias.clone(),
                                usb: (usb.vid, usb.pid),
                                subdevice_slot,
                                attachment: binding,
                                events,
                            };
                            if sender.send_push(&frame, PUSH_SEND_TIMEOUT).is_err() {
                                break;
                            }
                        }
                    }
                }
            })
            .map_err(HostError::Io)?;

        self.pumps.insert(
            req.alias,
            PumpHandle {
                stop_flag,
                hid_stop: Some(hid_stop),
                join: Some(join),
            },
        );
        Ok(r#"{"subscribed":true}"#.to_owned())
    }

    pub(crate) fn handle_unsubscribe(&mut self, text: &str) -> Result<String, HostError> {
        let req: UnsubscribeReportsRequest =
            serde_json::from_str(text).map_err(|_| HostError::InvalidResponse)?;
        if let Some(mut pump) = self.pumps.remove(&req.alias) {
            pump.stop_and_join();
        }
        Ok(r#"{"unsubscribed":true}"#.to_owned())
    }

    pub(crate) fn handle_probe_sub_devices(
        &mut self,
        grants_root: &Path,
        plugins_dir: &Path,
        target: ExternalTarget<'_>,
        text: &str,
        bytecode_cache: &mut BytecodeCache,
    ) -> Result<String, HostError> {
        let req: ProbeSubDevicesRequest =
            serde_json::from_str(text).map_err(|_| HostError::InvalidResponse)?;
        let usb = UsbId {
            vid: req.usb.0,
            pid: req.usb.1,
        };
        let (package, bytecode) = load_authorized_v4(
            grants_root,
            plugins_dir,
            target,
            usb,
            req.generation,
            bytecode_cache,
        )
        .map_err(|_| HostError::OperationFailed)?;
        let manifest = package.manifest();
        let matched = manifest
            .find_usb_match(usb)
            .ok_or(HostError::InvalidResponse)?;
        if matched.role != MatchRole::Receiver || !matched.sub_device_probe {
            return Err(HostError::InvalidResponse);
        }
        let control = manifest
            .hid_collections
            .iter()
            .find(|c| c.role == HidCollectionRole::Control)
            .ok_or(HostError::InvalidResponse)?;
        let matcher = control.to_hid_collection_matcher();
        let deadline = Instant::now() + DEVICE_BUDGET;
        let target_spec = req
            .target
            .map_or(DirectHidTarget::Discover, DirectHidTarget::Bound);
        let session = open_direct_hid_matcher(usb, &matcher, target_spec, deadline)
            .map_err(|_| HostError::OperationFailed)?;
        let mut transport = ScopedDirectHidTransport::new(session, manifest.hid, deadline);
        let resp = probe_sub_devices_using(&package, &bytecode, &mut transport, usb, deadline)
            .map_err(|_| HostError::OperationFailed)?;
        serde_json::to_string(&resp).map_err(|_| HostError::InvalidResponse)
    }

    #[cfg(feature = "test-fixtures")]
    #[allow(dead_code, clippy::too_many_arguments)]
    pub(crate) fn spawn_mock_pump(
        &mut self,
        alias: String,
        package: Package,
        bytecode: Vec<u8>,
        usb: UsbId,
        attachment: [u64; 8],
        subdevice_slot: u16,
        reports: Vec<Vec<u8>>,
        push_sender: ReportPushSender,
    ) -> Result<(), HostError> {
        if let Some(mut existing) = self.pumps.remove(&alias) {
            existing.stop_and_join();
        }
        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop_flag);
        let alias_bg = alias.clone();
        let plugin_id = package.manifest().plugin_id.clone();
        let join = thread::Builder::new()
            .name("rigpanel-fixture-hid-pump".into())
            .spawn(move || {
                for raw_report in reports {
                    if stop_bg.load(Ordering::Acquire) {
                        break;
                    }
                    let ctx = ReportContext {
                        alias: alias_bg.clone(),
                        usb,
                        subdevice_slot,
                    };
                    let Ok(events) = invoke_on_report(
                        &package,
                        &bytecode,
                        &ctx,
                        &raw_report,
                        Instant::now() + DEVICE_BUDGET,
                    ) else {
                        continue;
                    };
                    if events.is_empty() {
                        continue;
                    }
                    let frame = ReportPushFrame {
                        plugin_id: plugin_id.clone(),
                        alias: alias_bg.clone(),
                        usb: (usb.vid, usb.pid),
                        subdevice_slot,
                        attachment,
                        events,
                    };
                    if push_sender.send_push(&frame, PUSH_SEND_TIMEOUT).is_err() {
                        break;
                    }
                }
            })
            .map_err(HostError::Io)?;
        self.pumps.insert(
            alias,
            PumpHandle {
                stop_flag,
                hid_stop: None,
                join: Some(join),
            },
        );
        Ok(())
    }
}

pub(crate) fn probe_sub_devices_using<T: HidTransport>(
    package: &Package,
    bytecode: &[u8],
    transport: &mut T,
    usb: UsbId,
    deadline: Instant,
) -> Result<ProbeSubDevicesResponse, CapabilityError> {
    let manifest = package.manifest();
    let matched = manifest
        .find_usb_match(usb)
        .ok_or(CapabilityError::TargetInvalid)?;
    if matched.role != MatchRole::Receiver || !matched.sub_device_probe {
        return Err(CapabilityError::UnsupportedOperation);
    }
    let binding = transport.binding();
    let sub_devices = invoke_sub_device_probe(package, bytecode, transport, usb, deadline)?;
    validate_sub_device_list(&sub_devices, &manifest.plugin_id)?;
    Ok(ProbeSubDevicesResponse {
        usb: (usb.vid, usb.pid),
        target: binding,
        sub_devices,
    })
}

fn load_authorized_v4(
    grants_root: &Path,
    plugins_dir: &Path,
    target: ExternalTarget<'_>,
    usb: UsbId,
    expected_gen: rigpanel_plugin_host::protocol::Generation,
    cache: &mut BytecodeCache,
) -> Result<(Package, Vec<u8>), CapabilityError> {
    let scan =
        loader::scan_control_plane(plugins_dir).map_err(|_| CapabilityError::PermissionDenied)?;
    let mut matches: Vec<Package> = scan
        .packages
        .into_iter()
        .filter(|pkg| pkg.manifest().plugin_id == target.plugin_id())
        .collect();
    if matches.len() != 1 {
        return Err(CapabilityError::PermissionDenied);
    }
    let package = matches.pop().expect("len == 1");
    if package.content_sha256() != target.expected_sha256() {
        return Err(CapabilityError::PermissionDenied);
    }
    let manifest = package.manifest();
    if manifest.schema_version < 4 || manifest.find_usb_match(usb).is_none() {
        return Err(CapabilityError::UnsupportedOperation);
    }
    let (generation, grants) =
        grant_reader::current_direct(grants_root, manifest, package.content_sha256())?;
    if generation != expected_gen || !grants.settings.read {
        return Err(CapabilityError::PermissionDenied);
    }
    let available = scoped_wire::canonical_permissions(manifest);
    if !available.settings.read {
        return Err(CapabilityError::UnsupportedOperation);
    }
    let bytecode = cache
        .get_or_compile(package.code_sha256(), package.source())?
        .to_vec();
    Ok((package, bytecode))
}

struct PinnedPackageStamp {
    path: PathBuf,
    format: loader::PackageFormat,
    len: u64,
    modified: Option<SystemTime>,
}

impl PinnedPackageStamp {
    fn capture(path: &Path) -> Result<Self, ()> {
        let meta = fs::symlink_metadata(path).map_err(|_| ())?;
        if !meta.is_file() {
            return Err(());
        }
        let format = loader::PackageFormat::from_path(path).map_err(|_| ())?;
        Ok(Self {
            path: path.to_path_buf(),
            format,
            len: meta.len(),
            modified: meta.modified().ok(),
        })
    }

    /// Validates only the single pinned package file — zero full `plugins/` directory scan.
    /// Re-reads and re-hashes only when file metadata changes or `force_rehash` is true.
    fn verify_unchanged(&mut self, expected_sha: &str, force_rehash: bool) -> bool {
        let Ok(meta) = fs::symlink_metadata(&self.path) else {
            return false;
        };
        if !meta.is_file() {
            return false;
        }
        let len = meta.len();
        if len > loader::MAX_PACKAGE_BYTES as u64 {
            return false;
        }
        let modified = meta.modified().ok();
        let meta_changed = len != self.len || modified != self.modified;
        if !meta_changed && !force_rehash {
            return true;
        }
        let Ok(bytes) = fs::read(&self.path) else {
            return false;
        };
        let Ok(parsed) = loader::parse(self.format, &bytes) else {
            return false;
        };
        if parsed.content_sha256() != expected_sha {
            return false;
        }
        self.len = len;
        self.modified = modified;
        true
    }
}

fn grant_still_valid(
    grants_root: &Path,
    package: &Package,
    expected_sha: &str,
    expected_gen: rigpanel_plugin_host::protocol::Generation,
    stamp: &mut PinnedPackageStamp,
    force_rehash: bool,
) -> bool {
    if !stamp.verify_unchanged(expected_sha, force_rehash) {
        return false;
    }
    let Ok((generation, grants)) =
        grant_reader::current_direct(grants_root, package.manifest(), expected_sha)
    else {
        return false;
    };
    generation == expected_gen && grants.settings.read
}

impl Drop for WorkerV4State {
    fn drop(&mut self) {
        self.shutdown_all();
    }
}

#[allow(dead_code)]
fn _keep_direct_hid_error_linked(_: rigpanel_devices::DirectHidError) -> CapabilityError {
    direct_hid_error(rigpanel_devices::DirectHidError::CleanupPending)
}

#[cfg(test)]
mod tests {
    use rigpanel_plugin_api::{HidCollectionRole, LogicalDeviceId, UsbId};
    use rigpanel_plugin_package::loader::{self, PackageFormat};

    #[test]
    fn real_shipped_demos_convert_collections_to_valid_v4_matchers() {
        let tx75_bytes = include_bytes!("../../../plugins/examples/asus-tx75-analog-demo.rgp");
        let tx75 = loader::parse(PackageFormat::Zip, tx75_bytes).unwrap();
        let m = tx75.manifest();
        assert_eq!(m.hid_collections.len(), 2);
        let ctrl = m
            .hid_collection("control")
            .unwrap()
            .to_hid_collection_matcher();
        assert_eq!(ctrl.role, rigpanel_devices::HidCollectionRole::Control);
        assert_eq!(
            (ctrl.input_report_bytes, ctrl.output_report_bytes),
            (64, 65)
        );
        assert_eq!(ctrl.validate(), Ok(()));
        let ev = m
            .hid_collection("event")
            .unwrap()
            .to_hid_collection_matcher();
        assert_eq!(ev.role, rigpanel_devices::HidCollectionRole::EventPush);
        assert_eq!((ev.input_report_bytes, ev.output_report_bytes), (21, 0));
        assert_eq!(ev.validate(), Ok(()));
        assert_eq!(
            m.hid_collection("event").unwrap().role,
            HidCollectionRole::EventPush
        );

        let atk_bytes = include_bytes!("../../../plugins/examples/atk-f1-extreme-demo.rgp");
        let atk = loader::parse(PackageFormat::Zip, atk_bytes).unwrap();
        let am = atk.manifest();
        assert_eq!(am.hid_collections.len(), 1);
        let actrl = am
            .hid_collection("control")
            .unwrap()
            .to_hid_collection_matcher();
        assert_eq!(
            (actrl.input_report_bytes, actrl.output_report_bytes),
            (17, 17)
        );
        assert_eq!(actrl.validate(), Ok(()));
        assert!(
            am.find_usb_match(UsbId {
                vid: 0x373B,
                pid: 0x11D8
            })
            .unwrap()
            .sub_device_probe
        );
        LogicalDeviceId::with_discriminator(&am.plugin_id, "1,7")
            .validate()
            .unwrap();
    }

    #[test]
    fn pinned_package_stamp_detects_tamper_and_deletion_without_dir_scan() {
        let dir = tempfile::tempdir().unwrap();
        let pkg_path = dir.path().join("stamp.rgp.luau");
        let original = r#"--[[rigpanel
schema_version = 4
version = "0.1.0"
grant_version = 1
plugin_id = "test.stamp"
device = "Stamp Test"
short_name = "Stamp"
category = "mouse"
power_source = "battery"

[[matches]]
vid = 0x1234
pid = 0x5678
connection = "usb"
role = "direct"

[[hid_collections]]
alias = "control"
role = "control"
interface = 0
usage_page = 0xFF00
usage = 0x0001
input_bytes = 17
output_bytes = 17
input_report_id = 0x08
output_report_id = 0x08

[[capabilities]]
id = "device.firmware_version"
type = "firmware_version"
access = "read"
readback = "exact"
]]
return { read = function() return "1.0", nil end }
"#;
        std::fs::write(&pkg_path, original.as_bytes()).unwrap();
        let parsed = loader::parse(PackageFormat::SingleFile, original.as_bytes()).unwrap();
        let expected_sha = parsed.content_sha256().to_owned();
        let mut stamp = super::PinnedPackageStamp::capture(&pkg_path).unwrap();

        assert!(stamp.verify_unchanged(&expected_sha, false));
        assert!(stamp.verify_unchanged(&expected_sha, true));

        // Same-length in-place modification is caught on forced rehash (timeout slice).
        let tampered_same_len = original.replace("\"1.0\"", "\"2.0\"");
        assert_eq!(tampered_same_len.len(), original.len());
        std::fs::write(&pkg_path, tampered_same_len.as_bytes()).unwrap();
        assert!(!stamp.verify_unchanged(&expected_sha, true));

        // Size change is caught immediately even when force_rehash is false.
        let tampered_diff_len = format!("{original}\n-- extra\n");
        std::fs::write(&pkg_path, tampered_diff_len.as_bytes()).unwrap();
        assert!(!stamp.verify_unchanged(&expected_sha, false));

        // Deletion is caught immediately.
        std::fs::remove_file(&pkg_path).unwrap();
        assert!(!stamp.verify_unchanged(&expected_sha, false));
    }
}
