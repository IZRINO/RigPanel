use gpui_kit::{
    component::{Disableable, IconName, Sizable, WindowExt, label::Label},
    prelude::*,
    *,
};
use rigpanel_platform::{
    ApplyResult, CapabilityError, CapabilityId, ControlPermissions, Controls, CustomSettingKey,
    CustomValue, EqCurve, GrantClass, LoadedPluginPresets, ModelRow, PatchSelector, SessionBinding,
    Setting,
    plugin_management::{self as plugins, DirectGrantPreview, ManagementError, PluginPermissions},
};
use rigpanel_presentation as text;
use std::time::Instant;

use crate::theme::{
    CAPTION, LH_CAPTION, LH_PAGE_TITLE, PAGE_TITLE, Palette, RADIUS_SHARP, display_font, mono_font,
    ui_font,
};

use super::{
    Notice,
    cards::{CardTelemetry, connection_label},
    debug_output::{DebugOutput, LiveFailure, LiveOperation, LiveOutcome},
    direct_consent, finish_live_debug, rail,
    readbacks::FirmwareReadback,
    selection::{Choice, ChoiceGroup},
    shell::{PageShell, back_button},
    start_live_debug,
};
use crate::theme::controls::{
    Button, NoticeBar, NoticeTone, busy_spinner, section_heading, topbar_success_badge,
};

mod custom;
mod equalizer;
mod readbacks;
mod scalars;
#[cfg(test)]
mod smoke;
mod state;
mod viewport;
mod workbench;
use custom::CustomInputs;
use equalizer::EqualizerEditor;
use scalars::ScalarDrafts;
#[cfg(test)]
pub(super) use smoke::record_direct_operation;
use state::{
    ApplyFailure, Channel, PresetChange, ReadFailure, ReadOutcome, SettingsState, StagedEdits,
    StatusNotice, Tab, Update, WriteFailureOutcome, WriteReadback, WriteReadbackOutcome,
    apply_failure, read_errors,
};
pub(super) use state::{ReadRecovery, TargetStateUnknown};
use viewport::DeviceViewport;
use workbench::WorkbenchState;

impl From<StatusNotice> for Notice {
    fn from(notice: StatusNotice) -> Self {
        if notice.error {
            Self::error(notice.title, notice.detail)
        } else {
            Self::info(notice.title, notice.detail)
        }
    }
}

actions!(
    rigpanel_settings,
    [RereadSettings, ExitSettings, SaveEqPreset, UndoEq, RedoEq]
);

pub(super) fn bind_keys(cx: &mut App) {
    let context = Some("RigPanelSettings");
    cx.bind_keys([
        KeyBinding::new("f5", RereadSettings, context),
        KeyBinding::new("ctrl-r", RereadSettings, context),
        KeyBinding::new("escape", ExitSettings, context),
        KeyBinding::new("ctrl-s", SaveEqPreset, context),
        KeyBinding::new("ctrl-z", UndoEq, context),
        KeyBinding::new("ctrl-y", RedoEq, context),
    ]);
}

pub(super) struct BackToDevices;

pub(super) struct ControlReadPermissionChanged {
    pub(super) current: Option<Box<ModelRow>>,
}

enum Command {
    ReadForeground {
        refresh_target: bool,
    },
    Inspect,
    PreviewDirect,
    SetDirectPermission {
        preview: Box<DirectGrantPreview>,
        selected: PluginPermissions,
    },
    Apply {
        binding: SessionBinding,
        expected: Setting,
        desired: Setting,
    },
    ApplyCustom {
        binding: SessionBinding,
        key: CustomSettingKey,
        expected: CustomValue,
        desired: CustomValue,
    },
    ReadIndexed {
        keys: Vec<(CapabilityId, PatchSelector)>,
    },
    ApplyIndexed {
        binding: SessionBinding,
        selector: PatchSelector,
        expected: Setting,
        desired: Setting,
    },
    LoadPresets,
    SavePreset {
        replacing: Option<String>,
        name: String,
        description: String,
        curve: EqCurve,
    },
    DeletePreset {
        name: String,
    },
}

impl Command {
    fn channel(&self) -> Channel {
        match self {
            Self::ReadForeground { .. }
            | Self::Inspect
            | Self::PreviewDirect
            | Self::SetDirectPermission { .. }
            | Self::Apply { .. }
            | Self::ApplyCustom { .. }
            | Self::ReadIndexed { .. }
            | Self::ApplyIndexed { .. } => Channel::Device,
            Self::LoadPresets | Self::SavePreset { .. } | Self::DeletePreset { .. } => {
                Channel::Presets
            }
        }
    }

