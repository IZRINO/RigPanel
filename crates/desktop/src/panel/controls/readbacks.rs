use gpui_kit::{prelude::*, *};
use rigpanel_platform::{FirmwareVersion, KernelEventKind, Observation, ObservedState};

pub(super) use super::state::check_write_readback;
use super::state::{discard_route, discard_write_authority, matches_read};
use super::{
    CapabilityError, CapabilityId, Controls, ModelRow, ReadFailure, SettingsPanel, Update,
    refresh_device,
};
use crate::panel::readbacks::{ReadEvidence, Scope};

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

pub(super) fn read_failure(error: CapabilityError) -> ReadFailure {
    ReadFailure::preflight(error)
}

pub(super) fn confirm_settings(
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

pub(super) use super::state::firmware_is_current as is_firmware_current;

impl SettingsPanel {
    pub(super) fn watch_readbacks(&mut self, window: &Window, cx: &mut Context<Self>) {
        #[cfg(test)]
        if self.fixture.is_some() && self.state.row.plugin_id.starts_with("fixture.") {
            return;
        }
        if self.state.row.content_sha256.is_none()
            || self.device_busy()
            || self.state.consent_open
            || self.readback_watch.is_some()
            || (self.state.controls.is_none() && self.state.inspected_firmware.is_none())
        {
            return;
        }
        let id = self.state.row.plugin_id.clone();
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
                            return super::smoke::refresh_custom_model(&ctx_for_task, &id_for_task);
                        }
                        refresh_device(Some(&ctx_for_task), &id_for_task)
                    })
                    .await;
                let Ok(keep_watching) = view.update_in(cx, |view, window, cx| {
                    if view.reconcile_readbacks(current, cx) {
                        view.focus.focus(window, cx);
                        view.state.device_status.notice = Some(super::state::StatusNotice::error(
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
                    let keep = view.state.row.content_sha256.is_some()
                        && !view.device_busy()
                        && !view.state.consent_open
                        && (view.state.controls.is_some()
                            || view.state.inspected_firmware.is_some());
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
        let skip_binding_check = {
            #[cfg(test)]
            {
                self.fixture.is_some()
            }
            #[cfg(not(test))]
            {
                false
            }
        };
        let outcome = self
            .state
            .reconcile_model_snapshot(current, skip_binding_check);
        if let Some(target) = outcome.invalidated_target {
            cx.emit(target);
        }
        if outcome.lost_settings || self.state.controls.is_none() {
            self.readback_watch = None;
            self.edit_timer = None;
            if outcome.lost_settings {
                self.scalars = super::scalars::ScalarDrafts::default();
                self.custom_inputs.clear();
                self.equalizer.clear_device();
            }
        }
        if outcome.display_state_changed {
            cx.notify();
        }
        outcome.lost_readbacks
    }
}
