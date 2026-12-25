use gpui_kit::{prelude::*, *};
use rigpanel_platform::{FirmwareVersion, KernelEventKind, Observation, ObservedState};

use super::{
    CapabilityError, CapabilityId, Controls, ModelRow, Notice, ReadFailure, SettingsPanel,
    TargetStateUnknown, Update, refresh_device,
};
use crate::panel::readbacks::{FirmwareReadback, ReadEvidence, Scope};

pub(super) fn read_device(
    ctx: Option<&rigpanel_platform::PlatformContext>,
    row: &ModelRow,
    refresh_target: bool,
) -> Update {
    let requested = if refresh_target {
        match refresh_device(ctx, &row.plugin_id) {
            Ok(current) if current.content_sha256 == row.content_sha256 => current,
            Ok(current) => {
                return Update::Read {
                    result: Box::new(Err(read_failure(CapabilityError::PermissionDenied))),
                    fresh: Some(Ok(Box::new(current))),
                };
            }
            Err(error) => {
                return Update::Read {
                    result: Box::new(Err(read_failure(error))),
                    fresh: Some(Err(error)),
                };
            }
        }
    } else {
        row.clone()
    };
    if requested.content_sha256.is_none()
        || requested.connected_count != 1
        || requested.connection_epoch.is_none()
        || requested.hid_topology.is_none()
    {
        let error = if requested.connected_count > 1 {
            CapabilityError::TargetAmbiguous
        } else {
            CapabilityError::TargetInvalid
        };
        return Update::Read {
            result: Box::new(Err(read_failure(error))),
            fresh: Some(Ok(Box::new(requested))),
        };
    }
    let result = match ctx {
        Some(ctx) => rigpanel_platform::controls_for_settings_with(ctx, &requested),
        None => Err(CapabilityError::GrantUnavailable),
    }
    .map_err(ReadFailure::dispatched);
    match refresh_device(ctx, &row.plugin_id) {
        Ok(current) => Update::Read {
            result: Box::new(result.and_then(|controls| {
                confirm_settings(controls, &requested, &current).map_err(read_failure)
            })),
            fresh: Some(Ok(Box::new(current))),
        },
        Err(error) => Update::Read {
            result: Box::new(result.and(Err(read_failure(error)))),
            fresh: Some(Err(error)),
        },
    }
}

fn read_failure(error: CapabilityError) -> ReadFailure {
    ReadFailure {
        dispatched: false,
        error,
    }
}

fn confirm_settings(
    mut controls: Controls,
    requested: &ModelRow,
    current: &ModelRow,
) -> Result<Controls, CapabilityError> {
    let valid =
        controls.binding.matches_external_read(requested) && matches_read(requested, current);
    if !valid {
        discard_route(&mut controls);
    } else if !controls.binding.matches_external_read(current) {
        discard_write_authority(&mut controls);
    }
    if !controls.direct_permissions.read {
        if current.content_sha256 != requested.content_sha256 {
            return Err(CapabilityError::PermissionDenied);
        }
        if current.connected_count > 1 {
            return Err(CapabilityError::TargetAmbiguous);
        }
        if current.connection_epoch != requested.connection_epoch
            || current.hid_topology.is_none()
            || current.hid_topology != requested.hid_topology
        {
            return Err(CapabilityError::TargetInvalid);
        }
        return Err(CapabilityError::PermissionDenied);
    }
    Ok(controls)
}

fn matches_read(before: &ModelRow, after: &ModelRow) -> bool {
    ReadEvidence::capture(before, Scope::Read).is_some_and(|proof| proof.matches(after))
}

pub(super) fn check_write_readback(
    requested: &ModelRow,
    current: Result<&ModelRow, CapabilityError>,
) -> Result<(), CapabilityError> {
    let current = current?;
    if current.plugin_id != requested.plugin_id
        || current.content_sha256 != requested.content_sha256
    {
        return Err(CapabilityError::PermissionDenied);
    }
    if current.connected_count > 1 {
        return Err(CapabilityError::TargetAmbiguous);
    }
    if !same_physical_connection(requested, current)
        || current.hid_topology.is_none()
        || current.hid_topology != requested.hid_topology
    {
        return Err(CapabilityError::TargetInvalid);
    }
    if !matches_read(requested, current) {
        return Err(CapabilityError::PermissionDenied);
    }
    Ok(())
}