    fn pending(&self) -> &'static str {
        match self {
            Self::ReadForeground { .. } | Self::ReadIndexed { .. } => "正在读取设备设置…",
            Self::Inspect => "正在检查固件…",
            Self::PreviewDirect => "正在核对控制权限范围…",
            Self::SetDirectPermission { .. } => "正在更新设备控制权限…",
            Self::Apply { .. } | Self::ApplyCustom { .. } | Self::ApplyIndexed { .. } => {
                "正在同步设备…"
            }
            Self::LoadPresets => "正在读取本地预设…",
            Self::SavePreset { .. } => "正在保存自定义预设…",
            Self::DeletePreset { .. } => "正在删除自定义预设…",
        }
    }

    fn execute(self, ctx: Option<&rigpanel_platform::PlatformContext>, row: &ModelRow) -> Update {
        use rigpanel_platform as platform;
        let id = &row.plugin_id;
        let expected_sha256 = row.content_sha256.as_deref();
        match self {
            Self::ReadForeground { refresh_target } => {
                readbacks::read_device(ctx, row, refresh_target)
            }
            Self::Inspect => readbacks::fixed_inspection(ctx, row),
            Self::PreviewDirect => Update::DirectPreview(
                ctx.ok_or(ManagementError::LocalData)
                    .and_then(|ctx| {
                        expected_sha256
                            .ok_or(ManagementError::PluginUnavailable)
                            .and_then(|hash| plugins::preview_direct_grant_with(ctx, id, hash))
                    })
                    .map(Box::new),
            ),
            Self::SetDirectPermission { preview, selected } => {
                let result = ctx
                    .ok_or(ManagementError::LocalData)
                    .and_then(|ctx| plugins::set_direct_permissions_with(ctx, &preview, selected));
                Update::DirectPermission {
                    result,
                    current: refresh_device(ctx, id).map(Box::new),
                }
            }
            Self::Apply {
                binding,
                expected,
                desired,
            } => {
                let result = match ctx {
                    Some(ctx) => {
                        platform::apply_setting_with(ctx, &binding, expected, desired.clone())
                    }
                    None => Err(CapabilityError::GrantUnavailable),
                };
                Update::Applied {
                    setting: desired,
                    write: observe_write_readback(ctx, row, result),
                }
            }
            Self::ApplyCustom {
                binding,
                key,
                expected,
                desired,
            } => Update::CustomApplied {
                write: observe_write_readback(
                    ctx,
                    row,
                    match ctx {
                        Some(ctx) => platform::apply_custom_setting_with(
                            ctx,
                            &binding,
                            &key,
                            &expected,
                            desired.clone(),
                        ),
                        None => Err(CapabilityError::GrantUnavailable),
                    },
                ),
                key,
                value: desired,
            },
            Self::ReadIndexed { keys } => {
                let result = match ctx {
                    Some(ctx) => platform::read_indexed_settings_with(ctx, row, keys),
                    None => Err(CapabilityError::GrantUnavailable),
                }
                .map_err(ReadFailure::dispatched);
                match refresh_device(ctx, id) {
                    Ok(current) => Update::IndexedRead {
                        result: Box::new(result.and_then(|controls| {
                            readbacks::confirm_settings(controls, row, &current)
                                .map_err(readbacks::read_failure)
                        })),
                        fresh: Some(Ok(Box::new(current))),
                    },
                    Err(error) => Update::IndexedRead {
                        result: Box::new(result.and(Err(readbacks::read_failure(error)))),
                        fresh: Some(Err(error)),
                    },
                }
            }
            Self::ApplyIndexed {
                binding,
                selector,
                expected,
                desired,
            } => {
                let result = match ctx {
                    Some(ctx) => platform::apply_indexed_setting_with(
                        ctx,
                        &binding,
                        selector.clone(),
                        expected,
                        desired.clone(),
                    ),
                    None => Err(CapabilityError::GrantUnavailable),
                };
                Update::IndexedApplied {
                    selector,
                    setting: desired,
                    write: observe_write_readback(ctx, row, result),
                }
            }
            Self::LoadPresets => Update::Presets {
                changed: PresetChange::Load,
                result: load_presets_for_row(ctx, row),
            },
            Self::SavePreset {
                replacing,
                name,
                description,
                curve,
            } => Update::Presets {
                result: ctx.ok_or(CapabilityError::SettingsStorage).and_then(|ctx| {
                    let result = if let Some(hash) = expected_sha256 {
                        platform::save_plugin_user_preset_with(
                            ctx,
                            id,
                            hash,
                            replacing.as_deref(),
                            &name,
                            &description,
                            curve,
                        )
                    } else {
                        platform::save_user_preset_with(
                            ctx,
                            id,
                            replacing.as_deref(),
                            &name,
                            &description,
                            curve,
                        )
                    };
                    result.and_then(|_| load_presets_for_row(Some(ctx), row))
                }),
                changed: PresetChange::Save(name),
            },
            Self::DeletePreset { name } => Update::Presets {
                result: ctx.ok_or(CapabilityError::SettingsStorage).and_then(|ctx| {
                    let result = if let Some(hash) = expected_sha256 {
                        platform::delete_plugin_user_preset_with(ctx, id, hash, &name)
                    } else {
                        platform::delete_user_preset_with(ctx, id, &name)
                    };
                    result.and_then(|_| load_presets_for_row(Some(ctx), row))
                }),
                changed: PresetChange::Delete(name),
            },
        }
    }
}

fn load_presets_for_row(
    ctx: Option<&rigpanel_platform::PlatformContext>,
    row: &ModelRow,
) -> Result<LoadedPluginPresets, CapabilityError> {
    let ctx = ctx.ok_or(CapabilityError::SettingsStorage)?;
    if let Some(hash) = row.content_sha256.as_deref() {
        rigpanel_platform::load_plugin_presets_with_status_for(ctx, &row.plugin_id, hash)
    } else {
        rigpanel_platform::load_presets_with(ctx, &row.plugin_id).map(|presets| {
            LoadedPluginPresets {
                presets,
                custom_error: None,
            }
        })
    }
}

fn refresh_device(
    ctx: Option<&rigpanel_platform::PlatformContext>,
    plugin_id: &str,
) -> Result<ModelRow, CapabilityError> {
    let ctx = ctx.ok_or(CapabilityError::EnumerationFailed)?;
    let snapshot = rigpanel_platform::refresh_with(ctx).map_err(|error| match error {
        rigpanel_platform::PlatformError::Worker(error) => error,
        _ => CapabilityError::EnumerationFailed,
    })?;
    snapshot
        .devices
        .into_iter()
        .find(|current| current.plugin_id == plugin_id)
        .ok_or(CapabilityError::TargetInvalid)
}

fn live_result(update: &Update) -> Option<LiveOutcome> {
    match update {
        Update::Inspected { result, current } => Some(
            match result {
                Ok(reading)
                    if readbacks::is_firmware_current(
                        reading,
                        current.as_deref().map_err(|&error| error),
                    ) =>
                {
                    Ok(())
                }
                Ok(_) => Err(CapabilityError::TargetInvalid),
                Err(error) => Err(*error),
            }
            .into(),
        ),
        Update::Read { result, .. } => Some(
            match result.as_ref() {
                Ok(controls) if !controls.direct_permissions.read => {
                    Err(CapabilityError::PermissionDenied)
                }
                Ok(controls) => read_errors(controls).next().map_or(Ok(()), Err),
                Err(failure) => Err(failure.error),
            }
            .into(),
        ),
        Update::Applied { write, .. }
        | Update::CustomApplied { write, .. }
        | Update::IndexedApplied { write, .. } => Some(match write.visible_result() {
            Ok(ApplyResult::Applied | ApplyResult::AlreadySet) => LiveOutcome::Succeeded,
            Ok(ApplyResult::Unconfirmed) => LiveOutcome::Failed(LiveFailure::Unconfirmed),
            Err(error) => Err(error).into(),
        }),
        _ => None,
    }
}

fn observe_write_readback(
    ctx: Option<&rigpanel_platform::PlatformContext>,
    row: &ModelRow,
    result: Result<ApplyResult, CapabilityError>,
) -> WriteReadback {
    if row.content_sha256.is_none() {
        return WriteReadback::without_snapshot(result);
    }
    let current = refresh_device(ctx, &row.plugin_id).map(Box::new);
    let stale = match result {
        Ok(ApplyResult::Applied | ApplyResult::AlreadySet) => {
            readbacks::check_write_readback(row, current.as_deref().map_err(|&e| e)).err()
        }
        Ok(ApplyResult::Unconfirmed) | Err(_) => None,
    };
    WriteReadback {
        result,
        current: Some(current),
        stale,
    }
}

type StageBoundsCell = std::rc::Rc<std::cell::Cell<Option<(f32, f32, f32, f32)>>>;

