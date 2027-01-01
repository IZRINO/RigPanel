//! GPUI view for Global Profiles CRUD, manual pin precedence, non-atomic
//! 3-state multi-device apply diagnostics, foreground linkage / auto-pause
//! rules, and strict JSON import/export.

use gpui_kit::{
    ClipboardItem,
    component::{
        Disableable, Selectable, Sizable,
        input::{InputState, Textarea, TextareaState},
        label::Label,
    },
    prelude::*,
    *,
};
use rigpanel_platform::{
    ApplyState, CapabilityError, DevicePatchExecutor, LogicalDeviceId, PlatformContext,
    ProfileStore, SettingKey, SettingValue, TargetAvailability,
};

use super::state::{
    DiagnosticBannerMode, ProfileNotice, ProfileNoticeKind, ProfilesState, apply_state_label,
    availability_label,
};
use crate::panel::{rail, shell::PageShell};
use crate::theme::controls::{
    Button, Field, NoticeBar, NoticeTone, Switch, chamfer_backdrop, mixed_telemetry_text,
    page_heading, section_heading, status_pill,
};
use crate::theme::{
    BODY, CAPTION, LH_BODY, LH_CAPTION, Palette, RADIUS_CHAMFER, RADIUS_CONTROL, RADIUS_SHARP,
    focus_outline, mono_font, ui_font,
};

struct UiPreviewExecutor;

impl DevicePatchExecutor for UiPreviewExecutor {
    fn check_target(&self, _: &LogicalDeviceId, _: &SettingKey) -> TargetAvailability {
        TargetAvailability::Offline
    }

    fn read_verified(
        &self,
        _: &LogicalDeviceId,
        _: &SettingKey,
    ) -> Result<Option<SettingValue>, CapabilityError> {
        Ok(None)
    }

    fn apply_setting(
        &mut self,
        _: &LogicalDeviceId,
        _: &SettingValue,
    ) -> rigpanel_platform::ApplyOutcome {
        rigpanel_platform::ApplyOutcome::not_executed("未连接授权实时写入通道，已安全跳过")
    }
}

pub(in crate::panel) struct ProfilesPage {
    state: ProfilesState,
    platform_ctx: Option<PlatformContext>,
    #[cfg(test)]
    synthetic: bool,
    show_create_form: bool,
    show_rename_form: bool,
    show_rule_form: bool,
    new_name: Entity<InputState>,
    new_desc: Entity<InputState>,
    rename_name: Entity<InputState>,
    rename_desc: Entity<InputState>,
    rule_name: Entity<InputState>,
    rule_procs: Entity<InputState>,
    rule_priority: Entity<InputState>,
    rule_pause_host: bool,
    rule_target_profile: Option<String>,
    import_json: Entity<TextareaState>,
    focus: FocusHandle,
}