fn same_physical_connection(requested: &ModelRow, current: &ModelRow) -> bool {
    (current.vendor_id, current.product_id) == (requested.vendor_id, requested.product_id)
        && current.connected
        && current.connected_count == 1
        && current.connection_epoch.is_some()
        && current.connection_epoch == requested.connection_epoch
}

fn lost_shared_connection(
    previous: &ModelRow,
    current: Result<&ModelRow, CapabilityError>,
) -> bool {
    if previous.content_sha256.is_none()
        || previous.connected_count != 1
        || previous.connection_epoch.is_none()
    {
        return false;
    }
    match current {
        Ok(row) => {
            (row.vendor_id, row.product_id) == (previous.vendor_id, previous.product_id)
                && !same_physical_connection(previous, row)
        }
        Err(CapabilityError::EnumerationFailed | CapabilityError::TargetAmbiguous) => true,
        Err(_) => false,
    }
}

fn invalidated_target(
    previous: &ModelRow,
    current: Result<&ModelRow, CapabilityError>,
) -> Option<TargetStateUnknown> {
    if lost_shared_connection(previous, current) {
        return Some(TargetStateUnknown::for_model(previous));
    }
    let current = current.ok()?;
    let hid_interface = previous.hid_interface?;
    // Multiple packages can share the same PnP collection evidence.
    (same_physical_connection(previous, current)
        && current.hid_interface == Some(hid_interface)
        && previous.hid_topology.is_some()
        && previous.hid_topology != current.hid_topology)
        .then(|| TargetStateUnknown {
            hid_interface: Some(hid_interface),
            ..TargetStateUnknown::for_model(previous)
        })
}

pub(super) fn discard_route(controls: &mut Controls) {
    discard_write_authority(controls);
    controls.readings.clear();
    controls.descriptors.clear();
    controls.direct_permissions = Default::default();
    controls.custom_readings.clear();
    controls.custom_descriptors.clear();
}

pub(super) fn discard_write_authority(controls: &mut Controls) {
    controls.writable.clear();
    controls.custom_writable.clear();
}

pub(super) fn fixed_inspection(
    ctx: Option<&rigpanel_platform::PlatformContext>,
    row: &ModelRow,
) -> Update {
    let result = ReadEvidence::capture(row, Scope::Inspect)
        .ok_or(CapabilityError::PermissionDenied)
        .and_then(|proof| {
            let ctx = ctx.ok_or(CapabilityError::GrantUnavailable)?;
            let report = rigpanel_platform::inspect_direct_for_model_with(ctx, row)?;
            match report.observations.as_slice() {
                [
                    ObservedState {
                        capability: CapabilityId::DeviceFirmwareVersion,
                        selector: None,
                        result: Observation::Known(value),
                    },
                ] if report.total == 1 => {
                    FirmwareVersion::try_from(value).map(|version| (version, proof))
                }
                _ => Err(CapabilityError::InvalidResponse),
            }
        });
    let current = refresh_device(ctx, &row.plugin_id).map(Box::new);
    Update::Inspected { result, current }
}

pub(super) fn firmware_is_current(
    readback: &FirmwareReadback,
    current: Result<&ModelRow, CapabilityError>,
) -> bool {
    current.is_ok_and(|current| readback.1.matches(current))
}

