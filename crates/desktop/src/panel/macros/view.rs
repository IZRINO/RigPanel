//! GPUI view for the decoupled Macro IR visual editor, `*.macro.luau`
//! Compile-Once script manager (compiling off the UI thread via
//! `rigpanel_platform::compile_macro_with`), honest backend badges, missing-key
//! `Dormant` isolation, `Blocked` recovery hints, `Suspended` badges, and
//! prominent non-anti-cheat disclosure.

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
    CanonicalInputId, MACRO_IR_VERSION, MacroHidAction, MacroTriggerMode, PlatformContext,
};

use super::ir_dto::{ExecutionPreferenceDraft, MacroActionDraft, MacroProgramDraft};
use super::state::{
    CANONICAL_TRIGGER_CHOICES, HOST_OS_DISCLOSURE_BODY, HOST_OS_DISCLOSURE_TITLE, LuauImportState,
    MODIFIER_CHOICES, MacrosState, RuleViewMeta, TRIGGER_MODES, trigger_mode_label,
};
use crate::panel::{rail, shell::PageShell};
use crate::theme::controls::{
    Button, Field, NoticeBar, NoticeTone, Switch, chamfer_backdrop, mixed_telemetry_text,
    page_heading, section_heading, status_pill,
};
use crate::theme::{
    BODY, CAPTION, LH_CAPTION, Palette, RADIUS_CHAMFER, RADIUS_CONTROL, RADIUS_SHARP,
    focus_outline, mono_font, ui_font,
};

const COMPILE_TIMEOUT: Duration = Duration::from_secs(3);

pub(in crate::panel) struct MacrosPage {
    state: MacrosState,
    platform_ctx: Option<PlatformContext>,
    #[cfg(test)]
    synthetic: bool,
    show_new_rule_form: bool,
    new_rule_name: Entity<InputState>,
    new_rule_trigger: Entity<InputState>,
    new_rule_mode: MacroTriggerMode,
    new_rule_pref: ExecutionPreferenceDraft,
    trigger_edit: Entity<InputState>,
    luau_name: Entity<InputState>,
    luau_source: Entity<TextareaState>,
    focus: FocusHandle,
}