pub(super) struct SettingsPanel {
    state: SettingsState,
    focus: FocusHandle,
    connection: &'static str,
    edit_timer: Option<Task<()>>,
    scalars: ScalarDrafts,
    custom_inputs: CustomInputs,
    readback_watch: Option<Task<()>>,
    equalizer: EqualizerEditor,
    viewport: DeviceViewport,
    workbench: WorkbenchState,
    surface_images: super::illustrations::SurfaceImages,
    surface_focus: FocusHandle,
    surface_stage_bounds: StageBoundsCell,
    surface_load_revision: u64,
    surface_images_released: bool,
    _surface_load_task: Option<Task<()>>,
    debug_output: Entity<DebugOutput>,
    platform_ctx: Option<rigpanel_platform::PlatformContext>,
    #[cfg(test)]
    fixture: Option<smoke::Fixture>,
}

impl EventEmitter<BackToDevices> for SettingsPanel {}
impl EventEmitter<ControlReadPermissionChanged> for SettingsPanel {}
impl EventEmitter<TargetStateUnknown> for SettingsPanel {}

impl SettingsPanel {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn new(
        device: &ModelRow,
        firmware: Option<FirmwareReadback>,
        prompt_on_entry: bool,
        debug_output: Entity<DebugOutput>,
        recovery: ReadRecovery,
        platform_ctx: Option<rigpanel_platform::PlatformContext>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut view =
            Self::initial_view(device, firmware, debug_output, recovery, platform_ctx, cx);
        view.activate(prompt_on_entry, window, cx);
        view
    }

    fn initial_view(
        device: &ModelRow,
        firmware: Option<FirmwareReadback>,
        debug_output: Entity<DebugOutput>,
        recovery: ReadRecovery,
        platform_ctx: Option<rigpanel_platform::PlatformContext>,
        cx: &App,
    ) -> Self {
        let mut workbench = WorkbenchState::default();
        workbench.refresh_domains(device, None);
        Self {
            state: SettingsState::new(device, firmware, recovery),
            focus: cx.focus_handle(),
            connection: connection_label(device),
            edit_timer: None,
            scalars: ScalarDrafts::default(),
            custom_inputs: CustomInputs::default(),
            readback_watch: None,
            equalizer: EqualizerEditor::new(device.package_presets_declared),
            viewport: DeviceViewport::new(cx),
            workbench,
            surface_images: super::illustrations::SurfaceImages::default(),
            surface_focus: cx.focus_handle(),
            surface_stage_bounds: std::rc::Rc::new(std::cell::Cell::new(None)),
            surface_load_revision: 0,
            surface_images_released: false,
            _surface_load_task: None,
            debug_output,
            platform_ctx,
            #[cfg(test)]
            fixture: None,
        }
    }

    fn activate(&mut self, prompt_on_entry: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.focus.focus(window, cx);
        self.start_viewport_load(window, cx);
        self.start_input_surface_load(window, cx);
        if self.has_equalizer() {
            self.begin(Command::LoadPresets, window, cx);
        }
        if self.state.recovery.required(&self.state.row) {
            self.show_recovery_notice();
        } else if self.can_read() && self.state.single_target && !self.state.connection_unverified {
            self.state.inspect_on_entry =
                self.state.inspected_firmware.is_none() && self.can_inspect();
            self.dispatch(
                Command::ReadForeground {
                    refresh_target: false,
                },
                self.can_read_direct_settings()
                    .then_some(LiveOperation::Read),
                window,
                cx,
            );
        } else if self.state.inspected_firmware.is_none() && self.can_inspect() {
            self.begin(Command::Inspect, window, cx);
        } else if prompt_on_entry
            && self.state.single_target
            && self.state.row.direct_available.settings.read
        {
            cx.defer_in(window, |view, window, cx| {
                view.ask_direct(window, cx);
            });
        }
        self.watch_readbacks(window, cx);
    }

    fn show_recovery_notice(&mut self) {
        self.state.show_recovery_notice();
    }

    fn start_input_surface_load(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.surface_images_released = false;
        let Some(sha256) = self.state.row.content_sha256.clone() else {
            return;
        };
        let Some(platform_ctx) = self.platform_ctx.clone() else {
            return;
        };
        let plugin_id = self.state.row.plugin_id.clone();
        self.surface_load_revision = self.surface_load_revision.wrapping_add(1);
        let revision = self.surface_load_revision;
        let svg_renderer = cx.svg_renderer();
        let work = cx.background_executor().spawn(async move {
            let loaded = rigpanel_platform::load_plugin_input_surface_with(
                &platform_ctx,
                &plugin_id,
                &sha256,
            )?;
            let decoded: Vec<_> = loaded
                .view_images
                .into_iter()
                .filter_map(|view_img| {
                    let key = (
                        format!("{}#{}", plugin_id, view_img.view_id),
                        sha256.clone(),
                    );
                    super::illustrations::decode_raw_image(
                        key,
                        view_img.format,
                        view_img.width,
                        view_img.height,
                        view_img.bytes,
                        &svg_renderer,
                    )
                })
                .collect();
            Some((loaded.surface, loaded.onboard_macro, decoded))
        });
        self._surface_load_task = Some(cx.spawn_in(window, async move |view, cx| {
            let outcome = work.await;
            let _ = view.update_in(cx, |view, _, cx| {
                if view.surface_load_revision != revision {
                    if let Some((_, _, decoded)) = outcome {
                        for (_, image, _) in decoded {
                            cx.drop_image(image, None);
                        }
                    }
                    return;
                }
                if let Some((surface, onboard_macro, decoded)) = outcome {
                    view.workbench.fallback_to_line_art =
                        !surface.views.is_empty() && decoded.is_empty();
                    for (key, image, bytes) in decoded {
                        view.surface_images.insert(key, image, bytes, cx);
                    }
                    view.workbench.set_input_surface(
                        Some(surface),
                        onboard_macro,
                        &view.state.row,
                        view.state.controls.as_ref(),
                    );
                    cx.notify();
                }
            });
        }));
    }

    pub(in crate::panel) fn release_surface_images(&mut self, cx: &mut Context<Self>) {
        self.surface_load_revision = self.surface_load_revision.wrapping_add(1);
        let had_task = self._surface_load_task.take().is_some();
        let had_images = self.surface_images.release_all(cx);
        if had_task || had_images {
            self.surface_images_released = true;
        }
    }

    pub(in crate::panel) fn reload_surface_images_if_needed(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.surface_images_released {
            self.surface_images_released = false;
            self.start_input_surface_load(window, cx);
        }
    }

    fn read_indexed_keys(
        &mut self,
        keys: Vec<(CapabilityId, PatchSelector)>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if keys.is_empty() || self.finishing_settings() || !self.can_read() {
            return;
        }
        self.dispatch(
            Command::ReadIndexed { keys },
            Some(LiveOperation::Read),
            window,
            cx,
        );
    }