impl SettingsPanel {
    pub(super) fn watch_readbacks(&mut self, window: &Window, cx: &mut Context<Self>) {
        #[cfg(test)]
        if self.fixture.is_some() && self.row.plugin_id.starts_with("fixture.") {
            return;
        }
        if self.row.content_sha256.is_none()
            || self.device_busy()
            || self.consent_open
            || self.readback_watch.is_some()
            || (self.controls.is_none() && self.inspected_firmware.is_none())
        {
            return;
        }
        let id = self.row.plugin_id.clone();
        #[cfg(test)]
        let synthetic = self.fixture.is_some();
        let Some(platform_ctx) = self.platform_ctx.clone() else {
            return;
        };
        let Ok(bus) = platform_ctx.event_bus() else {
            return;
        };
        let subscription = bus.subscribe();
        let executor = cx.background_executor().clone();
        self.readback_watch = Some(cx.spawn_in(window, async move |view, cx| {
            while let Some(event) = subscription.next_event().await {
                if matches!(
                    event.kind,
                    KernelEventKind::PluginsDirectory
                        | KernelEventKind::DirectoryOverflow { plugins: true }
                        | KernelEventKind::DirectoryError { plugins: true }
                        | KernelEventKind::DirectoryParentReplaced { plugins: true }
                ) {
                    platform_ctx.invalidate_plugin_cache();
                }
                let id_for_task = id.clone();
                let ctx_for_task = platform_ctx.clone();
                let current = executor
                    .spawn(async move {
                        #[cfg(test)]
                        if synthetic {
                            return super::smoke::refresh_custom_model(&id_for_task);
                        }
                        refresh_device(Some(&ctx_for_task), &id_for_task)
                    })
                    .await;
                let Ok(keep_watching) = view.update_in(cx, |view, window, cx| {
                    if view.reconcile_readbacks(current, cx) {
                        view.focus.focus(window, cx);
                        view.device_status.notice = Some(Notice::error(
                            "设备值已清除",
                            if view.can_read() {
                                "连接或授权信息已变化，请重新读取设备设置。"
                            } else {
                                "连接、插件或授权信息已变化，请返回设备列表确认。"
                            }
                            .into(),
                        ));
                        cx.notify();
                    }
                    let keep = view.row.content_sha256.is_some()
                        && !view.device_busy()
                        && !view.consent_open
                        && (view.controls.is_some() || view.inspected_firmware.is_some());
                    if !keep && let Some(task) = view.readback_watch.take() {
                        task.detach();
                    }
                    keep
                }) else {
                    break;
                };
                if !keep_watching {
                    break;
                }
            }
        }));
    }

    pub(super) fn reconcile_readbacks(
        &mut self,
        current: Result<ModelRow, CapabilityError>,
        cx: &mut Context<Self>,
    ) -> bool {
        if let Some(target) = invalidated_target(&self.row, current.as_ref().map_err(|&err| err)) {
            cx.emit(target);
        }
        let Ok(current) = current else {
            let had_readbacks = self.controls.is_some() || self.inspected_firmware.is_some();
            self.invalidate_readings();
            self.inspected_firmware = None;
            self.connection_unverified = true;
            self.single_target = false;
            return had_readbacks;
        };
        let lost_firmware = self
            .inspected_firmware
            .as_ref()
            .is_some_and(|reading| !firmware_is_current(reading, Ok(&current)));
        if lost_firmware {
            self.inspected_firmware = None;
        }
        let mut lost_settings = false;
        let loaded = self
            .controls
            .as_ref()
            .is_some_and(|controls| controls.direct_permissions.read);
        if loaded && !matches_read(&self.row, &current) {
            self.invalidate_readings();
            lost_settings = true;
        } else if loaded && let Some(controls) = &mut self.controls {
            let skip = {
                #[cfg(test)]
                {
                    self.fixture.is_some()
                }
                #[cfg(not(test))]
                {
                    false
                }
            };
            if !skip && !controls.binding.matches_external_read(&current) {
                discard_write_authority(controls);
            }
        }
        let display_state_changed = self.connected != current.connected
            || self.row.connected_count != current.connected_count
            || self.row.direct_permissions != current.direct_permissions;
        self.adopt_current_model(current);
        if display_state_changed {
            cx.notify();
        }
        lost_firmware || lost_settings
    }
}

#[cfg(test)]
mod tests {
    use super::{
        CapabilityError, check_write_readback, invalidated_target, lost_shared_connection,
    };
    use crate::panel::smoke::model;
    use rigpanel_platform::{
        ConnectionEpoch, DeviceCategory, DirectAuthorizationEpoch, HidTopologyEpoch, PowerSource,
    };