impl MacrosPage {
    pub(in crate::panel) fn new(
        platform_ctx: Option<PlatformContext>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let state = MacrosState::new();
        crate::lifecycle::register_macro_release_hook(state.release_handle());
        Self {
            state,
            platform_ctx,
            #[cfg(test)]
            synthetic: false,
            show_new_rule_form: false,
            new_rule_name: cx
                .new(|cx| InputState::new(window, cx).placeholder("例如：侧键快捷连发")),
            new_rule_trigger: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("如 mouse_back / F9（严禁 VK_*）")
                    .default_value("F9")
            }),
            new_rule_mode: MacroTriggerMode::OnceOnPress,
            new_rule_pref: ExecutionPreferenceDraft::OnboardOnly,
            trigger_edit: cx.new(|cx| {
                InputState::new(window, cx).placeholder("规范输入 ID，如 KeyA / mouse_back")
            }),
            luau_name: cx
                .new(|cx| InputState::new(window, cx).placeholder("例如：combo.macro.luau")),
            luau_source: cx.new(|cx| {
                TextareaState::new(window, cx)
                    .placeholder("粘贴 *.macro.luau 脚本（Compile-Once 隔离沙箱编译，无常驻 VM）")
            }),
            focus: cx.focus_handle(),
        }
    }

    pub(in crate::panel) fn focus_page(&self, window: &mut Window, cx: &mut App) {
        self.focus.focus(window, cx);
    }

    pub(in crate::panel) fn release_all_inputs(&mut self, reason: &'static str) -> usize {
        self.state.release_all_inputs(reason)
    }

    pub(in crate::panel) fn set_global_paused(&mut self, paused: bool, reason: &'static str) {
        let _ = self.state.set_global_paused(paused, reason);
    }

    #[cfg(test)]
    pub(in crate::panel) fn install_smoke_fixture(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use rigpanel_platform::{
            BindingPermissions, CapabilityId, DeviceCategory, InputSurfaceSpec, InputTriggerSpec,
            LogicalDeviceId, OnlineDeviceSurface, PhysicalDeviceKey, TriggerSource,
        };
        use std::collections::BTreeSet;

        self.synthetic = true;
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

        let tap_r = MacroActionDraft::Hid(MacroHidAction::KeyTap {
            input: CanonicalInputId::parse("KeyR").unwrap(),
            hold_ms: Some(12),
        });
        let tap_a = MacroActionDraft::Hid(MacroHidAction::KeyTap {
            input: CanonicalInputId::parse("KeyA").unwrap(),
            hold_ms: Some(10),
        });

        let first_id = self
            .state
            .add_rule(
                "板载侧键换弹",
                "mouse_back",
                MacroTriggerMode::OnceOnPress,
                ExecutionPreferenceDraft::OnboardOnly,
                vec![tap_r],
            )
            .ok();
        let _ = self.state.add_rule(
            "耳放一键静音",
            "F10",
            MacroTriggerMode::OnceOnPress,
            ExecutionPreferenceDraft::DeviceControlOnly,
            vec![MacrosState::sample_device_patch_action("nicehck.pureaural")],
        );
        let _ = self.state.add_rule(
            "办公文本快捷序列",
            "F9",
            MacroTriggerMode::OnceOnPress,
            ExecutionPreferenceDraft::HostFallbackAllowed,
            vec![
                tap_a.clone(),
                MacroActionDraft::Hid(MacroHidAction::Delay { ms: 20 }),
                MacroActionDraft::Hid(MacroHidAction::MouseClick {
                    input: CanonicalInputId::parse("mouse_left").unwrap(),
                    hold_ms: Some(15),
                }),
            ],
        );
        let _ = self.state.add_rule(
            "按键 + 耳放联动宏",
            "F8",
            MacroTriggerMode::OnceOnPress,
            ExecutionPreferenceDraft::HostFallbackAllowed,
            vec![
                tap_a.clone(),
                MacrosState::sample_device_patch_action("nicehck.pureaural"),
            ],
        );
        let _ = self.state.add_rule(
            "键盘编码器宏（缺键）",
            "encoder_press:0",
            MacroTriggerMode::OnceOnPress,
            ExecutionPreferenceDraft::HostFallbackAllowed,
            vec![tap_a.clone()],
        );
        let _ = self.state.add_rule(
            "混合规则未授权主机",
            "F12",
            MacroTriggerMode::OnceOnPress,
            ExecutionPreferenceDraft::OnboardOnly,
            vec![
                tap_a.clone(),
                MacrosState::sample_device_patch_action("nicehck.pureaural"),
            ],
        );
        self.state.selected_rule_id = first_id;
        if let Some(rule) = self.state.selected_rule() {
            let trig = rule.trigger.as_str().to_owned();
            self.trigger_edit
                .update(cx, |s, cx| s.set_value(trig, window, cx));
        }

        let sample_prog = MacroProgramDraft {
            ir_version: MACRO_IR_VERSION,
            name: "办公脚本".into(),
            description: Some("示例 Compile-Once 编译产物".into()),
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
        self.state
            .begin_luau_import(id.clone(), name.clone(), source.clone(), None);
        let ctx = self.platform_ctx.clone();
        #[cfg(test)]
        let synthetic = self.synthetic;
        #[cfg(not(test))]
        let synthetic = false;
        let work = cx.background_executor().spawn(async move {
            let Some(ctx) = ctx else {
                if synthetic {
                    return Err("未配置沙箱 worker 路径，已保留先前有效 IR（若有）".to_owned());
                }
                return Err("本地平台上下文不可用，无法启动隔离编译沙箱。".to_owned());
            };
            let compiled = rigpanel_platform::compile_macro_with(&ctx, &source, COMPILE_TIMEOUT)
                .map_err(|err| err.to_string())?;
            let json =
                serde_json::to_value(&compiled).map_err(|err| format!("IR 序列化失败：{err}"))?;
            serde_json::from_value::<MacroProgramDraft>(json)
                .map_err(|err| format!("IR 解析失败：{err}"))
        });
        cx.spawn(async move |view, cx| {
            let result = work.await;
            let _ = view.update(cx, |page, cx| {
                page.state.finish_luau_compile(&id, result);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn render_rules_list(&self, two_col: bool, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let selected_id = self.state.selected_rule_id.clone();
        let rows = self.state.program.rules.iter().map(|rule| {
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
            let border_color = if is_selected {
                p.accent
            } else if meta.status_pill == "条件受阻" {
                p.danger
            } else if meta.is_dormant {
                p.control_border
            } else {
                p.border
            };
            let bg = if meta.is_dormant {
                p.canvas
            } else if is_selected {
                p.accent_subtle
            } else {
                p.well
            };

            div()
                .id(format!("macro-rule-card:{id}"))
                .accessibility_id(format!("macro-rule-card:{id}"))
                .role(Role::Button)
                .aria_label(format!(
                    "{} · {} · {}",
                    rule.name,
                    meta.status_pill,
                    meta.backend_badge.unwrap_or("无绑定后端")
                ))
                .cursor_pointer()
                .px_3()
                .py_3()
                .rounded(RADIUS_SHARP)
                .border_1()
                .border_color(border_color)
                .bg(bg)
                .when(meta.is_dormant, |d| d.border_dashed())
                .focus_visible(move |s| focus_outline(s, p))
                .on_click(cx.listener(move |page, _, window, cx| {
                    page.state.selected_rule_id = Some(sel_id.clone());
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
                                        .text_color(if meta.is_dormant { p.muted } else { p.ink }),
                                )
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
                                    page.state.delete_rule(&del_id);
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
                            Label::new(format!("触发：{}", rule.trigger.as_str()))
                                .font(mono_font(cx))
                                .text_size(CAPTION)
                                .text_color(if meta.is_dormant {
                                    p.muted
                                } else {
                                    p.secondary
                                }),
                        )
                        .child(
                            Label::new(trigger_mode_label(rule.trigger_mode))
                                .text_size(CAPTION)
                                .text_color(p.muted),
                        )
                        .when_some(rule.preference, |row, pref| {
                            row.child(status_pill(
                                format!("macro-pref:{id}"),
                                pref.label(),
                                p.secondary,
                                p,
                            ))
                        })
                        .child(
                            Label::new(format!("{} 步", rule.actions.len()))
                                .font(mono_font(cx))
                                .text_size(CAPTION)
                                .text_color(p.muted),
                        ),
                )
                .child(
                    div()
                        .text_size(CAPTION)
                        .line_height(LH_CAPTION)
                        .whitespace_normal()
                        .child(mixed_telemetry_text(
                            meta.detail_hint,
                            if meta.is_dormant {
                                p.muted
                            } else if meta.status_pill == "条件受阻" {
                                p.danger_ink
                            } else {
                                p.secondary
                            },
                            cx,
                        )),
                )
                .when_some(meta.recovery_hint, |col, recovery| {
                    col.child(
                        div()
                            .text_size(CAPTION)
                            .line_height(LH_CAPTION)
                            .whitespace_normal()
                            .child(mixed_telemetry_text(
                                recovery,
                                if meta.status_pill == "条件受阻" {
                                    p.ink
                                } else {
                                    p.muted
                                },
                                cx,
                            )),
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
                        Label::new(format!("共 {} 条", self.state.program.rules.len()))
                            .font(mono_font(cx))
                            .text_size(CAPTION)
                            .text_color(p.muted),
                    ),
            )
            .child(if self.state.program.rules.is_empty() {
                div()
                    .px_3()
                    .py_4()
                    .rounded(RADIUS_CONTROL)
                    .bg(p.well)
                    .child(
                        Label::new(
                            "当前没有宏规则。点击右上角「新增规则」创建纯数据 Macro IR 规则。",
                        )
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
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .children(rows)
                    .into_any_element()
            })
            .into_any_element()
    }

    fn render_editor_card(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let new_rule_form = self.show_new_rule_form.then(|| {
            div()
                .id("macros-new-rule-form")
                .p_3()
                .rounded(RADIUS_CONTROL)
                .bg(p.well)
                .border_1()
                .border_color(p.control_border)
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
                                .aria_label("新宏触发输入 ID")
                                .mono()
                                .min_w(px(180.)),
                        ),
                )
                .child(div().flex().flex_wrap().items_center().gap_2().children(
                    ExecutionPreferenceDraft::ALL.into_iter().map(|pref| {
                        Button::new(format!("macros-new-pref:{}", pref.short_code()))
                            .xsmall()
                            .selected(self.new_rule_pref == pref)
                            .label(pref.label())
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
                                    let default_action =
                                        MacroActionDraft::Hid(MacroHidAction::KeyTap {
                                            input: CanonicalInputId::parse("KeyA").unwrap(),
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

                let quick_steps: Vec<(&'static str, MacroActionDraft)> = vec![
                    (
                        "按下 KeyA",
                        MacroActionDraft::Hid(MacroHidAction::KeyDown {
                            input: CanonicalInputId::parse("KeyA").unwrap(),
                        }),
                    ),
                    (
                        "抬起 KeyA",
                        MacroActionDraft::Hid(MacroHidAction::KeyUp {
                            input: CanonicalInputId::parse("KeyA").unwrap(),
                        }),
                    ),
                    (
                        "轻按 KeyR",
                        MacroActionDraft::Hid(MacroHidAction::KeyTap {
                            input: CanonicalInputId::parse("KeyR").unwrap(),
                            hold_ms: Some(15),
                        }),
                    ),
                    (
                        "鼠标按下",
                        MacroActionDraft::Hid(MacroHidAction::MouseDown {
                            input: CanonicalInputId::parse("mouse_left").unwrap(),
                        }),
                    ),
                    (
                        "鼠标抬起",
                        MacroActionDraft::Hid(MacroHidAction::MouseUp {
                            input: CanonicalInputId::parse("mouse_left").unwrap(),
                        }),
                    ),
                    (
                        "鼠标点击",
                        MacroActionDraft::Hid(MacroHidAction::MouseClick {
                            input: CanonicalInputId::parse("mouse_left").unwrap(),
                            hold_ms: Some(15),
                        }),
                    ),
                    (
                        "相对移动",
                        MacroActionDraft::Hid(MacroHidAction::MouseMoveRel { dx: 12, dy: 0 }),
                    ),
                    (
                        "滚轮向下",
                        MacroActionDraft::Hid(MacroHidAction::MouseWheel {
                            delta_x: 0,
                            delta_y: -1,
                        }),
                    ),
                    (
                        "延时 50ms",
                        MacroActionDraft::Hid(MacroHidAction::Delay { ms: 50 }),
                    ),
                    ("按住切层 L1", MacrosState::sample_layer_action(1, 0)),
                    ("切换图层 L1", MacrosState::sample_layer_action(1, 1)),
                    ("设为基底层 L0", MacrosState::sample_layer_action(0, 2)),
                    (
                        "设备控制（静音）",
                        MacrosState::sample_device_patch_action("nicehck.pureaural"),
                    ),
                    (
                        "切换配置",
                        MacrosState::sample_switch_profile_action("fps-arena"),
                    ),
                ];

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
                                Label::new(format!("正在编辑：{rule_name}"))
                                    .text_size(BODY)
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(p.ink),
                            )
                            .child(
                                Label::new(format!("当前触发：{current_trigger}"))
                                    .font(mono_font(cx))
                                    .text_size(CAPTION)
                                    .text_color(p.accent_ink),
                            ),
                    )
                    // Trigger input (CanonicalInputId only — never VK_*)
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                Label::new("触发输入（规范 CanonicalInputId，严禁 Windows VK_*）")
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
                                            .aria_label("触发输入 CanonicalInputId")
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
                                                let _ = page.state.update_selected_trigger(&raw);
                                                cx.notify();
                                            })),
                                    ),
                            )
                            .child(div().flex().flex_wrap().gap_1().children(
                                CANONICAL_TRIGGER_CHOICES.iter().map(|&(cid, label)| {
                                    Button::new(format!("macros-trig-pick:{cid}"))
                                        .xsmall()
                                        .selected(current_trigger == cid)
                                        .label(label)
                                        .on_click(cx.listener(move |page, _, window, cx| {
                                            page.trigger_edit
                                                .update(cx, |s, cx| s.set_value(cid, window, cx));
                                            let _ = page.state.update_selected_trigger(cid);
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
                                        let _ = page.state.toggle_selected_modifier(cid);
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
                            .children(ExecutionPreferenceDraft::ALL.into_iter().map(|pref| {
                                Button::new(format!("macros-pref-set:{}", pref.short_code()))
                                    .accessibility_id(format!(
                                        "macros-pref-set:{}",
                                        pref.short_code()
                                    ))
                                    .xsmall()
                                    .selected(current_pref == Some(pref))
                                    .label(pref.label())
                                    .on_click(cx.listener(move |page, _, _, cx| {
                                        page.state.set_selected_preference(pref);
                                        cx.notify();
                                    }))
                            }))
                            .child(
                                Label::new("（主机模拟基于 SendInput，无反作弊安全承诺）")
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
                                            Label::new(step.summary())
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
                                                    page.state.move_selected_step_up(idx);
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
                                                    page.state.move_selected_step_down(idx);
                                                    cx.notify();
                                                })),
                                        )
                                        .child(
                                            Button::new(format!("macros-step-del:{idx}"))
                                                .xsmall()
                                                .danger_outline()
                                                .label("移除")
                                                .on_click(cx.listener(move |page, _, _, cx| {
                                                    page.state.remove_step_from_selected(idx);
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
                        "macros-ir-version",
                        format!("Macro IR v{MACRO_IR_VERSION}"),
                        p.secondary,
                        p,
                    )),
            )
            .children(new_rule_form)
            .when_some(self.state.validation_error.as_ref(), |col, err| {
                col.child(
                    NoticeBar::new(
                        "macros-editor-validation",
                        NoticeTone::Danger,
                        "IR 校验错误",
                    )
                    .detail(err.clone()),
                )
            })
            .child(selected_body)
            .into_any_element()
    }

    fn render_luau_card(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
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
                        Label::new("所有脚本均在后台线程经隔离的 rigpanel-worker.exe 一次性编译为纯数据 IR（Compile-Once 沙箱，不阻塞界面线程，零常驻脚本虚拟机）。")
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
                            .primary()
                            .label("后台编译并导入")
                            .on_click(cx.listener(|page, _, _, cx| {
                                let name = page.luau_name.read(cx).value().trim().to_owned();
                                let display_name = if name.is_empty() {
                                    "custom.macro.luau".to_owned()
                                } else {
                                    name
                                };
                                let source = page.luau_source.read(cx).value().to_string();
                                let id = crate::panel::profiles::state::generate_safe_id(
                                    display_name.trim_end_matches(".macro.luau"),
                                    &[],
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
            .children(self.state.scripts.iter().map(|script| {
                let id = script.id.clone();
                let reload_id = id.clone();
                let reload_name = script.name.clone();
                let reload_src = script.source.clone();
                let remove_id = id.clone();
                let (status_text, status_ink, error_line) = match &script.status {
                    #[cfg(test)]
                    LuauImportState::Pending => ("待编译".to_owned(), p.muted, None),
                    LuauImportState::Compiling => ("后台编译中…".to_owned(), p.accent_ink, None),
                    LuauImportState::Compiled { rule_count } => {
                        (format!("已编译（{rule_count} 条规则）"), p.online_ink, None)
                    }
                    LuauImportState::Failed {
                        error,
                        preserved_previous_ir,
                    } => {
                        let label = if *preserved_previous_ir {
                            "编译失败 · 已保留上次有效 IR".to_owned()
                        } else {
                            "编译失败".to_owned()
                        };
                        (label, p.danger_ink, Some(error.clone()))
                    }
                };
                div()
                    .id(format!("macros-script-row:{id}"))
                    .px_3()
                    .py_2()
                    .rounded(RADIUS_SHARP)
                    .bg(p.well)
                    .border_1()
                    .border_color(if error_line.is_some() { p.danger } else { p.border })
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
                                        Label::new(script.name.clone())
                                            .font(mono_font(cx))
                                            .text_size(BODY)
                                            .text_color(p.ink),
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
                                                page.state.remove_script(&remove_id);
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
                                .text_color(p.danger_ink)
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
                                                        |page, &paused, _, cx| {
                                                            let reason = if paused {
                                                                "global_pause"
                                                            } else {
                                                                "resume"
                                                            };
                                                            page.set_global_paused(paused, reason);
                                                            if paused {
                                                                crate::lifecycle::trigger_macro_release_all(
                                                                    "global_pause",
                                                                );
                                                            }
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
                                                let _ = page.release_all_inputs("manual_release");
                                                crate::lifecycle::trigger_macro_release_all(
                                                    "manual_release",
                                                );
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        Button::new("macros-add-rule-toggle")
                                            .accessibility_id("macros-add-rule-toggle")
                                            .small()
                                            .primary()
                                            .label(if self.show_new_rule_form {
                                                "收起新建"
                                            } else {
                                                "新增规则"
                                            })
                                            .on_click(cx.listener(|page, _, _, cx| {
                                                page.show_new_rule_form = !page.show_new_rule_form;
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    ),
            )
            .child(shell.scroll("macros-scroll", body))
    }
}