    fn apply_indexed_setting(
        &mut self,
        selector: PatchSelector,
        expected: Setting,
        desired: Setting,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let cap = desired.capability();
        if self.finishing_settings() || !self.state.can_read_direct_settings() {
            return;
        }
        let binding = self
            .workbench
            .indexed_bindings
            .get(&(cap, selector.clone()))
            .cloned()
            .or_else(|| self.state.controls.as_ref().map(|c| c.binding.clone()));
        let Some(binding) = binding else {
            return;
        };
        self.dispatch(
            Command::ApplyIndexed {
                binding,
                selector,
                expected,
                desired,
            },
            Some(LiveOperation::Apply),
            window,
            cx,
        );
    }

    fn can_read_direct_settings(&self) -> bool {
        self.state.can_read_direct_settings()
    }

    fn can_read(&self) -> bool {
        self.state.can_read()
    }

    fn can_inspect(&self) -> bool {
        self.state.can_inspect()
    }

    fn has_live_settings(&self) -> bool {
        self.state.has_live_settings()
    }

    fn has_standard_scalars(&self) -> bool {
        self.state.has_standard_scalars()
    }

    fn has_adjust_tab(&self) -> bool {
        self.state.has_adjust_tab()
    }

    fn has_equalizer(&self) -> bool {
        self.state.has_equalizer()
    }

    fn shows_quick_eq(&self) -> bool {
        self.state.shows_quick_eq()
    }

    pub(super) fn card_telemetry(&self) -> CardTelemetry {
        if let Some(controls) = &self.state.controls
            && !self.state.needs_read
            && !self.state.recovery.required(&self.state.row)
        {
            CardTelemetry::from_controls(
                &self.state.row,
                controls,
                self.equalizer
                    .state
                    .presets_loaded
                    .then_some(self.equalizer.state.presets.as_slice()),
            )
        } else {
            CardTelemetry::default()
        }
    }

    pub(super) fn plugin_id(&self) -> &str {
        &self.state.row.plugin_id
    }

    pub(super) fn blocks_exit(&self) -> bool {
        self.state.blocks_exit()
    }

    pub(super) fn firmware_readback(&self) -> Option<FirmwareReadback> {
        self.state
            .inspected_firmware
            .as_ref()
            .filter(|(_, evidence)| evidence.matches(&self.state.row))
            .cloned()
    }

    fn device_busy(&self) -> bool {
        self.state.device_busy()
    }

    fn preset_busy(&self) -> bool {
        self.state.preset_busy()
    }

    fn can_start(&self, command: &Command) -> bool {
        self.state.can_start(command.channel())
    }

    fn begin(&mut self, command: Command, window: &Window, cx: &mut Context<Self>) {
        let live = match command {
            Command::Apply { .. } => Some(LiveOperation::Apply),
            Command::Inspect => Some(LiveOperation::Inspect),
            _ => None,
        };
        self.dispatch(command, live, window, cx);
    }