    #[test]
    fn missing_interface_evidence_discards_only_caches_for_that_interface() {
        let mut previous = model(
            "fixture.first",
            "Synthetic",
            DeviceCategory::DacAmp,
            PowerSource::WiredOnly,
            1,
            false,
        );
        previous.content_sha256 = Some("1".repeat(64));
        previous.hid_interface = Some(3);
        previous.hid_topology = Some(HidTopologyEpoch::fixture([1, 1, 2, 1, 3, 1, 0, 0]));
        let mut unproven = previous.clone();
        unproven.hid_topology = None;

        let mut same_interface = previous.clone();
        same_interface.plugin_id = "fixture.same-interface".into();
        same_interface.content_sha256 = Some("2".repeat(64));
        let mut other_interface = same_interface.clone();
        other_interface.plugin_id = "fixture.other-interface".into();
        other_interface.hid_interface = Some(4);
        other_interface.hid_topology = Some(HidTopologyEpoch::fixture([1, 1, 4, 1, 5, 1, 0, 0]));

        let mut rebuilt = previous.clone();
        rebuilt.hid_topology = Some(HidTopologyEpoch::fixture([1, 1, 2, 1, 3, 2, 0, 0]));
        for current in [&unproven, &rebuilt] {
            let target = invalidated_target(&previous, Ok(current))
                .expect("an observed evidence loss must invalidate its interface");
            assert!(target.affects(&same_interface));
            assert!(!target.affects(&other_interface));
        }
        assert!(invalidated_target(&previous, Ok(&previous)).is_none());
    }

    #[test]
    fn late_write_readback_cannot_refresh_settings_on_another_connection_or_grant() {
        let mut requested = model(
            "fixture.write-evidence",
            "Synthetic",
            DeviceCategory::DacAmp,
            PowerSource::WiredOnly,
            1,
            false,
        );
        requested.content_sha256 = Some("1".repeat(64));
        requested.hid_topology = Some(HidTopologyEpoch::fixture([1, 1, 2, 1, 3, 1, 0, 0]));
        requested.direct_permissions.settings.read = true;
        requested.direct_read_authorization = Some(DirectAuthorizationEpoch::fixture(1));
        let check = |current| check_write_readback(&requested, current);
        assert_eq!(check(Ok(&requested)), Ok(()));

        let mut reconnected = requested.clone();
        reconnected.connection_epoch = Some(ConnectionEpoch::fixture(2));
        assert_eq!(check(Ok(&reconnected)), Err(CapabilityError::TargetInvalid));
        assert!(lost_shared_connection(&requested, Ok(&reconnected)));

        let mut ambiguous = requested.clone();
        ambiguous.connected_count = 2;
        assert_eq!(check(Ok(&ambiguous)), Err(CapabilityError::TargetAmbiguous));
        assert!(lost_shared_connection(&requested, Ok(&ambiguous)));

        let mut missing_collection = requested.clone();
        missing_collection.hid_topology = None;
        assert_eq!(
            check(Ok(&missing_collection)),
            Err(CapabilityError::TargetInvalid)
        );
        assert_eq!(
            check(Err(CapabilityError::EnumerationFailed)),
            Err(CapabilityError::EnumerationFailed)
        );
        assert!(lost_shared_connection(
            &requested,
            Err(CapabilityError::EnumerationFailed)
        ));
        assert!(!lost_shared_connection(&requested, Ok(&missing_collection)));

        let mut replaced = requested.clone();
        replaced.content_sha256 = Some("2".repeat(64));
        assert_eq!(check(Ok(&replaced)), Err(CapabilityError::PermissionDenied));
        assert!(!lost_shared_connection(&requested, Ok(&replaced)));

        let mut renewed = requested.clone();
        renewed.direct_read_authorization = Some(DirectAuthorizationEpoch::fixture(2));
        assert_eq!(check(Ok(&renewed)), Err(CapabilityError::PermissionDenied));

        let mut inspect_changed = requested.clone();
        inspect_changed.direct_inspect_authorization = Some(DirectAuthorizationEpoch::fixture(2));
        inspect_changed.direct_authorization = Some(DirectAuthorizationEpoch::fixture(2));
        assert_eq!(check(Ok(&inspect_changed)), Ok(()));
    }
}
