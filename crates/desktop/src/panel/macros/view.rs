//! GPUI view for the visual macro rule editor, `*.macro.luau` background
//! sandbox script manager, honest backend badges, missing-key `Dormant`
//! isolation, `Blocked`/`Suspended` hints, onboard firmware flashing, and
//! prominent non-anti-cheat disclosure.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use gpui_kit::{
    component::{
        Disableable, Selectable, Sizable,
        input::{InputState, Textarea, TextareaState},
        label::Label,
    },
    prelude::*,
    *,
};
use rigpanel_platform::{
    AutomationHost, AutomationSnapshot, CanonicalInputId, Dashboard, ExecutionPreference,
    MACRO_LIBRARY_SCHEMA_VERSION, MacroAction, MacroCompileStatus, MacroEntryKind, MacroHidAction,
    MacroLibrary, MacroLibraryEntry, MacroReleaseReason, MacroTriggerMode, OnlineDeviceSurface,
    PlatformContext, PlatformControlExecutor,
};

use super::state::{
    CANONICAL_TRIGGER_CHOICES, EXECUTION_PREFERENCES, FlashNoticeTone, HOST_OS_DISCLOSURE_BODY,
    HOST_OS_DISCLOSURE_TITLE, LayerActionKind, LuauImportState, MODIFIER_CHOICES, MacrosState,
    RuleViewMeta, TRIGGER_MODES, execution_preference_code, execution_preference_label,
    flash_notice_from_result, format_compile_error, format_library_error, macro_action_summary,
    trigger_mode_label,
};
use crate::panel::{id::generate_safe_id, rail, shell::PageShell};
use crate::theme::controls::{
    Button, Field, NoticeBar, NoticeTone, Switch, chamfer_backdrop, mixed_telemetry_text,
    page_heading, section_heading, status_pill,
};
use crate::theme::{
    BODY, CAPTION, LH_CAPTION, Palette, RADIUS_CHAMFER, RADIUS_CONTROL, RADIUS_SHARP,
    focus_outline, mono_font, ui_font,
};

const COMPILE_TIMEOUT: Duration = Duration::from_secs(3);
const MAX_STORED_ERROR_CHARS: usize = 512;

pub(in crate::panel) struct MacrosPage {
    state: MacrosState,
    platform_ctx: Option<PlatformContext>,
    automation_host: Option<Arc<AutomationHost>>,
    latest_dashboard: Option<Dashboard>,
    flashing: bool,
    loading_from_disk: bool,
    _release_guard: crate::lifecycle::ReleaseHookGuard,
    #[cfg(test)]
    synthetic: bool,
    show_new_rule_form: bool,
    new_rule_name: Entity<InputState>,
    new_rule_trigger: Entity<InputState>,
    new_rule_mode: MacroTriggerMode,
    new_rule_pref: ExecutionPreference,
    trigger_edit: Entity<InputState>,
    luau_name: Entity<InputState>,
    luau_source: Entity<TextareaState>,
    focus: FocusHandle,
}