    fn dispatch(
        &mut self,
        command: Command,
        live: Option<LiveOperation>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let channel = command.channel();
        let discard_drafts = matches!(
            command,
            Command::ReadForeground { .. } | Command::SetDirectPermission { .. }
        );
        let saving_presets = matches!(
            command,
            Command::SavePreset { .. } | Command::DeletePreset { .. }
        );
        if !self
            .state
            .begin_channel(channel, command.pending(), saving_presets, discard_drafts)
        {
            return;
        }
        let ticket = live.map(|operation| start_live_debug(&self.debug_output, operation, cx));
        if matches!(channel, Channel::Device) {
            self.readback_watch = None;
        }
        if discard_drafts {
            self.edit_timer = None;
            self.custom_inputs.clear();
        }
        let row = self.state.row.clone();
        let recovery_row = row.clone();
        let recovery = self.state.recovery.clone();
        let manual_read = matches!(
            command,
            Command::ReadForeground {
                refresh_target: true,
            }
        );
        #[cfg(test)]
        let fixture = self.fixture.clone();
        let platform_ctx = self.platform_ctx.clone();
        let work = cx.background_executor().spawn(async move {
            #[cfg(test)]
            if let Some(fixture) = fixture {
                return fixture.execute(command, &row, platform_ctx.as_ref());
            }
            command.execute(platform_ctx.as_ref(), &row)
        });
        cx.spawn_in(window, async move |view, cx| {
            let update = work.await;
            recovery.observe(&recovery_row, &update, manual_read);
            let _ = view.update_in(cx, |view, window, cx| {
                view.state.finish_channel(channel);
                if let (Some(ticket), Some(result)) = (ticket, live_result(&update)) {
                    finish_live_debug(&view.debug_output, ticket, result, cx);
                }
                if update.state_unknown() {
                    view.state.inspected_firmware = None;
                    cx.emit(TargetStateUnknown::for_model(&view.state.row));
                }
                view.update_settings(update, window, cx);
                view.watch_readbacks(window, cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn update_settings(&mut self, update: Update, window: &mut Window, cx: &mut Context<Self>) {
        match update {
            Update::Read { result, fresh } => {
                if let Some(current) = fresh {
                    self.reconcile_readbacks(current.map(|row| *row), cx);
                }
                self.receive_readings(*result, window, cx);
                if std::mem::take(&mut self.state.inspect_on_entry) && self.can_inspect() {
                    self.begin(Command::Inspect, window, cx);
                }
            }
            Update::Inspected { result, current } => {
                let result = result.and_then(|reading| {
                    readbacks::is_firmware_current(
                        &reading,
                        current.as_deref().map_err(|&error| error),
                    )
                    .then_some(reading)
                    .ok_or(CapabilityError::TargetInvalid)
                });
                self.reconcile_readbacks(current.map(|row| *row), cx);
                self.state.inspected_firmware = None;
                match result {
                    Ok(reading) => self.state.inspected_firmware = Some(reading),
                    Err(err) => self.state.error("未能检查固件", err),
                }
            }
            Update::DirectPreview(result) => match result {
                Ok(preview) => self.confirm_direct(*preview, window, cx),
                Err(err) => {
                    self.state.device_status.notice =
                        Some(StatusNotice::error("未能核对控制权限", err.to_string()));
                }
            },
            Update::DirectPermission { result, current } => {
                let refreshed = current.as_ref().ok().cloned();
                self.reconcile_readbacks(current.map(|row| *row), cx);
                cx.emit(ControlReadPermissionChanged { current: refreshed });
                match result {
                    Ok(()) => {
                        self.state.device_status.notice = Some(StatusNotice::info(
                            "设备控制权限已更新",
                            if self.can_read_direct_settings() {
                                "重新读取可更新设备当前值。".into()
                            } else {
                                String::new()
                            },
                        ));
                    }
                    Err(err) => {
                        self.state.device_status.notice =
                            Some(StatusNotice::error("未能更新设备控制权限", err.to_string()));
                    }
                }
                if !self.state.row.custom_settings.is_empty() {
                    self.focus.focus(window, cx);
                }
            }
            Update::Applied { setting, write } => {
                if let Some(result) = self.receive_write_readback(write, window, cx) {
                    self.receive_write(setting, result, window, cx);
                }
            }
            Update::CustomApplied { key, value, write } => {
                self.state.pending_custom = None;
                if let Some(result) = self.receive_write_readback(write, window, cx) {
                    self.receive_custom_write(key, value, result, window, cx);
                }
            }
            Update::IndexedRead { result, fresh } => {
                if let Some(current) = fresh {
                    self.reconcile_readbacks(current.map(|row| *row), cx);
                }
                match *result {
                    Ok(controls) if controls.direct_permissions.read => {
                        self.workbench.ingest_controls(&self.state.row, &controls);
                    }
                    Ok(_) => {
                        self.state
                            .error("未能读取设备设置", CapabilityError::PermissionDenied);
                    }
                    Err(failure) => {
                        self.state.error("未能读取设备设置", failure.error);
                    }
                }
            }
            Update::IndexedApplied {
                selector,
                setting,
                write,
            } => {
                if let Some(result) = self.receive_write_readback(write, window, cx) {
                    if let Some(failure) = apply_failure(result) {
                        let msg = failure.notice.detail.clone();
                        self.workbench
                            .rollback_indexed_write(setting.capability(), selector, msg);
                        self.handle_write_failure(failure, result, window, cx);
                    } else {
                        let msg = match result {
                            Ok(ApplyResult::AlreadySet) => "已与设备一致".to_owned(),
                            _ => "已写入并读回确认".to_owned(),
                        };
                        self.workbench.confirm_indexed_write(selector, setting, msg);
                    }
                }
            }
            Update::Presets { changed, result } => match result {
                Ok(loaded) => {
                    self.equalizer.load_presets(loaded.presets);
                    self.state.preset_status.notice = match changed {
                        PresetChange::Load => None,
                        PresetChange::Save(name) => {
                            self.equalizer.saved(name);
                            Some(StatusNotice::info("自定义预设已保存到本机", String::new()))
                        }
                        PresetChange::Delete(name) => {
                            if self.equalizer.deleted(&name) {
                                self.restore_device_eq(window, cx);
                            }
                            Some(StatusNotice::info("自定义预设已删除", String::new()))
                        }
                    };
                    if let Some(err) = loaded.custom_error {
                        self.state.preset_error("未能读取本地预设", err);
                    }
                }
                Err(err) => {
                    let title = match changed {
                        PresetChange::Load if self.state.row.package_presets_declared => {
                            "未能读取插件附带的预设"
                        }
                        PresetChange::Load => "未能读取本地预设",
                        PresetChange::Save(_) => "未能保存自定义预设",
                        PresetChange::Delete(_) => "未能删除自定义预设",
                    };
                    self.state.preset_error(title, err);
                }
            },
        }
    }

    fn receive_write_readback(
        &mut self,
        write: WriteReadback,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Result<ApplyResult, CapabilityError>> {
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
        let (reconciled, outcome) = self.state.receive_write_readback(write, skip_binding_check);
        if let Some(target) = reconciled.invalidated_target {
            cx.emit(target);
        }
        if reconciled.lost_settings || self.state.controls.is_none() {
            self.readback_watch = None;
            self.edit_timer = None;
            if reconciled.lost_settings {
                self.scalars = ScalarDrafts::default();
                self.custom_inputs.clear();
                self.equalizer.clear_device();
                self.workbench.clear_readings();
            }
        }
        if reconciled.display_state_changed {
            cx.notify();
        }
        match outcome {
            WriteReadbackOutcome::Stale => {
                self.edit_timer = None;
                None
            }
            WriteReadbackOutcome::PermissionRevokedKeepRead => {
                self.edit_timer = None;
                self.scalars.reset_unapplied(window, cx);
                self.rebuild_custom_inputs(window, cx);
                None
            }
            WriteReadbackOutcome::Proceed(result) => Some(result),
        }
    }

    fn receive_write(
        &mut self,
        setting: Setting,
        result: Result<ApplyResult, CapabilityError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(failure) = apply_failure(result) {
            self.handle_write_failure(failure, result, window, cx);
            return;
        }

        if let Setting::Peq(curve) = &setting {
            self.equalizer.applied(curve, cx);
        } else {
            self.scalars.confirm_applied(&setting);
        }
        self.state.record_reading(setting.capability(), Ok(setting));
        self.scalars.reset_unstaged(&self.state.staged, window, cx);
        self.dispatch_staged(window, cx);
    }

    fn handle_write_failure(
        &mut self,
        failure: ApplyFailure,
        result: Result<ApplyResult, CapabilityError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_timer = None;
        match self.state.handle_write_failure(failure, result) {
            WriteFailureOutcome::Invalidated => {
                self.readback_watch = None;
                self.scalars = ScalarDrafts::default();
                self.custom_inputs.clear();
                self.equalizer.clear_device();
                self.workbench.clear_readings();
            }
            WriteFailureOutcome::ResetDrafts => {
                self.scalars.reset_unapplied(window, cx);
                if let Some(Ok(Setting::Peq(curve))) = self.reading(CapabilityId::AudioPeq) {
                    self.equalizer.use_device(curve.clone(), window, cx);
                }
            }
        }
    }

    fn receive_readings(
        &mut self,
        result: Result<Controls, ReadFailure>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match self.state.receive_readings(result) {
            ReadOutcome::Replaced { peq_curve } => {
                if let Some(controls) = &self.state.controls {
                    self.scalars.refresh_from(controls, window, cx);
                    self.workbench.ingest_controls(&self.state.row, controls);
                }
                if let Some(curve) = peq_curve {
                    self.equalizer.use_device(curve, window, cx);
                } else {
                    self.equalizer.clear_device();
                }
                self.rebuild_custom_inputs(window, cx);
            }
            ReadOutcome::RecoveryLocked { .. } | ReadOutcome::Failed => {
                self.readback_watch = None;
                self.edit_timer = None;
                self.scalars = ScalarDrafts::default();
                self.custom_inputs.clear();
                self.equalizer.clear_device();
                self.workbench.clear_readings();
            }
        }
    }

    fn reading(&self, capability: CapabilityId) -> Option<&Result<Setting, CapabilityError>> {
        self.state.reading(capability)
    }

    fn writable(&self, id: CapabilityId) -> bool {
        self.state.writable(id)
    }

    fn permissions_for(&self, capability: CapabilityId) -> ControlPermissions {
        self.state.permissions_for(capability)
    }

    fn can_apply(&self, capability: CapabilityId) -> bool {
        self.state.can_apply(capability)
    }

    fn write_grant(&self, capability: CapabilityId) -> Option<GrantClass> {
        self.state.write_grant(capability)
    }

    fn apply(&mut self, desired: Setting, window: &Window, cx: &mut Context<Self>) {
        self.state.cancel_staged(desired.capability());
        if !self.transmit(desired, window, cx) {
            self.dispatch_staged(window, cx);
        }
    }

    fn transmit(&mut self, desired: Setting, window: &Window, cx: &mut Context<Self>) -> bool {
        let capability = desired.capability();
        if self.can_apply(capability)
            && let Some(controls) = &self.state.controls
            && let Some(Ok(expected)) = self.reading(capability)
            && expected != &desired
        {
            self.begin(
                Command::Apply {
                    binding: controls.binding.clone(),
                    expected: expected.clone(),
                    desired,
                },
                window,
                cx,
            );
            true
        } else {
            false
        }
    }

    fn stage_change(
        &mut self,
        capability: CapabilityId,
        desired: Option<Setting>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if self.state.stage_change(capability, desired, Instant::now()) {
            self.schedule_staged(window, cx);
            cx.notify();
        }
    }

    fn cancel_staged_change(
        &mut self,
        capability: CapabilityId,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.state.cancel_staged(capability);
        self.schedule_staged(window, cx);
        cx.notify();
    }

    fn stage_eq_change(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.stage_change(
            CapabilityId::AudioPeq,
            self.live_eq_curve(cx).map(Setting::Peq),
            window,
            cx,
        );
    }

    fn schedule_staged(&mut self, window: &Window, cx: &mut Context<Self>) {
        self.edit_timer = None;
        if !self.device_busy()
            && let Some(deadline) = self.state.staged.deadline()
        {
            let timer = cx
                .background_executor()
                .timer(deadline.saturating_duration_since(Instant::now()));
            self.edit_timer = Some(cx.spawn_in(window, async move |view, cx| {
                timer.await;
                let _ = view.update_in(cx, |view, window, cx| {
                    // This callback is completing; later changes can replace
                    // the next timer without canceling the running callback.
                    if let Some(task) = view.edit_timer.take() {
                        task.detach();
                    }
                    view.dispatch_staged(window, cx);
                    cx.notify();
                });
            }));
        }
    }

    fn dispatch_staged(&mut self, window: &Window, cx: &mut Context<Self>) {
        if self.device_busy() {
            return;
        }
        while let Some(setting) = self.state.staged.take_ready(Instant::now()) {
            if let Setting::Peq(curve) = &setting
                && self.live_eq_curve(cx).as_ref() != Some(curve)
            {
                continue;
            }
            if self.transmit(setting, window, cx) {
                return;
            }
        }
        self.schedule_staged(window, cx);
    }

    fn confirm(
        &mut self,
        title: String,
        detail: &'static str,
        action: &'static str,
        command: Command,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_start(&command) || self.state.consent_open {
            return;
        }
        self.state.consent_open = true;
        let view = cx.weak_entity();
        let command = std::rc::Rc::new(std::cell::RefCell::new(Some(command)));
        let cancel_focus = cx.focus_handle();
        let did_focus = std::rc::Rc::new(std::cell::Cell::new(false));
        let cancel_view = view.clone();
        let escape_view = view.clone();
        window.open_dialog(cx, move |dialog, window, cx| {
            let p = Palette::new(cx);
            let viewport = window.viewport_size();
            let dialog_width = (viewport.width - px(32.)).max(px(280.)).min(px(624.));
            let max_body_height = (viewport.height - px(160.)).max(px(120.)).min(px(460.));
            if !did_focus.replace(true) {
                window.focus(&cancel_focus, cx);
            }
            let cancel_view = cancel_view.clone();
            let escape_view = escape_view.clone();
            let confirm_view = view.clone();
            let confirm_cmd = std::rc::Rc::clone(&command);
            dialog
                .width(dialog_width)
                .centered()
                .overlay_closable(false)
                .close_button(false)
                .font(ui_font(cx))
                .text_color(p.ink)
                .title(section_heading("settings-confirm-title", title.clone(), cx))
                .on_cancel(move |_, _, cx| {
                    let _ = escape_view.update(cx, |view, cx| {
                        view.state.consent_open = false;
                        cx.notify();
                    });
                    true
                })
                .on_ok(|_, _, _| false)
                .child(
                    div()
                        .id("settings-confirm-body")
                        .max_h(max_body_height)
                        .overflow_y_scroll()
                        .pr_1()
                        .child(
                            NoticeBar::new("settings-confirm-warning", NoticeTone::Warning, detail)
                                .alert(true),
                        ),
                )
                .footer(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("settings-confirm-cancel")
                                .accessibility_id("settings-confirm-cancel")
                                .track_focus(&cancel_focus)
                                .label("取消")
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let _ = cancel_view.update(cx, |view, cx| {
                                        view.state.consent_open = false;
                                        cx.notify();
                                    });
                                }),
                        )
                        .child(
                            Button::new("settings-confirm-accept")
                                .accessibility_id("settings-confirm-accept")
                                .danger()
                                .label(action)
                                .on_click(move |_, window, cx| {
                                    let next = confirm_cmd.borrow_mut().take();
                                    window.close_dialog(cx);
                                    let _ = confirm_view.update(cx, |view, cx| {
                                        view.state.consent_open = false;
                                        if let Some(cmd) = next {
                                            view.begin(cmd, window, cx);
                                        }
                                        cx.notify();
                                    });
                                }),
                        ),
                )
        });
    }

    fn ask_direct(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if (self.state.row.direct_available.settings.read
            || self.state.row.direct_available.inspect)
            && !self.finishing_settings()
        {
            self.begin(Command::PreviewDirect, window, cx);
        }
    }

    fn confirm_direct(
        &mut self,
        preview: DirectGrantPreview,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state.consent_open = true;
        let view = cx.weak_entity();
        let grant = preview.clone();
        direct_consent::open(
            preview,
            move |selected, window, cx| {
                let _ = view.update(cx, |view, cx| {
                    view.state.consent_open = false;
                    if let Some(selected) = selected {
                        view.begin(
                            Command::SetDirectPermission {
                                preview: Box::new(grant.clone()),
                                selected,
                            },
                            window,
                            cx,
                        );
                    } else {
                        if view.state.recovery.required(&view.state.row) {
                            view.show_recovery_notice();
                        }
                        view.watch_readbacks(window, cx);
                    }
                    cx.notify();
                });
            },
            window,
            cx,
        );
    }

    fn finishing_settings(&self) -> bool {
        self.state.finishing_settings()
    }

    fn back(&self, cx: &mut Context<Self>) {
        if self.state.blocks_exit() {
            return;
        }
        cx.emit(BackToDevices);
    }

    fn read_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.finishing_settings() && self.can_read() {
            self.dispatch(
                Command::ReadForeground {
                    refresh_target: true,
                },
                Some(LiveOperation::Read),
                window,
                cx,
            );
            if self.state.row.content_sha256.is_some()
                && self.has_equalizer()
                && !self.equalizer.form_open()
            {
                self.begin(Command::LoadPresets, window, cx);
            }
        }
    }

    fn direct_permission_action(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let selected = self.state.row.direct_permissions;
        let operations = text::plugin_permissions(selected);
        let label = if operations.is_empty() {
            "允许操控设备"
        } else {
            "管理权限"
        };
        let description = if operations.is_empty() {
            "尚未授权此插件访问设备。".into()
        } else {
            format!("已允许：{}", operations.join("、"))
        };
        div().id("settings-direct-slot").child(
            Button::new("settings-direct")
                .accessibility_id("settings-direct")
                .aria_description(description.clone())
                .tooltip(description)
                .small()
                .outline()
                .label(label)
                .disabled(self.finishing_settings())
                .on_click(cx.listener(|view, _, window, cx| view.ask_direct(window, cx))),
        )
    }

    fn connection_summary(&self, cx: &App) -> impl IntoElement {
        let palette = Palette::new(cx);
        let (status, color) = if self.state.connection_unverified {
            ("连接待确认", palette.offline)
        } else if self.state.connected {
            ("已连接", palette.online)
        } else {
            ("离线", palette.offline)
        };
        div()
            .id("settings-connection-summary")
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x_1()
            .gap_y_1()
            .px_2()
            .py_1()
            .rounded(RADIUS_SHARP)
            .bg(palette.well)
            .text_color(palette.muted)
            .child(
                Label::new(self.connection)
                    .text_size(CAPTION)
                    .line_height(LH_CAPTION)
                    .when(self.connection.is_ascii(), |label| {
                        label.font(mono_font(cx))
                    }),
            )
            .children(self.firmware_readback().map(|(version, _)| {
                div()
                    .id("settings-firmware")
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        Label::new("· 固件")
                            .text_size(CAPTION)
                            .line_height(LH_CAPTION),
                    )
                    .child(
                        Label::new(version.as_str().to_owned())
                            .font(mono_font(cx))
                            .text_size(CAPTION)
                            .line_height(LH_CAPTION),
                    )
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .ml_1()
                    .child(div().size(px(6.)).rounded_full().bg(color))
                    .child(
                        Label::new(status)
                            .text_size(CAPTION)
                            .line_height(LH_CAPTION),
                    ),
            )
    }
}

impl Render for SettingsPanel {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let palette = Palette::new(cx);
        let full_width = window.viewport_size().width;
        let shell = PageShell::for_viewport(full_width, rail::rail_width(full_width));
        let active = self.state.tab;
        let wide = full_width >= px(1120.);
        let use_workbench = workbench::is_workbench_device(
            &self.state.row,
            self.state.controls.as_ref(),
            self.workbench.surface.spec(),
        );
        let active_domain = self
            .workbench
            .active_domain
            .or_else(|| self.workbench.domains.first().copied());
        let viewport_section = (!use_workbench && active == Tab::Adjust)
            .then(|| {
                self.render_device_viewport(if wide { px(360.) } else { px(240.) }, window, cx)
            })
            .flatten();
        let mut body = div()
            .id("detail-body")
            .accessibility_id("detail-body")
            .role(Role::TabPanel)
            .aria_label(if use_workbench {
                active_domain.map_or("设备工作台", workbench::WorkbenchDomain::label)
            } else {
                match active {
                    Tab::Adjust => "常规设置",
                    Tab::Equalizer => "均衡器",
                }
            })
            .flex()
            .flex_col()
            .gap_4()
            .py_4()
            .w_full();
        body = if use_workbench {
            if let Some(domain) = active_domain {
                body.child(self.render_workbench_body(domain, full_width, cx))
            } else {
                body
            }
        } else {
            match active {
                Tab::Adjust => {
                    let controls_stack = div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap_4()
                        .when(self.has_standard_scalars(), |col| {
                            col.child(self.render_scalars(cx))
                        })
                        .when(self.shows_quick_eq(), |col| {
                            col.child(self.render_quick_eq(full_width, cx))
                        })
                        .when(!self.state.row.custom_settings.is_empty(), |col| {
                            col.child(self.render_custom_settings(cx))
                        });
                    if let Some(viewport) = viewport_section {
                        if wide {
                            body.child(
                                div()
                                    .flex()
                                    .items_start()
                                    .gap_4()
                                    .w_full()
                                    .child(div().w(relative(0.46)).flex_shrink_0().child(viewport))
                                    .child(controls_stack),
                            )
                        } else {
                            body.child(viewport).child(controls_stack)
                        }
                    } else {
                        body.child(controls_stack)
                    }
                }
                Tab::Equalizer => body
                    .when(
                        self.state.row.package_presets_declared && !self.peq_write_available(),
                        |body| {
                            body.child(
                                NoticeBar::new(
                                    "eq-preview-only-notice",
                                    NoticeTone::Info,
                                    "此插件的均衡器预设当前仅供本机预览",
                                )
                                .alert(false),
                            )
                        },
                    )
                    .child(self.render_equalizer(full_width, cx)),
            }
        };
        let has_direct_access = self.state.row.direct_available.settings.read
            || self.state.row.direct_available.inspect;
        div()
            .id("settings-page")
            .track_focus(&self.focus)
            .key_context("RigPanelSettings")
            .on_action(cx.listener(|view, _: &RereadSettings, window, cx| {
                view.read_settings(window, cx);
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|view, _: &ExitSettings, window, cx| {
                if !view.equalizer.close_form(cx) {
                    view.back(cx);
                } else {
                    view.focus.focus(window, cx);
                }
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|view, _: &SaveEqPreset, window, cx| {
                if view.state.tab == Tab::Equalizer {
                    view.open_eq_save_shortcut(window, cx);
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|view, _: &UndoEq, window, cx| {
                if view.state.tab == Tab::Equalizer && view.undo_eq(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .on_action(cx.listener(|view, _: &RedoEq, window, cx| {
                if view.state.tab == Tab::Equalizer && view.redo_eq(window, cx) {
                    cx.stop_propagation();
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(palette.canvas_background())
            .text_color(palette.ink)
            .font(ui_font(cx))
            .child(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .bg(palette.topbar_background())
                    .border_b_1()
                    .border_color(palette.border)
                    .child(
                        shell
                            .band()
                            .min_h(px(48.))
                            .py_2()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_3()
                            .child(
                                back_button("settings-back", "返回我的设备")
                                    .disabled(self.state.blocks_exit())
                                    .on_click(cx.listener(|view, _, _, cx| view.back(cx))),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_x_3()
                                    .gap_y_1()
                                    .child(
                                        Label::new(self.state.row.name.clone())
                                            .font(display_font(cx))
                                            .text_size(PAGE_TITLE)
                                            .line_height(LH_PAGE_TITLE)
                                            .font_weight(FontWeight::BOLD)
                                            .max_w_full()
                                            .whitespace_normal(),
                                    )
                                    .child(self.connection_summary(cx)),
                            )
                            .when(self.has_live_settings(), |bar| {
                                bar.child(
                                    Button::new("read-device-settings")
                                        .accessibility_id("read-device-settings")
                                        .icon(IconName::RefreshCw)
                                        .label("重新读取")
                                        .accessibility_label("重新读取设备设置")
                                        .tooltip("重新读取设备设置 · F5 / Ctrl+R")
                                        .disabled(self.finishing_settings() || !self.can_read())
                                        .on_click(cx.listener(|view, _, window, cx| {
                                            view.read_settings(window, cx);
                                        })),
                                )
                            })
                            .when(self.state.row.direct_available.inspect, |bar| {
                                bar.child(
                                    Button::new("inspect-device-firmware")
                                        .accessibility_id("inspect-device-firmware")
                                        .label("检查固件")
                                        .disabled(self.finishing_settings() || !self.can_inspect())
                                        .on_click(cx.listener(|view, _, window, cx| {
                                            view.begin(Command::Inspect, window, cx);
                                        })),
                                )
                            }),
                    ),
            )
            .child(
                shell
                    .band()
                    .min_h(px(44.))
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .flex_shrink_0()
                    .gap_2()
                    .py_2()
                    .border_b_1()
                    .border_color(palette.border)
                    .child(if use_workbench {
                        let current = active_domain.unwrap_or(workbench::WorkbenchDomain::Overview);
                        ChoiceGroup::new(
                            "wb-domain-tabs",
                            "设备工作台能力域",
                            self.workbench
                                .domains
                                .iter()
                                .copied()
                                .map(|domain| Choice::new(domain.id(), domain.label(), domain)),
                            current,
                        )
                        .tabs(
                            palette,
                            cx.listener(|view, &domain, _, cx| {
                                view.workbench.set_domain(domain);
                                cx.notify();
                            }),
                        )
                        .into_any_element()
                    } else {
                        ChoiceGroup::new(
                            "device-tabs",
                            "设备设置页面",
                            [
                                ("tab-adjust", Tab::Adjust, "常规设置"),
                                ("tab-equalizer", Tab::Equalizer, "均衡器"),
                            ]
                            .into_iter()
                            .filter(|(_, tab, _)| match tab {
                                Tab::Adjust => self.has_adjust_tab(),
                                Tab::Equalizer => self.has_equalizer(),
                            })
                            .map(|(id, tab, label)| Choice::new(id, label, tab)),
                            active,
                        )
                        .tabs(
                            palette,
                            cx.listener(|view, &tab, _, cx| {
                                view.state.tab = tab;
                                cx.notify();
                            }),
                        )
                        .into_any_element()
                    })
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(
                                div()
                                    .when(full_width >= px(680.), |d| d.min_w(px(168.)))
                                    .min_h(px(24.))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .gap_2()
                                    .child({
                                        let pending = [
                                            self.state.device_status.pending,
                                            self.state.preset_status.pending,
                                        ]
                                        .into_iter()
                                        .enumerate()
                                        .find_map(|(i, p)| p.map(|text| (i, text)));
                                        let saved = [
                                            &self.state.device_status.notice,
                                            &self.state.preset_status.notice,
                                        ]
                                        .into_iter()
                                        .filter_map(Option::as_ref)
                                        .find(|n| !n.error && n.detail.is_empty());
                                        if let Some((index, pending)) = pending {
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap_2()
                                                .child(busy_spinner(
                                                    ("settings-pending-spin", index),
                                                    px(16.),
                                                    palette.muted,
                                                ))
                                                .child(
                                                    Label::new(pending.to_owned())
                                                        .id(("settings-pending", index))
                                                        .text_size(CAPTION)
                                                        .line_height(LH_CAPTION)
                                                        .text_color(palette.muted),
                                                )
                                                .into_any_element()
                                        } else if let Some(saved) = saved {
                                            topbar_success_badge(
                                                "settings-status-saved",
                                                saved.title,
                                                palette,
                                            )
                                        } else {
                                            div().into_any_element()
                                        }
                                    }),
                            )
                            .when(has_direct_access, |bar| {
                                bar.child(self.direct_permission_action(cx))
                            }),
                    ),
            )
            .children(
                [
                    (
                        Channel::Device,
                        "device-notice",
                        "关闭设备操作提示",
                        &self.state.device_status,
                    ),
                    (
                        Channel::Presets,
                        "preset-notice",
                        "关闭预设提示",
                        &self.state.preset_status,
                    ),
                ]
                .into_iter()
                .filter_map(|(channel, id, label, status)| {
                    let status_notice = status
                        .notice
                        .as_ref()
                        .filter(|n| n.error || !n.detail.is_empty())?
                        .clone();
                    let notice = Notice::from(status_notice);
                    Some(
                        shell.band().pt_2().flex_shrink_0().child(
                            notice.render(
                                id,
                                Button::new(format!("settings-dismiss-{id}"))
                                    .accessibility_label(label)
                                    .tooltip("关闭提示")
                                    .on_click(cx.listener(move |view, _, _, cx| {
                                        view.state.status_mut(channel).notice = None;
                                        cx.notify();
                                    })),
                                cx,
                            ),
                        ),
                    )
                }),
            )
            .child(shell.scroll(
                match active {
                    Tab::Adjust => "device-adjust-scroll",
                    Tab::Equalizer => "device-eq-scroll",
                },
                body,
            ))
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ApplyResult, CapabilityError, LiveFailure, LiveOutcome, Setting, Update, WriteReadback,
        live_result,
    };
    use rigpanel_platform::Controls;

    #[test]
    fn live_summary_distinguishes_unconfirmed_write_from_mismatched_readback() {
        let apply = |result| {
            live_result(&Update::Applied {
                setting: Setting::DeviceVolume(21),
                write: WriteReadback::without_snapshot(result),
            })
        };
        assert_eq!(
            apply(Ok(ApplyResult::Unconfirmed)),
            Some(LiveOutcome::Failed(LiveFailure::Unconfirmed))
        );
        assert_eq!(
            apply(Err(CapabilityError::ReadbackMismatch)),
            Some(LiveOutcome::Failed(LiveFailure::Capability(
                CapabilityError::ReadbackMismatch
            )))
        );
    }

    #[test]
    fn live_summary_reports_permission_denied_even_with_successful_read_response() {
        let controls = Controls::fixture(vec![Setting::DeviceVolume(21)], None);
        assert_eq!(
            live_result(&Update::read(Ok(controls))),
            Some(LiveOutcome::Failed(LiveFailure::Capability(
                CapabilityError::PermissionDenied
            )))
        );
    }
}