impl ProfilesPage {
    pub(in crate::panel) fn new(
        platform_ctx: Option<PlatformContext>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            state: ProfilesState::new(),
            platform_ctx,
            #[cfg(test)]
            synthetic: false,
            show_create_form: false,
            show_rename_form: false,
            show_rule_form: false,
            new_name: cx.new(|cx| InputState::new(window, cx).placeholder("例如：竞技 FPS")),
            new_desc: cx.new(|cx| InputState::new(window, cx).placeholder("可选说明")),
            rename_name: cx.new(|cx| InputState::new(window, cx).placeholder("输入新名称")),
            rename_desc: cx.new(|cx| InputState::new(window, cx).placeholder("可选说明")),
            rule_name: cx
                .new(|cx| InputState::new(window, cx).placeholder("例如：反作弊游戏暂停宏")),
            rule_procs: cx
                .new(|cx| InputState::new(window, cx).placeholder("例如：game.exe, launcher.exe")),
            rule_priority: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("100")
                    .default_value("100")
            }),
            rule_pause_host: false,
            rule_target_profile: None,
            import_json: cx.new(|cx| {
                TextareaState::new(window, cx).placeholder(
                    "粘贴配置 JSON（禁止包含 hid_frame、protocol_frame、grant、session_id 等字段）",
                )
            }),
            focus: cx.focus_handle(),
        }
    }

    pub(in crate::panel) fn focus_page(&self, window: &mut Window, cx: &mut App) {
        self.focus.focus(window, cx);
    }

    pub(in crate::panel) fn set_known_devices(&mut self, devices: Vec<(LogicalDeviceId, String)>) {
        self.state.set_known_devices(devices);
    }

    pub(in crate::panel) fn load_from_disk_if_needed(&mut self, cx: &mut Context<Self>) {
        #[cfg(test)]
        if self.synthetic {
            return;
        }
        if self.state.loaded_from_disk {
            return;
        }
        let Some(ctx) = self.platform_ctx.clone() else {
            return;
        };
        let store = ProfileStore::from_data_dir(ctx.data_dir());
        let work = cx.background_executor().spawn(async move { store.list() });
        cx.spawn(async move |view, cx| {
            let result = work.await;
            let _ = view.update(cx, |page, cx| {
                page.state.loaded_from_disk = true;
                match result {
                    Ok(profiles) => {
                        page.state.engine = rigpanel_platform::ForegroundLinkageEngine::new();
                        for p in &profiles {
                            page.state.engine.register_profile(p.clone());
                        }
                        let mut noop = UiPreviewExecutor;
                        page.state
                            .engine
                            .set_rules(page.state.rules.clone(), &mut noop);
                        page.state.profiles = profiles;
                        if page.state.selected_id.is_none() {
                            page.state.selected_id =
                                page.state.profiles.first().map(|p| p.id.clone());
                        }
                    }
                    Err(err) => {
                        page.state.notice = Some(ProfileNotice::danger(
                            "未能读取配置列表",
                            super::state::format_profile_error(&err),
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn persist_profile_async(&self, profile_id: &str, cx: &mut Context<Self>) {
        #[cfg(test)]
        if self.synthetic {
            return;
        }
        let Some(ctx) = self.platform_ctx.clone() else {
            return;
        };
        let Some(profile) = self
            .state
            .profiles
            .iter()
            .find(|p| p.id == profile_id)
            .cloned()
        else {
            return;
        };
        let work = cx.background_executor().spawn(async move {
            let store = ProfileStore::from_data_dir(ctx.data_dir());
            store.save(&profile)
        });
        cx.spawn(async move |view, cx| {
            if let Err(err) = work.await {
                let _ = view.update(cx, |page, cx| {
                    page.state.notice = Some(ProfileNotice::danger(
                        "未能保存配置",
                        super::state::format_profile_error(&err),
                    ));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn delete_profile_async(&self, profile_id: String, cx: &mut Context<Self>) {
        #[cfg(test)]
        if self.synthetic {
            return;
        }
        let Some(ctx) = self.platform_ctx.clone() else {
            return;
        };
        let work = cx.background_executor().spawn(async move {
            let store = ProfileStore::from_data_dir(ctx.data_dir());
            store.delete(&profile_id)
        });
        cx.spawn(async move |_, _| {
            let _ = work.await;
        })
        .detach();
    }

    #[cfg(test)]
    pub(in crate::panel) fn install_smoke_fixture(&mut self, cx: &mut Context<Self>) {
        use rigpanel_platform::{
            CapabilityId, DigitalFilter, GlobalProfile, PROFILE_SCHEMA_VERSION,
            ProfileApplyItemReport, ProfileApplyReport, ProfileTarget, Setting,
        };
        self.synthetic = true;
        self.state.loaded_from_disk = true;
        let mouse_id = LogicalDeviceId::new("example.atk-f1-extreme-demo");
        let kb_id = LogicalDeviceId::new("example.asus-tx75-analog-demo");
        let dac_id = LogicalDeviceId::new("nicehck.pureaural");
        self.state.set_known_devices(vec![
            (mouse_id.clone(), "ATK F1 EXTREME 2.0".into()),
            (kb_id.clone(), "ASUS TX75 Analog".into()),
            (dac_id.clone(), "PureAural 耳放".into()),
        ]);

        let profiles = vec![
            GlobalProfile {
                schema_version: PROFILE_SCHEMA_VERSION,
                id: "fps-arena".into(),
                name: "竞技 FPS".into(),
                description: Some("低延时回报率 + 脚步声均衡器预设".into()),
                macro_set_id: Some("fps-set".into()),
                targets: vec![
                    ProfileTarget {
                        logical_device: mouse_id.clone(),
                        settings: vec![SettingValue::Standard(Setting::DeviceVolume(65))],
                    },
                    ProfileTarget {
                        logical_device: kb_id.clone(),
                        settings: vec![SettingValue::Standard(Setting::DigitalFilter(
                            DigitalFilter::FastLl,
                        ))],
                    },
                    ProfileTarget {
                        logical_device: dac_id.clone(),
                        settings: vec![SettingValue::Standard(Setting::DeviceVolume(72))],
                    },
                ],
            },
            GlobalProfile {
                schema_version: PROFILE_SCHEMA_VERSION,
                id: "work-office".into(),
                name: "日常办公".into(),
                description: Some("适中音量与快捷宏集".into()),
                macro_set_id: Some("office-set".into()),
                targets: vec![ProfileTarget {
                    logical_device: dac_id.clone(),
                    settings: vec![SettingValue::Standard(Setting::DeviceVolume(42))],
                }],
            },
            GlobalProfile {
                schema_version: PROFILE_SCHEMA_VERSION,
                id: "night-quiet".into(),
                name: "深夜静谧".into(),
                description: Some("低音量护耳模式".into()),
                macro_set_id: None,
                targets: vec![ProfileTarget {
                    logical_device: dac_id.clone(),
                    settings: vec![SettingValue::Standard(Setting::DeviceVolume(24))],
                }],
            },
        ];
        self.state.profiles = profiles.clone();
        for p in &profiles {
            self.state.engine.register_profile(p.clone());
        }
        self.state.selected_id = Some("fps-arena".into());
        self.rule_target_profile = Some("fps-arena".into());
        self.state.last_focused_exe = Some("game.exe".into());
        let _ = self.state.add_rule(
            "反作弊游戏暂停",
            "anticheat-game.exe",
            200,
            None,
            None,
            true,
        );
        let _ = self.state.add_rule(
            "FPS 游戏联动（同权先存）",
            "game.exe, shooter.exe",
            100,
            Some("fps-arena".into()),
            Some("fps-set".into()),
            false,
        );
        let _ = self.state.add_rule(
            "办公编辑器（同权后存）",
            "game.exe, editor.exe",
            100,
            Some("work-office".into()),
            Some("office-set".into()),
            false,
        );
        let disabled_id = self
            .state
            .add_rule(
                "深夜视频（已停用示例）",
                "player.exe",
                50,
                Some("night-quiet".into()),
                None,
                false,
            )
            .ok();
        if let Some(id) = disabled_id {
            self.state.toggle_rule_enabled(&id);
        }
        self.state.notice = None;
        self.state.last_apply_report = Some(ProfileApplyReport {
            profile_id: "fps-arena".into(),
            is_atomic_transaction: false,
            items: vec![
                ProfileApplyItemReport {
                    target: mouse_id,
                    key: SettingKey::Standard(CapabilityId::MouseDpiActive),
                    state: ApplyState::Verified,
                    skip_reason: None,
                    verified_value: Some(SettingValue::Standard(Setting::DeviceVolume(65))),
                    detail: Some("写后读回核验一致".into()),
                },
                ProfileApplyItemReport {
                    target: kb_id,
                    key: SettingKey::Standard(CapabilityId::KeyboardActuation),
                    state: ApplyState::NotExecuted,
                    skip_reason: Some(TargetAvailability::Unauthorized),
                    verified_value: None,
                    detail: Some("目标未授予调节权限，已安全跳过（零猜测写入）".into()),
                },
                ProfileApplyItemReport {
                    target: dac_id,
                    key: SettingKey::Standard(CapabilityId::AudioDeviceVolume),
                    state: ApplyState::UnverifiedNotRestored,
                    skip_reason: None,
                    verified_value: None,
                    detail: Some("写后读回超时，停止自动恢复与重试".into()),
                },
            ],
        });
        cx.notify();
    }

    fn render_notice(&self, p: Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let notice = self.state.notice.as_ref()?;
        let tone = match notice.kind {
            ProfileNoticeKind::Info => NoticeTone::Info,
            ProfileNoticeKind::Online => NoticeTone::Online,
            ProfileNoticeKind::Warning => NoticeTone::Warning,
            ProfileNoticeKind::Danger => NoticeTone::Danger,
        };
        let _ = p;
        Some(
            NoticeBar::new("profiles-notice", tone, notice.title.clone())
                .detail(notice.detail.clone())
                .dismiss(
                    Button::new("profiles-dismiss-notice")
                        .accessibility_id("profiles-dismiss-notice")
                        .accessibility_label("关闭提示")
                        .on_click(cx.listener(|page, _, _, cx| {
                            page.state.notice = None;
                            cx.notify();
                        })),
                )
                .into_any_element(),
        )
    }

    fn render_profiles_card(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let selected_id = self.state.selected_id.clone();
        let pinned_id = self.state.pinned_profile_id().map(str::to_owned);
        let selected_is_pinned =
            selected_id.is_some() && selected_id.as_deref() == pinned_id.as_deref();
        let has_selected = selected_id.is_some();

        let rows = self.state.profiles.iter().map(|profile| {
            let id = profile.id.clone();
            let is_selected = selected_id.as_deref() == Some(id.as_str());
            let is_pinned = pinned_id.as_deref() == Some(id.as_str());
            let target_count = profile.targets.len();
            let name = profile.name.clone();
            let desc = profile.description.clone();
            let macro_set = profile.macro_set_id.clone();
            div()
                .id(format!("profile-row:{id}"))
                .accessibility_id(format!("profile-row:{id}"))
                .role(Role::Button)
                .aria_label(format!(
                    "{name}{}",
                    if is_pinned {
                        "（已手动固定）"
                    } else {
                        ""
                    }
                ))
                .cursor_pointer()
                .px_3()
                .py_3()
                .rounded(RADIUS_CONTROL)
                .border_1()
                .border_color(if is_selected { p.accent } else { p.border })
                .bg(if is_selected { p.accent_subtle } else { p.well })
                .focus_visible(move |s| focus_outline(s, p))
                .on_click(cx.listener(move |page, _, _, cx| {
                    page.state.selected_id = Some(id.clone());
                    page.show_rename_form = false;
                    cx.notify();
                }))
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
                                .items_center()
                                .gap_2()
                                .child(
                                    Label::new(name)
                                        .text_size(BODY)
                                        .line_height(LH_BODY)
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(p.ink),
                                )
                                .when(is_pinned, |row| {
                                    row.child(status_pill(
                                        format!("profile-pinned-pill:{}", profile.id),
                                        "已固定",
                                        p.accent_ink,
                                        p,
                                    ))
                                }),
                        )
                        .child(
                            Label::new(format!("{target_count} 台设备"))
                                .font(mono_font(cx))
                                .text_size(CAPTION)
                                .line_height(LH_CAPTION)
                                .text_color(p.muted),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(
                            Label::new(profile.id.clone())
                                .font(mono_font(cx))
                                .text_size(CAPTION)
                                .line_height(LH_CAPTION)
                                .text_color(if is_selected { p.secondary } else { p.muted }),
                        )
                        .when_some(macro_set, |row, set_id| {
                            row.child(status_pill(
                                format!("profile-macro-set:{}", profile.id),
                                format!("宏集 {set_id}"),
                                p.secondary,
                                p,
                            ))
                        }),
                )
                .when_some(desc, |col, text| {
                    col.child(
                        Label::new(text)
                            .text_size(CAPTION)
                            .line_height(LH_CAPTION)
                            .text_color(p.secondary)
                            .whitespace_normal(),
                    )
                })
        });

        let create_form = self.show_create_form.then(|| {
            div()
                .id("profiles-create-form")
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
                            Field::text(&self.new_name)
                                .id("profiles-new-name")
                                .accessibility_id("profiles-new-name")
                                .aria_label("新配置名称")
                                .min_w(px(160.)),
                        )
                        .child(
                            Field::text(&self.new_desc)
                                .id("profiles-new-desc")
                                .accessibility_id("profiles-new-desc")
                                .aria_label("新配置说明")
                                .min_w(px(180.)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("profiles-create-cancel")
                                .small()
                                .outline()
                                .label("取消")
                                .on_click(cx.listener(|page, _, _, cx| {
                                    page.show_create_form = false;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("profiles-create-confirm")
                                .accessibility_id("profiles-create-confirm")
                                .small()
                                .primary()
                                .label("保存新配置")
                                .on_click(cx.listener(|page, _, window, cx| {
                                    let name = page.new_name.read(cx).value().to_string();
                                    let desc = page.new_desc.read(cx).value().to_string();
                                    match page.state.create_profile(&name, Some(&desc), None) {
                                        Ok(id) => {
                                            page.show_create_form = false;
                                            page.new_name
                                                .update(cx, |s, cx| s.set_value("", window, cx));
                                            page.new_desc
                                                .update(cx, |s, cx| s.set_value("", window, cx));
                                            page.persist_profile_async(&id, cx);
                                        }
                                        Err(err) => {
                                            page.state.notice =
                                                Some(ProfileNotice::danger("创建配置失败", err));
                                        }
                                    }
                                    cx.notify();
                                })),
                        ),
                )
        });

        let rename_form = self.show_rename_form.then(|| {
            div()
                .id("profiles-rename-form")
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
                            Field::text(&self.rename_name)
                                .id("profiles-rename-name")
                                .accessibility_id("profiles-rename-name")
                                .aria_label("配置新名称")
                                .min_w(px(160.)),
                        )
                        .child(
                            Field::text(&self.rename_desc)
                                .id("profiles-rename-desc")
                                .accessibility_id("profiles-rename-desc")
                                .aria_label("配置新说明")
                                .min_w(px(180.)),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("profiles-rename-cancel")
                                .small()
                                .outline()
                                .label("取消")
                                .on_click(cx.listener(|page, _, _, cx| {
                                    page.show_rename_form = false;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("profiles-rename-confirm")
                                .accessibility_id("profiles-rename-confirm")
                                .small()
                                .primary()
                                .label("确认重命名")
                                .on_click(cx.listener(|page, _, _, cx| {
                                    let Some(id) = page.state.selected_id.clone() else {
                                        return;
                                    };
                                    let name = page.rename_name.read(cx).value().to_string();
                                    let desc = page.rename_desc.read(cx).value().to_string();
                                    match page.state.rename_profile(&id, &name, Some(&desc)) {
                                        Ok(()) => {
                                            page.show_rename_form = false;
                                            page.persist_profile_async(&id, cx);
                                        }
                                        Err(err) => {
                                            page.state.notice =
                                                Some(ProfileNotice::danger("重命名失败", err));
                                        }
                                    }
                                    cx.notify();
                                })),
                        ),
                )
        });

        div()
            .id("profiles-list-card")
            .accessibility_id("profiles-list-card")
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
                    .child(section_heading("profiles-list-heading", "全局配置", cx))
                    .child(
                        Label::new(format!("共 {} 份", self.state.profiles.len()))
                            .font(mono_font(cx))
                            .text_size(CAPTION)
                            .text_color(p.muted),
                    ),
            )
            .children(create_form)
            .children(rename_form)
            .child(if self.state.profiles.is_empty() {
                div()
                    .px_3()
                    .py_4()
                    .rounded(RADIUS_CONTROL)
                    .bg(p.well)
                    .child(
                        Label::new("尚未创建任何全局配置。点击右上角「新建配置」或在下方粘贴合法 JSON 导入。")
                            .text_size(BODY)
                            .line_height(LH_BODY)
                            .text_color(p.muted)
                            .whitespace_normal(),
                    )
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .children(rows)
                    .into_any_element()
            })
            .child(
                div()
                    .pt_2()
                    .border_t_1()
                    .border_color(p.border)
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("profiles-pin-toggle")
                            .accessibility_id("profiles-pin-toggle")
                            .small()
                            .selected(selected_is_pinned)
                            .label(if selected_is_pinned {
                                "解除固定"
                            } else {
                                "手动固定"
                            })
                            .disabled(!has_selected)
                            .on_click(cx.listener(|page, _, _, cx| {
                                if let Some(id) = page.state.selected_id.clone() {
                                    if page.state.pinned_profile_id() == Some(id.as_str()) {
                                        page.state.unpin_profile();
                                    } else if let Err(err) = page.state.pin_profile(&id) {
                                        page.state.notice =
                                            Some(ProfileNotice::danger("固定失败", err));
                                    }
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        Button::new("profiles-rename-toggle")
                            .accessibility_id("profiles-rename-toggle")
                            .small()
                            .outline()
                            .label("重命名")
                            .disabled(!has_selected)
                            .on_click(cx.listener(|page, _, window, cx| {
                                if let Some(profile) = page.state.selected_profile() {
                                    let name = profile.name.clone();
                                    let desc = profile.description.clone().unwrap_or_default();
                                    page.rename_name
                                        .update(cx, |s, cx| s.set_value(name, window, cx));
                                    page.rename_desc
                                        .update(cx, |s, cx| s.set_value(desc, window, cx));
                                    page.show_rename_form = !page.show_rename_form;
                                    page.show_create_form = false;
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        Button::new("profiles-duplicate")
                            .accessibility_id("profiles-duplicate")
                            .small()
                            .outline()
                            .label("复制")
                            .disabled(!has_selected)
                            .on_click(cx.listener(|page, _, _, cx| {
                                if let Some(id) = page.state.selected_id.clone() {
                                    match page.state.duplicate_profile(&id) {
                                        Ok(new_id) => page.persist_profile_async(&new_id, cx),
                                        Err(err) => {
                                            page.state.notice =
                                                Some(ProfileNotice::danger("复制失败", err));
                                        }
                                    }
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        Button::new("profiles-delete")
                            .accessibility_id("profiles-delete")
                            .small()
                            .danger_outline()
                            .label("删除")
                            .disabled(!has_selected)
                            .on_click(cx.listener(|page, _, _, cx| {
                                if let Some(id) = page.state.selected_id.clone() {
                                    match page.state.delete_profile(&id) {
                                        Ok(()) => page.delete_profile_async(id, cx),
                                        Err(err) => {
                                            page.state.notice =
                                                Some(ProfileNotice::danger("删除失败", err));
                                        }
                                    }
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        Button::new("profiles-apply")
                            .accessibility_id("profiles-apply")
                            .small()
                            .primary()
                            .label("应用到已连接设备")
                            .disabled(!has_selected)
                            .on_click(cx.listener(|page, _, _, cx| {
                                let mut exec = UiPreviewExecutor;
                                let _ = page.state.apply_selected_profile(&mut exec);
                                cx.notify();
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_diagnostics_card(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let report = self.state.last_apply_report.as_ref();
        div()
            .id("profiles-diagnostics-card")
            .accessibility_id("profiles-diagnostics-card")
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
                        "profiles-diagnostics-heading",
                        "跨设备应用诊断",
                        cx,
                    ))
                    .child(status_pill(
                        "profiles-non-atomic-badge",
                        "非原子事务 · 逐项核验",
                        p.secondary,
                        p,
                    )),
            )
            .child(
                Label::new("跨设备写入并非原子事务，单个设备失败或离线不会回滚其他设备已核验项，也不会执行猜测性写入。")
                    .text_size(CAPTION)
                    .line_height(LH_CAPTION)
                    .text_color(p.secondary)
                    .whitespace_normal(),
            )
            .child(match report {
                None => div()
                    .px_3()
                    .py_3()
                    .rounded(RADIUS_CONTROL)
                    .bg(p.well)
                    .child(
                        Label::new("尚未执行配置应用。点击「应用到已连接设备」后在此查看逐项三态结果。")
                            .text_size(CAPTION)
                            .line_height(LH_CAPTION)
                            .text_color(p.muted)
                            .whitespace_normal(),
                    )
                    .into_any_element(),
                Some(report) => div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(status_pill(
                                "profiles-diag-verified-count",
                                format!("已验证 {}", report.verified_count()),
                                p.online_ink,
                                p,
                            ))
                            .child(status_pill(
                                "profiles-diag-skipped-count",
                                format!("未执行 {}", report.not_executed_count()),
                                p.muted,
                                p,
                            ))
                            .child(status_pill(
                                "profiles-diag-unverified-count",
                                format!("待核实未恢复 {}", report.unverified_not_restored_count()),
                                p.danger_ink,
                                p,
                            )),
                    )
                    .children(report.items.iter().enumerate().map(|(idx, item)| {
                        let state_text = apply_state_label(item.state);
                        let state_ink = match item.state {
                            ApplyState::Verified => p.online_ink,
                            ApplyState::NotExecuted => p.muted,
                            ApplyState::UnverifiedNotRestored => p.danger_ink,
                        };
                        let dev_name = self.state.device_display_name(&item.target);
                        let detail_line = match (item.skip_reason, item.detail.as_deref()) {
                            (Some(avail), Some(detail)) => {
                                format!("{} · {detail}", availability_label(avail))
                            }
                            (Some(avail), None) => availability_label(avail).to_owned(),
                            (None, Some(detail)) => detail.to_owned(),
                            (None, None) => String::new(),
                        };
                        div()
                            .id(format!("profiles-diag-item:{idx}"))
                            .px_3()
                            .py_2()
                            .rounded(RADIUS_SHARP)
                            .bg(p.well)
                            .border_1()
                            .border_color(match item.state {
                                ApplyState::Verified => p.border,
                                ApplyState::NotExecuted => p.border,
                                ApplyState::UnverifiedNotRestored => p.danger,
                            })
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
                                        Label::new(dev_name)
                                            .text_size(BODY)
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(p.ink),
                                    )
                                    .child(status_pill(
                                        format!("profiles-diag-state:{idx}"),
                                        state_text,
                                        state_ink,
                                        p,
                                    )),
                            )
                            .child(
                                Label::new(format!(
                                    "{} · {}",
                                    item.target.plugin_id,
                                    item.key.display_name()
                                ))
                                .font(mono_font(cx))
                                .text_size(CAPTION)
                                .text_color(p.muted),
                            )
                            .when(!detail_line.is_empty(), |col| {
                                col.child(
                                    div()
                                        .text_size(CAPTION)
                                        .line_height(LH_CAPTION)
                                        .whitespace_normal()
                                        .child(mixed_telemetry_text(detail_line, p.secondary, cx)),
                                )
                            })
                    }))
                    .into_any_element(),
            })
            .into_any_element()
    }

    fn render_rules_card(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let sorted_indices = self.state.sorted_rule_indices();
        let total = sorted_indices.len();
        let rule_form = self.show_rule_form.then(|| {
            let target_label = self
                .rule_target_profile
                .as_deref()
                .and_then(|id| self.state.profile_name(id))
                .unwrap_or("不切换配置")
                .to_owned();
            div()
                .id("profiles-rule-form")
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
                            Field::text(&self.rule_name)
                                .id("profiles-rule-name")
                                .accessibility_id("profiles-rule-name")
                                .aria_label("规则名称")
                                .min_w(px(160.)),
                        )
                        .child(
                            Field::text(&self.rule_procs)
                                .id("profiles-rule-procs")
                                .accessibility_id("profiles-rule-procs")
                                .aria_label("进程名列表")
                                .min_w(px(200.)),
                        )
                        .child(
                            Field::number(&self.rule_priority)
                                .id("profiles-rule-priority")
                                .accessibility_id("profiles-rule-priority")
                                .aria_label("优先级数值")
                                .w(px(110.))
                                .flex_none(),
                        ),
                )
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
                                    Button::new("profiles-rule-cycle-target")
                                        .small()
                                        .outline()
                                        .label(format!("目标配置：{target_label}"))
                                        .on_click(cx.listener(|page, _, _, cx| {
                                            let ids: Vec<Option<String>> = std::iter::once(None)
                                                .chain(
                                                    page.state
                                                        .profiles
                                                        .iter()
                                                        .map(|p| Some(p.id.clone())),
                                                )
                                                .collect();
                                            let pos = ids
                                                .iter()
                                                .position(|item| item == &page.rule_target_profile)
                                                .unwrap_or(0);
                                            page.rule_target_profile =
                                                ids[(pos + 1) % ids.len()].clone();
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            Switch::new("profiles-rule-pause-switch")
                                                .accessibility_label("命中使用暂停主机模拟宏")
                                                .checked(self.rule_pause_host)
                                                .on_change(cx.listener(|page, &checked, _, cx| {
                                                    page.rule_pause_host = checked;
                                                    cx.notify();
                                                })),
                                        )
                                        .child(
                                            Label::new("自动暂停主机模拟宏")
                                                .text_size(CAPTION)
                                                .text_color(p.ink),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .gap_2()
                                .child(
                                    Button::new("profiles-rule-cancel")
                                        .small()
                                        .outline()
                                        .label("取消")
                                        .on_click(cx.listener(|page, _, _, cx| {
                                            page.show_rule_form = false;
                                            cx.notify();
                                        })),
                                )
                                .child(
                                    Button::new("profiles-rule-save")
                                        .accessibility_id("profiles-rule-save")
                                        .small()
                                        .primary()
                                        .label("保存规则")
                                        .on_click(cx.listener(|page, _, window, cx| {
                                            let name = page.rule_name.read(cx).value().to_string();
                                            let procs =
                                                page.rule_procs.read(cx).value().to_string();
                                            let priority = page
                                                .rule_priority
                                                .read(cx)
                                                .value()
                                                .trim()
                                                .parse::<i32>()
                                                .unwrap_or(0);
                                            match page.state.add_rule(
                                                &name,
                                                &procs,
                                                priority,
                                                page.rule_target_profile.clone(),
                                                None,
                                                page.rule_pause_host,
                                            ) {
                                                Ok(_) => {
                                                    page.show_rule_form = false;
                                                    page.rule_name.update(cx, |s, cx| {
                                                        s.set_value("", window, cx)
                                                    });
                                                    page.rule_procs.update(cx, |s, cx| {
                                                        s.set_value("", window, cx)
                                                    });
                                                    page.rule_pause_host = false;
                                                }
                                                Err(err) => {
                                                    page.state.notice = Some(
                                                        ProfileNotice::danger("添加规则失败", err),
                                                    );
                                                }
                                            }
                                            cx.notify();
                                        })),
                                ),
                        ),
                )
        });

        div()
            .id("profiles-rules-card")
            .accessibility_id("profiles-rules-card")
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
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(section_heading(
                                "profiles-rules-heading",
                                "前景应用联动与自动暂停规则",
                                cx,
                            ))
                            .child(
                                Label::new(format!(
                                    "按优先级降序评估；同优先级严格按保存顺序决胜 · Alt-Tab 防抖 {} ms",
                                    ProfilesState::debounce_ms()
                                ))
                                .text_size(CAPTION)
                                .line_height(LH_CAPTION)
                                .text_color(p.secondary)
                                .whitespace_normal(),
                            ),
                    )
                    .child(
                        Button::new("profiles-add-rule-toggle")
                            .accessibility_id("profiles-add-rule-toggle")
                            .small()
                            .outline()
                            .label(if self.show_rule_form {
                                "收起规则表单"
                            } else {
                                "添加规则"
                            })
                            .on_click(cx.listener(|page, _, _, cx| {
                                page.show_rule_form = !page.show_rule_form;
                                cx.notify();
                            })),
                    ),
            )
            .children(rule_form)
            .child(if sorted_indices.is_empty() {
                div()
                    .px_3()
                    .py_3()
                    .rounded(RADIUS_CONTROL)
                    .bg(p.well)
                    .child(
                        Label::new("尚未配置前景应用联动规则。")
                            .text_size(CAPTION)
                            .text_color(p.muted),
                    )
                    .into_any_element()
            } else {
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .children(sorted_indices.into_iter().enumerate().map(|(rank, idx)| {
                        let rule = &self.state.rules[idx];
                        let rule_id = rule.id.clone();
                        let move_up_id = rule_id.clone();
                        let move_down_id = rule_id.clone();
                        let toggle_id = rule_id.clone();
                        let pause_toggle_id = rule_id.clone();
                        let delete_id = rule_id.clone();
                        let profile_text = rule
                            .profile_id
                            .as_deref()
                            .map(|id| self.state.profile_name(id).unwrap_or(id).to_owned());
                        let macro_text = rule.macro_set_id.clone();
                        let pause_host = rule.pause_host_macros;
                        let enabled = rule.enabled;
                        let procs = rule.process_names.join(", ");
                        let can_up = idx > 0;
                        let can_down = idx + 1 < total;
                        div()
                            .id(format!("profiles-rule-row:{rule_id}"))
                            .px_3()
                            .py_3()
                            .rounded(RADIUS_SHARP)
                            .border_1()
                            .border_color(if enabled { p.border } else { p.control_border })
                            .when(!enabled, |d| d.border_dashed().bg(p.canvas))
                            .when(enabled, |d| d.bg(p.well))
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
                                            .child(status_pill(
                                                format!("profiles-rule-rank:{rule_id}"),
                                                format!("#{}", rank + 1),
                                                if enabled { p.accent_ink } else { p.muted },
                                                p,
                                            ))
                                            .child(
                                                Label::new(rule.name.clone())
                                                    .text_size(BODY)
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(if enabled { p.ink } else { p.muted }),
                                            )
                                            .child(status_pill(
                                                format!("profiles-rule-prio:{rule_id}"),
                                                format!("优先级 {}", rule.priority),
                                                p.secondary,
                                                p,
                                            ))
                                            .when(!enabled, |row| {
                                                row.child(status_pill(
                                                    format!("profiles-rule-disabled:{rule_id}"),
                                                    "已停用",
                                                    p.muted,
                                                    p,
                                                ))
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .flex_wrap()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                Button::new(format!("profiles-rule-up:{move_up_id}"))
                                                    .xsmall()
                                                    .outline()
                                                    .label("上移")
                                                    .disabled(!can_up)
                                                    .on_click(cx.listener(move |page, _, _, cx| {
                                                        page.state.move_rule_up(&move_up_id);
                                                        cx.notify();
                                                    })),
                                            )
                                            .child(
                                                Button::new(format!("profiles-rule-down:{move_down_id}"))
                                                    .xsmall()
                                                    .outline()
                                                    .label("下移")
                                                    .disabled(!can_down)
                                                    .on_click(cx.listener(move |page, _, _, cx| {
                                                        page.state.move_rule_down(&move_down_id);
                                                        cx.notify();
                                                    })),
                                            )
                                            .child(
                                                Button::new(format!(
                                                    "profiles-rule-pause-btn:{pause_toggle_id}"
                                                ))
                                                .xsmall()
                                                .selected(pause_host)
                                                .label("暂停主机宏")
                                                .on_click(cx.listener(move |page, _, _, cx| {
                                                    page.state.toggle_rule_pause_host_macros(
                                                        &pause_toggle_id,
                                                    );
                                                    cx.notify();
                                                })),
                                            )
                                            .child(
                                                Switch::new(format!("profiles-rule-enable:{toggle_id}"))
                                                    .accessibility_label(format!("启用规则 {}", rule.name))
                                                    .checked(enabled)
                                                    .on_change(cx.listener(move |page, _, _, cx| {
                                                        page.state.toggle_rule_enabled(&toggle_id);
                                                        cx.notify();
                                                    })),
                                            )
                                            .child(
                                                Button::new(format!("profiles-rule-del:{delete_id}"))
                                                    .xsmall()
                                                    .danger_outline()
                                                    .label("删除")
                                                    .on_click(cx.listener(move |page, _, _, cx| {
                                                        page.state.delete_rule(&delete_id);
                                                        cx.notify();
                                                    })),
                                            ),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        Label::new(format!("进程：{procs}"))
                                            .font(mono_font(cx))
                                            .text_size(CAPTION)
                                            .text_color(p.secondary),
                                    )
                                    .when_some(profile_text, |row, text| {
                                        row.child(status_pill(
                                            format!("profiles-rule-target:{rule_id}"),
                                            format!("配置 {text}"),
                                            p.accent_ink,
                                            p,
                                        ))
                                    })
                                    .when_some(macro_text, |row, set_id| {
                                        row.child(status_pill(
                                            format!("profiles-rule-macro:{rule_id}"),
                                            format!("宏集 {set_id}"),
                                            p.secondary,
                                            p,
                                        ))
                                    })
                                    .when(pause_host, |row| {
                                        row.child(status_pill(
                                            format!("profiles-rule-pause:{rule_id}"),
                                            "自动暂停主机模拟",
                                            p.warning_ink,
                                            p,
                                        ))
                                    }),
                            )
                    }))
                    .into_any_element()
            })
            .into_any_element()
    }

    fn render_io_card(&self, p: Palette, cx: &mut Context<Self>) -> AnyElement {
        let has_selected = self.state.selected_id.is_some();
        div()
            .id("profiles-io-card")
            .accessibility_id("profiles-io-card")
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
                        "profiles-io-heading",
                        "JSON 导入与导出",
                        cx,
                    ))
                    .child(
                        Label::new("严格 schema_version = 1 · 拒绝帧/授权/会话字段")
                            .font(mono_font(cx))
                            .text_size(CAPTION)
                            .text_color(p.muted),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .h(px(110.))
                    .p_2()
                    .rounded(RADIUS_CONTROL)
                    .bg(p.well)
                    .border_1()
                    .border_color(p.control_border)
                    .child(
                        Textarea::new(&self.import_json)
                            .appearance(false)
                            .bordered(false)
                            .accessibility_id("profiles-import-input")
                            .aria_label("配置导入 JSON")
                            .font(mono_font(cx))
                            .text_size(CAPTION)
                            .text_color(p.ink)
                            .h_full()
                            .w_full(),
                    ),
            )
            .when_some(self.state.import_error.as_ref(), |col, err| {
                col.child(
                    NoticeBar::new(
                        "profiles-import-error",
                        NoticeTone::Danger,
                        "导入校验未通过",
                    )
                    .detail(err.clone()),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(
                        Button::new("profiles-import-btn")
                            .accessibility_id("profiles-import-btn")
                            .small()
                            .primary()
                            .label("校验并导入")
                            .on_click(cx.listener(|page, _, _, cx| {
                                let raw = page.import_json.read(cx).value().to_string();
                                if let Ok(id) = page.state.import_profile_json(raw.as_bytes()) {
                                    page.persist_profile_async(&id, cx);
                                }
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("profiles-export-btn")
                            .accessibility_id("profiles-export-btn")
                            .small()
                            .outline()
                            .label("导出当前配置")
                            .disabled(!has_selected)
                            .on_click(cx.listener(|page, _, _, cx| {
                                if let Some(id) = page.state.selected_id.clone() {
                                    let _ = page.state.export_profile_json(&id);
                                    cx.notify();
                                }
                            })),
                    )
                    .when_some(self.state.export_preview.clone(), |row, json| {
                        row.child(
                            Button::new("profiles-copy-export")
                                .accessibility_id("profiles-copy-export")
                                .small()
                                .outline()
                                .label("复制导出 JSON")
                                .on_click(cx.listener(move |page, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(json.clone()));
                                    page.state.notice = Some(ProfileNotice::online(
                                        "已复制到剪贴板",
                                        "导出 JSON 已复制（不含敏感会话与硬件路径）。",
                                    ));
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .when_some(self.state.export_preview.as_ref(), |col, preview| {
                col.child(
                    div()
                        .id("profiles-export-preview")
                        .accessibility_id("profiles-export-preview")
                        .role(Role::Label)
                        .aria_value(preview.clone())
                        .w_full()
                        .p_3()
                        .rounded(RADIUS_SHARP)
                        .bg(p.well)
                        .border_1()
                        .border_color(p.border)
                        .child(
                            Label::new(preview.clone())
                                .font(mono_font(cx))
                                .text_size(CAPTION)
                                .line_height(LH_CAPTION)
                                .text_color(p.secondary)
                                .whitespace_normal(),
                        ),
                )
            })
            .into_any_element()
    }
}

impl Render for ProfilesPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = Palette::new(cx);
        let width = window.viewport_size().width;
        let shell = PageShell::for_viewport(width, rail::rail_width(width));
        let two_col = width >= px(1040.);
        let is_pinned = self.state.pinned_profile_id().is_some();

        let banner = self.state.diagnostic_banner();
        let diag_tone = match banner.mode {
            DiagnosticBannerMode::ManualPin => NoticeTone::Info,
            DiagnosticBannerMode::ForegroundLinkage => NoticeTone::Online,
            DiagnosticBannerMode::Idle => NoticeTone::Info,
        };

        let body = div()
            .w_full()
            .pt_3()
            .pb_6()
            .flex()
            .flex_col()
            .gap_4()
            .child(
                div()
                    .id("profiles-status-strip")
                    .accessibility_id("profiles-status-strip")
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .child(
                        div().flex_1().min_w(px(260.)).child(
                            NoticeBar::new("profiles-diag-strip", diag_tone, banner.title)
                                .detail(banner.detail)
                                .alert(false),
                        ),
                    )
                    .when(is_pinned, |row| {
                        row.child(
                            Button::new("profiles-unpin-banner")
                                .accessibility_id("profiles-unpin-banner")
                                .outline()
                                .label("解除固定")
                                .on_click(cx.listener(|page, _, _, cx| {
                                    page.state.unpin_profile();
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .when_some(self.render_notice(p, cx), |col, notice| col.child(notice))
            .child(if two_col {
                div()
                    .w_full()
                    .grid()
                    .grid_cols(2)
                    .gap_4()
                    .items_start()
                    .child(self.render_profiles_card(p, cx))
                    .child(self.render_diagnostics_card(p, cx))
                    .into_any_element()
            } else {
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(self.render_profiles_card(p, cx))
                    .child(self.render_diagnostics_card(p, cx))
                    .into_any_element()
            })
            .child(self.render_rules_card(p, cx))
            .child(self.render_io_card(p, cx));

        div()
            .id("profiles-page")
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
                            .child(page_heading("profiles-title", "配置与前景联动", cx))
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_3()
                                    .child(status_pill(
                                        "profiles-debounce-pill",
                                        format!("防抖 {} ms", ProfilesState::debounce_ms()),
                                        p.secondary,
                                        p,
                                    ))
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .child(
                                                Switch::new("profiles-linkage-switch")
                                                    .accessibility_label("启用前景联动")
                                                    .checked(self.state.engine.is_enabled())
                                                    .on_change(cx.listener(
                                                        |page, &enabled, _, cx| {
                                                            page.state.set_linkage_enabled(enabled);
                                                            cx.notify();
                                                        },
                                                    )),
                                            )
                                            .child(
                                                Label::new("前景联动")
                                                    .text_size(CAPTION)
                                                    .text_color(p.ink),
                                            ),
                                    )
                                    .child(
                                        Button::new("profiles-new-btn")
                                            .accessibility_id("profiles-new-btn")
                                            .small()
                                            .primary()
                                            .label("新建配置")
                                            .on_click(cx.listener(|page, _, _, cx| {
                                                page.show_create_form = !page.show_create_form;
                                                page.show_rename_form = false;
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    ),
            )
            .child(shell.scroll("profiles-scroll", body))
    }
}