impl MacrosPage {
    pub(in crate::panel) fn new(
        platform_ctx: Option<PlatformContext>,
        automation_host: Option<Arc<AutomationHost>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = MacrosState::new();
        let release_guard = crate::lifecycle::register_macro_release_hook(state.release_handle());
        Self {
            state,
            platform_ctx,
            automation_host,
            latest_dashboard: None,
            flashing: false,
            loading_from_disk: false,
            _release_guard: release_guard,
            #[cfg(test)]
            synthetic: false,
            show_new_rule_form: false,
            new_rule_name: cx
                .new(|cx| InputState::new(window, cx).placeholder("例如：侧键快捷连发")),
            new_rule_trigger: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("例如 mouse_back / F9")
                    .default_value("F9")
            }),
            new_rule_mode: MacroTriggerMode::OnceOnPress,
            new_rule_pref: ExecutionPreference::OnboardOnly,
            trigger_edit: cx.new(|cx| {
                InputState::new(window, cx).placeholder("标准按键名称，例如 KeyA / mouse_back")
            }),
            luau_name: cx
                .new(|cx| InputState::new(window, cx).placeholder("例如：combo.macro.luau")),
            luau_source: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .placeholder("粘贴 *.macro.luau 脚本（导入时在后台一次性安全编译）")
            }),
            focus: cx.focus_handle(),
        }
    }

    pub(in crate::panel) fn focus_page(&self, window: &mut Window, cx: &mut App) {
        self.focus.focus(window, cx);
    }

    pub(in crate::panel) fn set_dashboard(&mut self, dashboard: Dashboard) {
        #[cfg(test)]
        if self.synthetic {
            return;
        }
        self.state.set_device_names_from_dashboard(&dashboard);
        self.latest_dashboard = Some(dashboard);
    }

    pub(in crate::panel) fn set_assigned_macro_sets(&mut self, assigned: BTreeSet<String>) {
        self.state.set_assigned_macro_sets(assigned);
        self.sync_macros_to_host();
    }

    pub(in crate::panel) fn set_online_surfaces(
        &mut self,
        surfaces: Vec<OnlineDeviceSurface>,
        cx: &mut Context<Self>,
    ) {
        #[cfg(test)]
        if self.synthetic {
            return;
        }
        self.state.set_online_surfaces(surfaces);
        cx.notify();
    }

    pub(in crate::panel) fn sync_automation_snapshot(
        &mut self,
        snapshot: &AutomationSnapshot,
        cx: &mut Context<Self>,
    ) {
        if self.state.sync_automation_snapshot(snapshot) {
            cx.notify();
        }
    }

    pub(in crate::panel) fn apply_loaded_entries(
        &mut self,
        entries: Vec<MacroLibraryEntry>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.loading_from_disk = false;
        self.state.replace_loaded_entries(entries);
        if let Some(selected) = self.state.selected_rule() {
            let trig = selected.trigger.as_str().to_owned();
            self.trigger_edit
                .update(cx, |s, cx| s.set_value(trig, window, cx));
        }
        self.sync_macros_to_host();
        cx.notify();
    }

    pub(in crate::panel) fn load_from_disk_if_needed(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        #[cfg(test)]
        if self.synthetic {
            return;
        }
        if self.state.loaded_from_disk || self.loading_from_disk {
            return;
        }
        let Some(ctx) = self.platform_ctx.clone() else {
            return;
        };
        self.loading_from_disk = true;
        let work = cx
            .background_executor()
            .spawn(async move { MacroLibrary::from_data_dir(ctx.data_dir()).list() });
        cx.spawn_in(window, async move |view, cx| {
            let result = work.await;
            let _ = view.update_in(cx, |page, window, cx| {
                // Ignore stale disk loads if preloaded entries arrived while in flight.
                if !page.loading_from_disk {
                    return;
                }
                page.loading_from_disk = false;
                page.state.loaded_from_disk = true;
                match result {
                    Ok(entries) => page.apply_loaded_entries(entries, window, cx),
                    Err(err) => {
                        page.state.last_error = Some(format_library_error(&err));
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    pub(in crate::panel) fn release_all_inputs(&mut self, reason: MacroReleaseReason) -> usize {
        if let Some(host) = &self.automation_host {
            host.trigger_release_all(reason);
        }
        self.state.release_all_inputs(reason)
    }

    pub(in crate::panel) fn set_global_paused(
        &mut self,
        paused: bool,
        reason: Option<MacroReleaseReason>,
    ) {
        if let Some(host) = &self.automation_host {
            host.set_global_pause(paused);
        }
        let _ = self.state.set_global_paused(paused, reason);
    }

    /// Update local pause state when `Panel` has already dispatched pause to `AutomationHost`.
    pub(in crate::panel) fn sync_global_paused_local(
        &mut self,
        paused: bool,
        reason: Option<MacroReleaseReason>,
    ) {
        let _ = self.state.set_global_paused(paused, reason);
    }

    fn sync_macros_to_host(&self) {
        if let Some(host) = &self.automation_host {
            host.update_macro_programs(self.state.active_programs());
            host.update_macro_sets(self.state.compiled_macro_sets());
        }
    }

    fn persist_visual_program_async(&self, cx: &mut Context<Self>) {
        #[cfg(test)]
        if self.synthetic {
            return;
        }
        self.sync_macros_to_host();
        let Some(ctx) = self.platform_ctx.clone() else {
            return;
        };
        let entry = self.state.visual_library_entry();
        let is_empty = self.state.program.rules.is_empty();
        let work = cx.background_executor().spawn(async move {
            let library = MacroLibrary::from_data_dir(ctx.data_dir());
            if let Some(entry) = entry {
                library.save(&entry)
            } else if is_empty {
                match library.delete(super::state::VISUAL_MACROS_ENTRY_ID) {
                    Ok(()) | Err(rigpanel_platform::MacroLibraryError::NotFound(_)) => Ok(()),
                    Err(err) => Err(err),
                }
            } else {
                Ok(())
            }
        });
        cx.spawn(async move |view, cx| {
            if let Err(err) = work.await {
                let _ = view.update(cx, |page, cx| {
                    page.state.last_error = Some(format_library_error(&err));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn remove_script_async(&self, id: String, cx: &mut Context<Self>) {
        #[cfg(test)]
        if self.synthetic {
            return;
        }
        self.sync_macros_to_host();
        let Some(ctx) = self.platform_ctx.clone() else {
            return;
        };
        let work = cx.background_executor().spawn(async move {
            let library = MacroLibrary::from_data_dir(ctx.data_dir());
            match library.delete(&id) {
                Ok(()) | Err(rigpanel_platform::MacroLibraryError::NotFound(_)) => Ok(()),
                Err(err) => Err(err),
            }
        });
        cx.spawn(async move |view, cx| {
            if let Err(err) = work.await {
                let _ = view.update(cx, |page, cx| {
                    page.state.last_error = Some(format_library_error(&err));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn flash_selected_onboard(&mut self, cx: &mut Context<Self>) {
        if self.flashing {
            return;
        }
        let Some((rule_id, target, ir, max_slots)) = self.state.selected_onboard_route() else {
            return;
        };
        let slot = self.state.onboard_slot.min(max_slots.saturating_sub(1));
        #[cfg(test)]
        if self.synthetic {
            let mut exec = crate::panel::profiles::state::OfflineFixtureExecutor;
            let outcome = rigpanel_platform::flash_onboard_rule(
                &rule_id,
                &rigpanel_platform::ExecutionRoute::OnboardFirmware { target, ir },
                slot,
                &mut exec,
            );
            self.state.last_flash_notice = Some(flash_notice_from_result(slot, outcome));
            cx.notify();
            return;
        }
        let host = self.automation_host.clone();
        let ctx = self.platform_ctx.clone();
        let dashboard = self.latest_dashboard.clone();
        self.flashing = true;
        let work = cx.background_executor().spawn(async move {
            if let Some(host) = host {
                host.flash_onboard_rule(rule_id, slot)
            } else if let (Some(ctx), Some(dashboard)) = (ctx, dashboard) {
                let mut exec = PlatformControlExecutor::new(ctx, dashboard);
                let outcome = exec.apply_onboard_macro_in_profile(&target, slot, None, &ir);
                let failure_action = match outcome.state {
                    rigpanel_platform::ApplyState::Verified => None,
                    rigpanel_platform::ApplyState::UnverifiedNotRestored => {
                        Some(rigpanel_platform::OnboardFailureAction {
                            error: rigpanel_platform::CapabilityError::Unconfirmed,
                            fallback_to_host: false,
                            message: String::new(),
                        })
                    }
                    rigpanel_platform::ApplyState::NotExecuted => {
                        Some(rigpanel_platform::OnboardFailureAction {
                            error: rigpanel_platform::CapabilityError::WorkerFailed,
                            fallback_to_host: false,
                            message: String::new(),
                        })
                    }
                };
                Ok(rigpanel_platform::OnboardFlashResult {
                    rule_id,
                    target,
                    slot,
                    outcome,
                    failure_action,
                })
            } else {
                Err(rigpanel_platform::OnboardFailureAction {
                    error: rigpanel_platform::CapabilityError::TargetInvalid,
                    fallback_to_host: false,
                    message: String::new(),
                })
            }
        });
        cx.spawn(async move |view, cx| {
            let result = work.await;
            let _ = view.update(cx, |page, cx| {
                page.flashing = false;
                page.state.last_flash_notice = Some(flash_notice_from_result(slot, result));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    #[cfg(test)]
    pub(in crate::panel) fn install_smoke_fixture(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use rigpanel_platform::{
            BindingPermissions, CapabilityId, DeviceCategory, InputSurfaceSpec, InputTriggerSpec,
            LogicalDeviceId, MACRO_IR_VERSION, MacroProgram, PhysicalDeviceKey, TriggerSource,
        };
        use std::collections::BTreeSet;

        self.synthetic = true;
        self.state.loaded_from_disk = true;
        self.state.devices = vec![
            OnlineDeviceSurface {
                logical_device: LogicalDeviceId::new("example.atk-f1-extreme-demo"),
                physical_key: PhysicalDeviceKey::new(0x373b, 0x1010),
                category: DeviceCategory::Mouse,
                connected: true,
                verified: true,
                permissions: BindingPermissions {
                    read: true,
                    adjust: true,
                    onboard: true,
                },
                available_capabilities: BTreeSet::from([CapabilityId::MacroOnboard]),
                input_surface: Some(InputSurfaceSpec {
                    views: Vec::new(),
                    triggers: vec![InputTriggerSpec {
                        input: CanonicalInputId::parse("mouse_back").unwrap(),
                        label: "后退".into(),
                        remappable: true,
                        source: TriggerSource::StandardHid,
                        view: None,
                        hotspot_polygon: Vec::new(),
                    }],
                }),
                onboard_macro: Some(MacrosState::build_sample_onboard_spec()),
            },
            OnlineDeviceSurface {
                logical_device: LogicalDeviceId::new("nicehck.pureaural"),
                physical_key: PhysicalDeviceKey::new(0x3302, 0x4322),
                category: DeviceCategory::DacAmp,
                connected: true,
                verified: true,
                permissions: BindingPermissions {
                    read: true,
                    adjust: true,
                    onboard: false,
                },
                available_capabilities: BTreeSet::from([CapabilityId::AudioDeviceMute]),
                input_surface: None,
                onboard_macro: None,
            },
        ];

        let tap_r = MacroAction::Hid(MacroHidAction::KeyTap {
            input: CanonicalInputId::parse("KeyR").unwrap(),
            hold_ms: Some(12),
        });
        let tap_a = MacroAction::Hid(MacroHidAction::KeyTap {
            input: CanonicalInputId::parse("KeyA").unwrap(),
            hold_ms: Some(10),
        });

        let first_id = self
            .state
            .add_rule(
                "板载侧键换弹",
                "mouse_back",
                MacroTriggerMode::OnceOnPress,
                ExecutionPreference::OnboardOnly,
                vec![tap_r],
            )
            .ok();
        let _ = self.state.add_rule(
            "耳放一键静音",
            "F10",
            MacroTriggerMode::OnceOnPress,
            ExecutionPreference::DeviceControlOnly,
            vec![MacrosState::device_patch_action("nicehck.pureaural")],
        );
        let _ = self.state.add_rule(
            "办公文本快捷序列",
            "F9",
            MacroTriggerMode::OnceOnPress,
            ExecutionPreference::HostFallbackAllowed,
            vec![
                tap_a.clone(),
                MacroAction::Hid(MacroHidAction::Delay { ms: 20 }),
                MacroAction::Hid(MacroHidAction::MouseClick {
                    input: CanonicalInputId::parse("mouse_left").unwrap(),
                    hold_ms: Some(15),
                }),
            ],
        );
        let _ = self.state.add_rule(
            "按键 + 耳放联动宏",
            "F8",
            MacroTriggerMode::OnceOnPress,
            ExecutionPreference::HostFallbackAllowed,
            vec![
                tap_a.clone(),
                MacrosState::device_patch_action("nicehck.pureaural"),
            ],
        );
        let _ = self.state.add_rule(
            "键盘编码器宏（缺键）",
            "encoder_press:0",
            MacroTriggerMode::OnceOnPress,
            ExecutionPreference::HostFallbackAllowed,
            vec![tap_a.clone()],
        );
        let _ = self.state.add_rule(
            "混合规则未授权主机",
            "F12",
            MacroTriggerMode::OnceOnPress,
            ExecutionPreference::OnboardOnly,
            vec![tap_a, MacrosState::device_patch_action("nicehck.pureaural")],
        );
        self.state.selected_rule_id = first_id;
        if let Some(rule) = self.state.selected_rule() {
            let trig = rule.trigger.as_str().to_owned();
            self.trigger_edit
                .update(cx, |s, cx| s.set_value(trig, window, cx));
        }

        let sample_prog = MacroProgram {
            ir_version: MACRO_IR_VERSION,
            name: "办公脚本".into(),
            description: Some("示例脚本编译结果".into()),
            rules: vec![self.state.program.rules[0].clone()],
        };
        let entry = MacrosState::make_demo_entry(
            "office-combo",
            "office-combo.macro.luau",
            "return macro.program({ name = '办公脚本', rules = {} })",
            Some(&sample_prog),
        );
        self.state.ingest_library_entry(&entry);
        self.state.last_error = None;
        cx.notify();
    }

    fn compile_luau_async(
        &mut self,
        id: String,
        name: String,
        source: String,
        cx: &mut Context<Self>,
    ) {
        let prev_ir = self
            .state
            .scripts
            .iter()
            .find(|s| s.id == id)
            .and_then(|s| s.last_valid_program.clone());
        self.state
            .begin_luau_import(id.clone(), name.clone(), source.clone(), None);
        let ctx = self.platform_ctx.clone();
        #[cfg(test)]
        let synthetic = self.synthetic;
        #[cfg(not(test))]
        let synthetic = false;
        let entry_id = id.clone();
        let entry_name = name;
        let work = cx.background_executor().spawn(async move {
            let Some(ctx) = ctx else {
                let err = if synthetic {
                    "当前为离线预览环境，未启动安全编译，已保留先前有效规则（若有）。".to_owned()
                } else {
                    "本地环境未就绪，无法启动安全编译。".to_owned()
                };
                return (Err(err), None);
            };
            let compile_res =
                match rigpanel_platform::compile_macro_with(&ctx, &source, COMPILE_TIMEOUT) {
                    Ok(program) => match program.validate() {
                        Ok(()) => Ok(program),
                        Err(err) => Err(format!(
                            "编译结果未通过规则校验：{}",
                            rigpanel_presentation::error(err)
                        )),
                    },
                    Err(err) => Err(format_compile_error(&err)),
                };
            if synthetic {
                return (compile_res, None);
            }
            let (stored_ir, status) = match &compile_res {
                Ok(program) => (Some(program.clone()), MacroCompileStatus::Compiled),
                Err(err) => {
                    let truncated: String = err.chars().take(MAX_STORED_ERROR_CHARS).collect();
                    let safe_err = if truncated.is_empty() {
                        "脚本编译失败".to_owned()
                    } else {
                        truncated
                    };
                    (prev_ir, MacroCompileStatus::Failed { error: safe_err })
                }
            };
            let entry = MacroLibraryEntry {
                schema_version: MACRO_LIBRARY_SCHEMA_VERSION,
                id: entry_id,
                name: entry_name,
                entry: MacroEntryKind::LuauScript {
                    source,
                    compiled_ir: stored_ir,
                    compile_status: status,
                },
            };
            let save_err = MacroLibrary::from_data_dir(ctx.data_dir())
                .save(&entry)
                .err()
                .map(|err| format_library_error(&err));
            (compile_res, save_err)
        });
        cx.spawn(async move |view, cx| {
            let (result, save_err) = work.await;
            let _ = view.update(cx, |page, cx| {
                page.state.finish_luau_compile(&id, result);
                page.sync_macros_to_host();
                if let Some(err) = save_err {
                    page.state.last_error = Some(err);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn render_rules_list(&self, two_col: bool, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let selected_id = self.state.selected_rule_id.clone();
        let total = self.state.program.rules.len();
        let rows = self
            .state
            .program
            .rules
            .iter()
            .enumerate()
            .map(|(idx, rule)| {
                let id = rule.id.clone();
                let sel_id = id.clone();
                let del_id = id.clone();
                let is_selected = selected_id.as_deref() == Some(id.as_str());
                let meta = self.state.rule_meta(&id).unwrap_or(RuleViewMeta {
                    rule_id: id.clone(),
                    status_pill: "待校验",
                    backend_badge: None,
                    is_dormant: false,
                    missing_input: None,
                    detail_hint: "规则尚未通过校验".into(),
                    recovery_hint: None,
                    requires_anti_cheat_notice: false,
                });
                let tinted_selected = is_selected && !meta.is_dormant;
                let tinted_danger =
                    !tinted_selected && !meta.is_dormant && meta.status_pill == "条件受阻";
                let status_ink = match meta.status_pill {
                    "运行中" => p.online_ink,
                    "缺键降级" => p.muted,
                    "条件受阻" => p.danger_ink,
                    "策略暂停" => p.warning_ink,
                    _ => p.secondary,
                };
                let badge_ink = match meta.backend_badge {
                    Some("板载固件") => p.online_ink,
                    Some("设备控制") => p.accent_ink,
                    Some("主机模拟") | Some("主机模拟 + 设备控制") => p.warning_ink,
                    _ => p.secondary,
                };
                let bg = if meta.is_dormant {
                    p.canvas
                } else if tinted_selected {
                    p.accent_subtle
                } else if tinted_danger {
                    p.danger_bg
                } else {
                    p.well
                };
                // Zero-Gray-On-Tint: never place `p.muted` / `p.secondary` directly on `p.accent_subtle` or `p.danger_bg`.
                let label_ink = if meta.is_dormant {
                    p.muted
                } else if tinted_selected || tinted_danger {
                    p.ink
                } else {
                    p.secondary
                };
                let code_ink = if meta.is_dormant {
                    p.muted
                } else if tinted_selected {
                    p.accent_ink
                } else if tinted_danger {
                    p.ink
                } else {
                    p.secondary
                };
                let count_ink = if meta.is_dormant {
                    p.muted
                } else if tinted_selected {
                    p.accent_ink
                } else if tinted_danger {
                    p.ink
                } else {
                    p.muted
                };
                let detail_ink = if meta.is_dormant {
                    p.muted
                } else if tinted_danger {
                    p.danger_ink
                } else if tinted_selected {
                    p.ink
                } else {
                    p.secondary
                };
                let recovery_ink =
                    if tinted_selected || tinted_danger || meta.status_pill == "条件受阻" {
                        p.ink
                    } else {
                        p.muted
                    };
                let show_divider = !two_col && idx + 1 < total;

                div()
                    .id(format!("macro-rule-card:{id}"))
                    .accessibility_id(format!("macro-rule-card:{id}"))
                    .role(Role::Button)
                    .aria_label(format!(
                        "{} · {} · {}",
                        rule.name,
                        meta.status_pill,
                        meta.backend_badge.unwrap_or("无绑定方式")
                    ))
                    .cursor_pointer()
                    .px_3()
                    .py_3()
                    .rounded(RADIUS_SHARP)
                    .bg(bg)
                    .when(show_divider, |d| d.border_b_1().border_color(p.border))
                    .focus_visible(move |s| focus_outline(s, p))
                    .on_click(cx.listener(move |page, _, window, cx| {
                        page.state.selected_rule_id = Some(sel_id.clone());
                        page.state.onboard_slot = 0;
                        if let Some(selected) = page.state.selected_rule() {
                            let trig = selected.trigger.as_str().to_owned();
                            page.trigger_edit
                                .update(cx, |s, cx| s.set_value(trig, window, cx));
                        }
                        cx.notify();
                    }))
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        Label::new(rule.name.clone())
                                            .text_size(BODY)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(if meta.is_dormant {
                                                p.muted
                                            } else {
                                                p.ink
                                            }),
                                    )
                                    .when(is_selected, |row| {
                                        row.child(status_pill(
                                            format!("macro-selected:{id}"),
                                            "编辑中",
                                            p.accent_ink,
                                            p,
                                        ))
                                    })
                                    .child(status_pill(
                                        format!("macro-status:{id}"),
                                        meta.status_pill,
                                        status_ink,
                                        p,
                                    ))
                                    .when_some(meta.backend_badge, |row, badge| {
                                        row.child(status_pill(
                                            format!("macro-badge:{id}"),
                                            badge,
                                            badge_ink,
                                            p,
                                        ))
                                    }),
                            )
                            .child(
                                Button::new(format!("macro-rule-del:{del_id}"))
                                    .accessibility_id(format!("macro-rule-del:{del_id}"))
                                    .xsmall()
                                    .danger_outline()
                                    .label("删除")
                                    .on_click(cx.listener(move |page, _, _, cx| {
                                        cx.stop_propagation();
                                        if page.state.delete_rule(&del_id) {
                                            page.persist_visual_program_async(cx);
                                        }
                                        cx.notify();
                                    })),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_1()
                                    .child(
                                        Label::new("触发：")
                                            .text_size(CAPTION)
                                            .text_color(label_ink),
                                    )
                                    .child(
                                        Label::new(rule.trigger.as_str().to_owned())
                                            .font(mono_font(cx))
                                            .text_size(CAPTION)
                                            .text_color(code_ink),
                                    ),
                            )
                            .child(
                                Label::new(trigger_mode_label(rule.trigger_mode))
                                    .text_size(CAPTION)
                                    .text_color(label_ink),
                            )
                            .when_some(rule.preference, |row, pref| {
                                row.child(status_pill(
                                    format!("macro-pref:{id}"),
                                    execution_preference_label(pref),
                                    p.secondary,
                                    p,
                                ))
                            })
                            .child(div().text_size(CAPTION).child(mixed_telemetry_text(
                                format!("{} 步", rule.actions.len()),
                                count_ink,
                                cx,
                            ))),
                    )
                    .child(
                        div()
                            .text_size(CAPTION)
                            .line_height(LH_CAPTION)
                            .whitespace_normal()
                            .child(mixed_telemetry_text(meta.detail_hint, detail_ink, cx)),
                    )
                    .when_some(meta.recovery_hint, |col, recovery| {
                        col.child(
                            div()
                                .text_size(CAPTION)
                                .line_height(LH_CAPTION)
                                .whitespace_normal()
                                .child(mixed_telemetry_text(recovery, recovery_ink, cx)),
                        )
                    })
            });

        div()
            .id("macros-rules-card")
            .accessibility_id("macros-rules-card")
            .relative()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .child(chamfer_backdrop(
                p.panel_background(),
                p.border,
                RADIUS_CHAMFER,
                p,
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(section_heading(
                        "macros-rules-heading",
                        "宏规则与执行状态",
                        cx,
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .when_some(self.state.active_macro_set.as_deref(), |row, set_id| {
                                row.child(status_pill(
                                    "macros-active-set",
                                    format!("当前宏集 {set_id}"),
                                    p.online_ink,
                                    p,
                                ))
                            })
                            .child(div().text_size(CAPTION).child(mixed_telemetry_text(
                                format!("共 {total} 条"),
                                p.muted,
                                cx,
                            ))),
                    ),
            )
            .child(if self.state.program.rules.is_empty() {
                div()
                    .px_3()
                    .py_4()
                    .rounded(RADIUS_CONTROL)
                    .bg(p.well)
                    .child(
                        Label::new("当前没有宏规则。点击右上角「新增规则」创建第一条规则。")
                            .text_size(BODY)
                            .text_color(p.muted),
                    )
                    .into_any_element()
            } else if two_col {
                div()
                    .w_full()
                    .grid()
                    .grid_cols(2)
                    .gap_2()
                    .items_start()
                    .children(rows)
                    .into_any_element()
            } else {
                div().flex().flex_col().children(rows).into_any_element()
            })
            .into_any_element()
    }

    fn render_editor_card(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let onboard_route = self.state.selected_onboard_route();
        let new_rule_form = self.show_new_rule_form.then(|| {
            div()
                .id("macros-new-rule-form")
                .p_3()
                .bg(p.well)
                .border_t_1()
                .border_b_1()
                .border_color(p.border)
                .flex()
                .flex_col()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            Field::text(&self.new_rule_name)
                                .id("macros-new-name")
                                .accessibility_id("macros-new-name")
                                .aria_label("新宏规则名称")
                                .min_w(px(160.)),
                        )
                        .child(
                            Field::text(&self.new_rule_trigger)
                                .id("macros-new-trigger")
                                .accessibility_id("macros-new-trigger")
                                .aria_label("新宏触发按键名称")
                                .mono()
                                .min_w(px(180.)),
                        ),
                )
                .child(div().flex().flex_wrap().items_center().gap_2().children(
                    EXECUTION_PREFERENCES.into_iter().map(|pref| {
                        Button::new(format!(
                            "macros-new-pref:{}",
                            execution_preference_code(pref)
                        ))
                        .xsmall()
                        .selected(self.new_rule_pref == pref)
                        .label(execution_preference_label(pref))
                        .on_click(cx.listener(move |page, _, _, cx| {
                            page.new_rule_pref = pref;
                            cx.notify();
                        }))
                    }),
                ))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("macros-new-cancel")
                                .small()
                                .outline()
                                .label("取消")
                                .on_click(cx.listener(|page, _, _, cx| {
                                    page.show_new_rule_form = false;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("macros-new-confirm")
                                .accessibility_id("macros-new-confirm")
                                .small()
                                .primary()
                                .label("创建规则")
                                .on_click(cx.listener(|page, _, window, cx| {
                                    let name = page.new_rule_name.read(cx).value().to_string();
                                    let trig = page.new_rule_trigger.read(cx).value().to_string();
                                    let Ok(default_key) = CanonicalInputId::parse("KeyA") else {
                                        page.state.last_error = Some("默认按键标识无效。".into());
                                        cx.notify();
                                        return;
                                    };
                                    let default_action = MacroAction::Hid(MacroHidAction::KeyTap {
                                        input: default_key,
                                        hold_ms: Some(15),
                                    });
                                    if page
                                        .state
                                        .add_rule(
                                            &name,
                                            &trig,
                                            page.new_rule_mode,
                                            page.new_rule_pref,
                                            vec![default_action],
                                        )
                                        .is_ok()
                                    {
                                        page.show_new_rule_form = false;
                                        page.new_rule_name
                                            .update(cx, |s, cx| s.set_value("", window, cx));
                                        page.trigger_edit
                                            .update(cx, |s, cx| s.set_value(trig, window, cx));
                                        page.persist_visual_program_async(cx);
                                    }
                                    cx.notify();
                                })),
                        ),
                )
        });

        let selected_body = match self.state.selected_rule() {
            None => div()
                .px_3()
                .py_3()
                .rounded(RADIUS_CONTROL)
                .bg(p.well)
                .child(
                    Label::new("请在上方选择一条宏规则进行编辑。")
                        .text_size(CAPTION)
                        .text_color(p.muted),
                )
                .into_any_element(),
            Some(rule) => {
                let rule_name = rule.name.clone();
                let current_trigger = rule.trigger.as_str().to_owned();
                let current_mods = rule.modifiers.clone();
                let current_mode = rule.trigger_mode;
                let current_pref = rule.preference;
                let steps = rule.actions.clone();
                let step_count = steps.len();

                let mut quick_steps: Vec<(&'static str, MacroAction)> = Vec::new();
                if let Ok(key_a) = CanonicalInputId::parse("KeyA") {
                    quick_steps.push((
                        "按下 KeyA",
                        MacroAction::Hid(MacroHidAction::KeyDown {
                            input: key_a.clone(),
                        }),
                    ));
                    quick_steps.push((
                        "抬起 KeyA",
                        MacroAction::Hid(MacroHidAction::KeyUp { input: key_a }),
                    ));
                }
                if let Ok(key_r) = CanonicalInputId::parse("KeyR") {
                    quick_steps.push((
                        "轻按 KeyR",
                        MacroAction::Hid(MacroHidAction::KeyTap {
                            input: key_r,
                            hold_ms: Some(15),
                        }),
                    ));
                }
                if let Ok(mouse_left) = CanonicalInputId::parse("mouse_left") {
                    quick_steps.push((
                        "鼠标按下",
                        MacroAction::Hid(MacroHidAction::MouseDown {
                            input: mouse_left.clone(),
                        }),
                    ));
                    quick_steps.push((
                        "鼠标抬起",
                        MacroAction::Hid(MacroHidAction::MouseUp {
                            input: mouse_left.clone(),
                        }),
                    ));
                    quick_steps.push((
                        "鼠标点击",
                        MacroAction::Hid(MacroHidAction::MouseClick {
                            input: mouse_left,
                            hold_ms: Some(15),
                        }),
                    ));
                }
                quick_steps.extend([
                    (
                        "相对移动",
                        MacroAction::Hid(MacroHidAction::MouseMoveRel { dx: 12, dy: 0 }),
                    ),
                    (
                        "滚轮向下",
                        MacroAction::Hid(MacroHidAction::MouseWheel {
                            delta_x: 0,
                            delta_y: -1,
                        }),
                    ),
                    (
                        "延时 50ms",
                        MacroAction::Hid(MacroHidAction::Delay { ms: 50 }),
                    ),
                    (
                        "按住切层 L1",
                        MacrosState::sample_layer_action(1, LayerActionKind::Momentary),
                    ),
                    (
                        "切换图层 L1",
                        MacrosState::sample_layer_action(1, LayerActionKind::Toggle),
                    ),
                    (
                        "设为基底层 L0",
                        MacrosState::sample_layer_action(0, LayerActionKind::Set),
                    ),
                    ("设备控制（静音）", self.state.sample_device_patch_action()),
                    (
                        "切换配置",
                        MacrosState::sample_switch_profile_action("fps-arena"),
                    ),
                ]);

                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_3()
                                    .child(
                                        Label::new(format!("正在编辑：{rule_name}"))
                                            .text_size(BODY)
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(p.ink),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .child(
                                                Label::new("当前触发：")
                                                    .text_size(CAPTION)
                                                    .text_color(p.secondary),
                                            )
                                            .child(
                                                Label::new(current_trigger)
                                                    .font(mono_font(cx))
                                                    .text_size(CAPTION)
                                                    .text_color(p.accent_ink),
                                            ),
                                    ),
                            )
                            .when_some(onboard_route, |row, (_, _, _, max_slots)| {
                                let slot = self.state.onboard_slot.min(max_slots.saturating_sub(1));
                                row.child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            Button::new("macros-slot-dec")
                                                .xsmall()
                                                .outline()
                                                .label("-")
                                                .disabled(slot == 0 || self.flashing)
                                                .on_click(cx.listener(|page, _, _, cx| {
                                                    page.state.onboard_slot =
                                                        page.state.onboard_slot.saturating_sub(1);
                                                    cx.notify();
                                                })),
                                        )
                                        .child(div().text_size(CAPTION).child(
                                            mixed_telemetry_text(
                                                format!("槽位 {slot}"),
                                                p.secondary,
                                                cx,
                                            ),
                                        ))
                                        .child(
                                            Button::new("macros-slot-inc")
                                                .xsmall()
                                                .outline()
                                                .label("+")
                                                .disabled(slot + 1 >= max_slots || self.flashing)
                                                .on_click(cx.listener(move |page, _, _, cx| {
                                                    page.state.onboard_slot =
                                                        (page.state.onboard_slot + 1)
                                                            .min(max_slots.saturating_sub(1));
                                                    cx.notify();
                                                })),
                                        )
                                        .child(
                                            Button::new("macros-flash-onboard")
                                                .accessibility_id("macros-flash-onboard")
                                                .small()
                                                .outline()
                                                .label(if self.flashing {
                                                    "正在写入…"
                                                } else {
                                                    "写入板载固件"
                                                })
                                                .disabled(self.flashing)
                                                .on_click(cx.listener(|page, _, _, cx| {
                                                    page.flash_selected_onboard(cx);
                                                })),
                                        ),
                                )
                            }),
                    )
                    // Trigger input (standard logical names only)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                Label::new("触发按键（标准按键名称）")
                                    .text_size(CAPTION)
                                    .text_color(p.secondary),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        Field::text(&self.trigger_edit)
                                            .id("macros-trigger-input")
                                            .accessibility_id("macros-trigger-input")
                                            .aria_label("触发按键名称")
                                            .mono()
                                            .min_w(px(220.)),
                                    )
                                    .child(
                                        Button::new("macros-apply-trigger")
                                            .accessibility_id("macros-apply-trigger")
                                            .small()
                                            .outline()
                                            .label("应用触发键")
                                            .on_click(cx.listener(|page, _, _, cx| {
                                                let raw =
                                                    page.trigger_edit.read(cx).value().to_string();
                                                if page.state.update_selected_trigger(&raw).is_ok()
                                                {
                                                    page.persist_visual_program_async(cx);
                                                }
                                                cx.notify();
                                            })),
                                    ),
                            )
                            .child(div().flex().flex_wrap().gap_1().children(
                                CANONICAL_TRIGGER_CHOICES.iter().map(|&(cid, label)| {
                                    Button::new(format!("macros-trig-pick:{cid}"))
                                        .xsmall()
                                        .selected(rule.trigger.as_str() == cid)
                                        .label(label)
                                        .on_click(cx.listener(move |page, _, window, cx| {
                                            page.trigger_edit
                                                .update(cx, |s, cx| s.set_value(cid, window, cx));
                                            if page.state.update_selected_trigger(cid).is_ok() {
                                                page.persist_visual_program_async(cx);
                                            }
                                            cx.notify();
                                        }))
                                }),
                            )),
                    )
                    // Modifiers
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(
                                Label::new("修饰键：")
                                    .text_size(CAPTION)
                                    .text_color(p.secondary),
                            )
                            .children(MODIFIER_CHOICES.iter().map(|&(cid, label)| {
                                let active = current_mods.iter().any(|m| m.as_str() == cid);
                                Button::new(format!("macros-mod:{cid}"))
                                    .xsmall()
                                    .selected(active)
                                    .label(label)
                                    .on_click(cx.listener(move |page, _, _, cx| {
                                        if page.state.toggle_selected_modifier(cid).is_ok() {
                                            page.persist_visual_program_async(cx);
                                        }
                                        cx.notify();
                                    }))
                            })),
                    )
                    // Trigger mode
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(
                                Label::new("触发模式：")
                                    .text_size(CAPTION)
                                    .text_color(p.secondary),
                            )
                            .children(TRIGGER_MODES.iter().map(|&(mode, label)| {
                                Button::new(format!("macros-mode:{label}"))
                                    .xsmall()
                                    .selected(current_mode == mode)
                                    .label(label)
                                    .on_click(cx.listener(move |page, _, _, cx| {
                                        page.state.set_selected_trigger_mode(mode);
                                        page.persist_visual_program_async(cx);
                                        cx.notify();
                                    }))
                            })),
                    )
                    // Execution preference
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(
                                Label::new("执行偏好：")
                                    .text_size(CAPTION)
                                    .text_color(p.secondary),
                            )
                            .children(EXECUTION_PREFERENCES.into_iter().map(|pref| {
                                let code = execution_preference_code(pref);
                                Button::new(format!("macros-pref-set:{code}"))
                                    .accessibility_id(format!("macros-pref-set:{code}"))
                                    .xsmall()
                                    .selected(current_pref == Some(pref))
                                    .label(execution_preference_label(pref))
                                    .on_click(cx.listener(move |page, _, _, cx| {
                                        page.state.set_selected_preference(pref);
                                        page.persist_visual_program_async(cx);
                                        cx.notify();
                                    }))
                            }))
                            .child(
                                Label::new("（主机模拟基于标准软件输入，无反作弊安全承诺）")
                                    .text_size(CAPTION)
                                    .text_color(p.warning_ink),
                            ),
                    )
                    // Step palette
                    .child(
                        div()
                            .pt_2()
                            .border_t_1()
                            .border_color(p.border)
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                Label::new("添加动作步骤：")
                                    .text_size(CAPTION)
                                    .text_color(p.secondary),
                            )
                            .child(
                                div().flex().flex_wrap().gap_1().children(
                                    quick_steps
                                        .into_iter()
                                        .enumerate()
                                        .map(|(i, (label, act))| {
                                            Button::new(format!("macros-add-step:{i}"))
                                                .xsmall()
                                                .outline()
                                                .label(label)
                                                .on_click(cx.listener(move |page, _, _, cx| {
                                                    page.state.append_step_to_selected(act.clone());
                                                    page.persist_visual_program_async(cx);
                                                    cx.notify();
                                                }))
                                        }),
                                ),
                            ),
                    )
                    // Ordered steps list
                    .child(div().flex().flex_col().gap_1().children(
                        steps.into_iter().enumerate().map(|(idx, step)| {
                            div()
                                .id(format!("macros-step:{idx}"))
                                .px_3()
                                .py_2()
                                .rounded(RADIUS_SHARP)
                                .bg(p.well)
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .justify_between()
                                .gap_2()
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            Label::new(format!("{}.", idx + 1))
                                                .font(mono_font(cx))
                                                .text_size(CAPTION)
                                                .text_color(p.muted),
                                        )
                                        .child(
                                            Label::new(macro_action_summary(&step))
                                                .text_size(CAPTION)
                                                .text_color(p.ink),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_1()
                                        .child(
                                            Button::new(format!("macros-step-up:{idx}"))
                                                .xsmall()
                                                .outline()
                                                .label("上移")
                                                .disabled(idx == 0)
                                                .on_click(cx.listener(move |page, _, _, cx| {
                                                    if page.state.move_selected_step_up(idx) {
                                                        page.persist_visual_program_async(cx);
                                                    }
                                                    cx.notify();
                                                })),
                                        )
                                        .child(
                                            Button::new(format!("macros-step-down:{idx}"))
                                                .xsmall()
                                                .outline()
                                                .label("下移")
                                                .disabled(idx + 1 >= step_count)
                                                .on_click(cx.listener(move |page, _, _, cx| {
                                                    if page.state.move_selected_step_down(idx) {
                                                        page.persist_visual_program_async(cx);
                                                    }
                                                    cx.notify();
                                                })),
                                        )
                                        .child(
                                            Button::new(format!("macros-step-del:{idx}"))
                                                .xsmall()
                                                .danger_outline()
                                                .label("移除")
                                                .on_click(cx.listener(move |page, _, _, cx| {
                                                    if page.state.remove_step_from_selected(idx) {
                                                        page.persist_visual_program_async(cx);
                                                    }
                                                    cx.notify();
                                                })),
                                        ),
                                )
                        }),
                    ))
                    .into_any_element()
            }
        };

        div()
            .id("macros-editor-card")
            .accessibility_id("macros-editor-card")
            .relative()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .child(chamfer_backdrop(
                p.panel_background(),
                p.border,
                RADIUS_CHAMFER,
                p,
            ))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(section_heading(
                        "macros-editor-heading",
                        "可视化普通宏编辑器",
                        cx,
                    ))
                    .child(status_pill(
                        "macros-rule-scope",
                        "跨设备纯数据规则",
                        p.secondary,
                        p,
                    )),
            )
            .children(new_rule_form)
            .when_some(self.state.last_flash_notice.as_ref(), |col, notice| {
                let tone = match notice.tone {
                    FlashNoticeTone::Online => NoticeTone::Online,
                    FlashNoticeTone::Warning => NoticeTone::Warning,
                    FlashNoticeTone::Danger => NoticeTone::Danger,
                };
                col.child(
                    NoticeBar::new("macros-flash-notice", tone, notice.title.clone())
                        .detail(notice.detail.clone())
                        .dismiss(
                            Button::new("macros-dismiss-flash")
                                .accessibility_label("关闭提示")
                                .on_click(cx.listener(|page, _, _, cx| {
                                    page.state.last_flash_notice = None;
                                    cx.notify();
                                })),
                        ),
                )
            })
            .when_some(self.state.validation_error.as_ref(), |col, err| {
                col.child(
                    NoticeBar::new(
                        "macros-editor-validation",
                        NoticeTone::Danger,
                        "规则校验错误",
                    )
                    .detail(err.clone()),
                )
            })
            .child(selected_body)
            .into_any_element()
    }

    fn render_luau_card(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let script_count = self.state.scripts.len();
        div()
            .id("macros-luau-card")
            .accessibility_id("macros-luau-card")
            .relative()
            .flex()
            .flex_col()
            .gap_3()
            .p_4()
            .child(chamfer_backdrop(
                p.panel_background(),
                p.border,
                RADIUS_CHAMFER,
                p,
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(section_heading(
                        "macros-luau-heading",
                        "*.macro.luau 脚本导入与编译",
                        cx,
                    ))
                    .child(
                        Label::new("脚本将在后台安全沙箱中一次性编译为宏规则，不阻塞界面，后台不常驻脚本引擎。")
                            .text_size(CAPTION)
                            .line_height(LH_CAPTION)
                            .text_color(p.secondary)
                            .whitespace_normal(),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        Field::text(&self.luau_name)
                            .id("macros-luau-name")
                            .accessibility_id("macros-luau-name")
                            .aria_label("Luau 宏脚本名称")
                            .min_w(px(220.)),
                    )
                    .child(
                        Button::new("macros-luau-compile")
                            .accessibility_id("macros-luau-compile")
                            .small()
                            .outline()
                            .label("后台编译并导入")
                            .on_click(cx.listener(|page, _, _, cx| {
                                let name = page.luau_name.read(cx).value().trim().to_owned();
                                let display_name = if name.is_empty() {
                                    "custom.macro.luau".to_owned()
                                } else {
                                    name
                                };
                                let source = page.luau_source.read(cx).value().to_string();
                                let existing: Vec<String> = page
                                    .state
                                    .scripts
                                    .iter()
                                    .map(|s| s.id.clone())
                                    .collect();
                                let id = generate_safe_id(
                                    display_name.trim_end_matches(".macro.luau"),
                                    "script",
                                    &existing,
                                );
                                page.compile_luau_async(id, display_name, source, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .h(px(96.))
                    .p_2()
                    .rounded(RADIUS_CONTROL)
                    .bg(p.well)
                    .border_1()
                    .border_color(p.control_border)
                    .child(
                        Textarea::new(&self.luau_source)
                            .appearance(false)
                            .bordered(false)
                            .accessibility_id("macros-luau-source")
                            .aria_label("Luau 宏脚本源码")
                            .font(mono_font(cx))
                            .text_size(CAPTION)
                            .text_color(p.ink)
                            .h_full()
                            .w_full(),
                    ),
            )
            .children(self.state.scripts.iter().enumerate().map(|(idx, script)| {
                let is_last = idx + 1 == script_count;
                let id = script.id.clone();
                let reload_id = id.clone();
                let reload_name = script.name.clone();
                let reload_src = script.source.clone();
                let remove_id = id.clone();
                let active_count = self
                    .state
                    .resolved_scripts
                    .get(&id)
                    .map(|rules| {
                        rules
                            .iter()
                            .filter(|r| {
                                matches!(r.state, rigpanel_platform::RuleBindingState::Active { .. })
                            })
                            .count()
                    })
                    .unwrap_or(0);
                let (status_text, status_ink, error_line) = match &script.status {
                    LuauImportState::Pending => ("待编译".to_owned(), p.muted, None),
                    LuauImportState::Compiling => ("后台编译中…".to_owned(), p.accent_ink, None),
                    LuauImportState::Compiled { rule_count } => (
                        if active_count == *rule_count {
                            format!("已编译（{rule_count} 条规则）")
                        } else {
                            format!("已编译（{rule_count} 条，{active_count} 条就绪）")
                        },
                        p.online_ink,
                        None,
                    ),
                    LuauImportState::Failed {
                        error,
                        preserved_previous_rules,
                    } => {
                        let label = if *preserved_previous_rules {
                            "编译失败 · 已保留上次有效规则".to_owned()
                        } else {
                            "编译失败".to_owned()
                        };
                        (label, p.danger_ink, Some(error.clone()))
                    }
                };
                let failed = error_line.is_some();
                div()
                    .id(format!("macros-script-row:{id}"))
                    .px_3()
                    .py_2()
                    .rounded(RADIUS_SHARP)
                    .bg(if failed { p.danger_bg } else { p.well })
                    .when(!is_last, |d| d.border_b_1().border_color(p.border))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div().text_size(BODY).child(mixed_telemetry_text(
                                            script.name.clone(),
                                            p.ink,
                                            cx,
                                        )),
                                    )
                                    .child(status_pill(
                                        format!("macros-script-status:{id}"),
                                        status_text,
                                        status_ink,
                                        p,
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .child(
                                        Button::new(format!("macros-luau-reload:{reload_id}"))
                                            .xsmall()
                                            .outline()
                                            .label("重新编译")
                                            .on_click(cx.listener(move |page, _, _, cx| {
                                                page.compile_luau_async(
                                                    reload_id.clone(),
                                                    reload_name.clone(),
                                                    reload_src.clone(),
                                                    cx,
                                                );
                                            })),
                                    )
                                    .child(
                                        Button::new(format!("macros-luau-remove:{remove_id}"))
                                            .xsmall()
                                            .danger_outline()
                                            .label("移除")
                                            .on_click(cx.listener(move |page, _, _, cx| {
                                                if page.state.remove_script(&remove_id) {
                                                    page.remove_script_async(remove_id.clone(), cx);
                                                }
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    )
                    .when_some(error_line, |col, err| {
                        col.child(
                            Label::new(err)
                                .text_size(CAPTION)
                                .line_height(LH_CAPTION)
                                .text_color(p.ink)
                                .whitespace_normal(),
                        )
                    })
            }))
            .into_any_element()
    }
}

impl Render for MacrosPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::new(cx);
        let width = window.viewport_size().width;
        let shell = PageShell::for_viewport(width, rail::rail_width(width));
        let show_disclosure = self.state.any_host_os_disclosure_needed();

        let body = div()
            .w_full()
            .pt_3()
            .pb_6()
            .flex()
            .flex_col()
            .gap_4()
            .when(show_disclosure, |col| {
                col.child(
                    NoticeBar::new(
                        "macros-anti-cheat-notice",
                        NoticeTone::Warning,
                        HOST_OS_DISCLOSURE_TITLE,
                    )
                    .detail(HOST_OS_DISCLOSURE_BODY),
                )
            })
            .when_some(self.state.last_release_note.as_ref(), |col, note| {
                col.child(
                    NoticeBar::new("macros-release-note", NoticeTone::Online, "输入安全释放")
                        .detail(note.clone())
                        .alert(false)
                        .dismiss(
                            Button::new("macros-dismiss-release")
                                .accessibility_label("关闭提示")
                                .on_click(cx.listener(|page, _, _, cx| {
                                    page.state.last_release_note = None;
                                    cx.notify();
                                })),
                        ),
                )
            })
            .child(self.render_rules_list(width >= px(1040.), p, cx))
            .child(self.render_editor_card(p, cx))
            .child(self.render_luau_card(p, cx));

        let add_rule_btn = {
            let btn = Button::new("macros-add-rule-toggle")
                .accessibility_id("macros-add-rule-toggle")
                .small()
                .label(if self.show_new_rule_form {
                    "收起新建"
                } else {
                    "新增规则"
                })
                .on_click(cx.listener(|page, _, _, cx| {
                    page.show_new_rule_form = !page.show_new_rule_form;
                    cx.notify();
                }));
            if self.show_new_rule_form {
                btn.outline()
            } else {
                btn.primary()
            }
        };

        div()
            .id("macros-page")
            .track_focus(&self.focus)
            .size_full()
            .flex()
            .flex_col()
            .bg(p.canvas_background())
            .text_color(p.ink)
            .font(ui_font(cx))
            .text_size(BODY)
            .child(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .bg(p.topbar_background())
                    .border_b_1()
                    .border_color(p.border)
                    .child(
                        shell
                            .band()
                            .min_h(px(48.))
                            .py_2()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .child(page_heading("macros-title", "宏与脚本", cx))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_3()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                Switch::new("macros-global-pause")
                                                    .accessibility_id("macros-global-pause")
                                                    .accessibility_label("全局暂停宏")
                                                    .checked(self.state.global_paused)
                                                    .on_change(cx.listener(
                                                        |page, &paused: &bool, _, cx| {
                                                            let reason = paused.then_some(
                                                                MacroReleaseReason::GlobalPause,
                                                            );
                                                            page.set_global_paused(paused, reason);
                                                            cx.notify();
                                                        },
                                                    )),
                                            )
                                            .child(
                                                Label::new("全局暂停")
                                                    .text_size(CAPTION)
                                                    .text_color(p.ink),
                                            ),
                                    )
                                    .child(
                                        Button::new("macros-release-all")
                                            .accessibility_id("macros-release-all")
                                            .small()
                                            .outline()
                                            .label("释放按下键")
                                            .on_click(cx.listener(|page, _, _, cx| {
                                                let _ = page.release_all_inputs(
                                                    MacroReleaseReason::ManualRelease,
                                                );
                                                cx.notify();
                                            })),
                                    )
                                    .child(add_rule_btn),
                            ),
                    ),
            )
            .child(shell.scroll("macros-scroll", body))
    }
}
