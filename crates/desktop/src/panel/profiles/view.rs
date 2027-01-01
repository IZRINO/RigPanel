//! GPUI view for Global Profiles CRUD, manual pin precedence, non-atomic
//! 3-state multi-device apply diagnostics, foreground linkage / auto-pause
//! rules, and strict JSON import/export.

use std::collections::BTreeSet;
use std::sync::Arc;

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
    ApplyState, AutomationHost, AutomationSnapshot, Dashboard, LinkageRuleStore, LogicalDeviceId,
    PlatformContext, PlatformControlExecutor, ProfileStore, SettingKey,
};

use super::state::{
    DiagnosticBannerMode, ProfileNotice, ProfileNoticeKind, ProfilesState, apply_state_label,
    format_profile_error, parse_rule_priority, sanitize_apply_detail,
};

pub(in crate::panel) struct MacroSetsAssignedChanged(pub(in crate::panel) BTreeSet<String>);

impl EventEmitter<MacroSetsAssignedChanged> for ProfilesPage {}

fn clear_target_if_deleted(target: &mut Option<String>, deleted_id: &str) -> bool {
    if target.as_deref() == Some(deleted_id) {
        *target = None;
        true
    } else {
        false
    }
}
use crate::panel::{rail, shell::PageShell};
use crate::theme::controls::{
    Button, Field, NoticeBar, NoticeTone, Switch, chamfer_backdrop, mixed_telemetry_text,
    page_heading, section_heading, status_pill,
};
use crate::theme::{
    BODY, CAPTION, LH_BODY, LH_CAPTION, Palette, RADIUS_CHAMFER, RADIUS_CONTROL, RADIUS_SHARP,
    focus_outline, mono_font, ui_font,
};

fn setting_key_display(key: &SettingKey) -> String {
    match key {
        SettingKey::Standard(cap) => rigpanel_presentation::capability(*cap).to_owned(),
        SettingKey::Indexed {
            capability,
            selector,
        } => format!(
            "{} · {}",
            rigpanel_presentation::capability(*capability),
            rigpanel_presentation::selector_label(selector)
        ),
        SettingKey::Custom(custom) => custom.id.clone(),
    }
}

pub(in crate::panel) struct ProfilesPage {
    state: ProfilesState,
    platform_ctx: Option<PlatformContext>,
    automation_host: Option<Arc<AutomationHost>>,
    latest_dashboard: Option<Dashboard>,
    applying: bool,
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
        automation_host: Option<Arc<AutomationHost>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            state: ProfilesState::new(),
            platform_ctx,
            automation_host,
            latest_dashboard: None,
            applying: false,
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
                TextareaState::new(window, cx)
                    .placeholder("粘贴全局配置 JSON（不支持携带设备通信数据、授权凭据或连接标识）")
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
        let devices = dashboard
            .devices
            .iter()
            .map(|row| {
                (
                    row.telemetry
                        .logical_device
                        .clone()
                        .unwrap_or_else(|| LogicalDeviceId::new(row.plugin_id.clone())),
                    row.name.clone(),
                )
            })
            .collect::<Vec<_>>();
        self.state.set_known_devices(devices);
        self.latest_dashboard = Some(dashboard);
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

    pub(in crate::panel) fn apply_loaded_data(
        &mut self,
        profiles: Vec<rigpanel_platform::GlobalProfile>,
        rules: Vec<rigpanel_platform::LinkageRule>,
        cx: &mut Context<Self>,
    ) {
        self.state.replace_loaded(profiles, rules);
        self.sync_profiles_to_host(cx);
        self.sync_rules_to_host(cx);
        cx.notify();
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
        let work = cx.background_executor().spawn(async move {
            let profiles = ProfileStore::from_data_dir(ctx.data_dir()).list();
            let rules = LinkageRuleStore::from_data_dir(ctx.data_dir()).load();
            (profiles, rules)
        });
        cx.spawn(async move |view, cx| {
            let (profiles_res, rules_res) = work.await;
            let _ = view.update(cx, |page, cx| {
                page.state.loaded_from_disk = true;
                match (profiles_res, rules_res) {
                    (Ok(profiles), Ok(rules)) => {
                        page.state.replace_loaded(profiles, rules);
                        page.sync_profiles_to_host(cx);
                        page.sync_rules_to_host(cx);
                    }
                    (Err(err), _) | (_, Err(err)) => {
                        page.state.notice = Some(ProfileNotice::danger(
                            "未能读取本地配置或规则",
                            format_profile_error(&err),
                        ));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn sync_rules_to_host(&self, cx: &mut Context<Self>) {
        if let Some(host) = &self.automation_host {
            host.update_linkage_rules(self.state.rules.clone());
        }
        let assigned =
            crate::panel::macros::assigned_macro_set_ids(&self.state.rules, &self.state.profiles);
        cx.emit(MacroSetsAssignedChanged(assigned));
    }

    fn sync_profiles_to_host(&self, cx: &mut Context<Self>) {
        if let Some(host) = &self.automation_host {
            host.update_profiles(self.state.profiles.clone());
        }
        let assigned =
            crate::panel::macros::assigned_macro_set_ids(&self.state.rules, &self.state.profiles);
        cx.emit(MacroSetsAssignedChanged(assigned));
    }

    fn persist_profile_async(&self, profile_id: &str, cx: &mut Context<Self>) {
        #[cfg(test)]
        if self.synthetic {
            return;
        }
        self.sync_profiles_to_host(cx);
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
                        format_profile_error(&err),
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
        self.sync_profiles_to_host(cx);
        self.persist_rules_async(cx);
        let Some(ctx) = self.platform_ctx.clone() else {
            return;
        };
        let work = cx.background_executor().spawn(async move {
            let store = ProfileStore::from_data_dir(ctx.data_dir());
            store.delete(&profile_id)
        });
        cx.spawn(async move |view, cx| {
            if let Err(err) = work.await {
                let _ = view.update(cx, |page, cx| {
                    page.state.notice = Some(ProfileNotice::danger(
                        "未能删除本地配置文件",
                        format_profile_error(&err),
                    ));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn persist_rules_async(&self, cx: &mut Context<Self>) {
        #[cfg(test)]
        if self.synthetic {
            return;
        }
        self.sync_rules_to_host(cx);
        let Some(ctx) = self.platform_ctx.clone() else {
            return;
        };
        let rules = self.state.rules.clone();
        let work = cx.background_executor().spawn(async move {
            let store = LinkageRuleStore::from_data_dir(ctx.data_dir());
            store.save(&rules)
        });
        cx.spawn(async move |view, cx| {
            if let Err(err) = work.await {
                let _ = view.update(cx, |page, cx| {
                    page.state.notice = Some(ProfileNotice::danger(
                        "未能保存前景联动规则",
                        format_profile_error(&err),
                    ));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn apply_selected_profile_action(&mut self, cx: &mut Context<Self>) {
        if self.applying {
            return;
        }
        #[cfg(test)]
        if self.synthetic {
            let mut exec = super::state::OfflineFixtureExecutor;
            let _ = self.state.apply_selected_profile(&mut exec);
            cx.notify();
            return;
        }
        let Some(profile) = self.state.selected_profile().cloned() else {
            return;
        };
        let (Some(ctx), Some(dashboard)) =
            (self.platform_ctx.clone(), self.latest_dashboard.clone())
        else {
            self.state.notice = Some(ProfileNotice::warning(
                "尚未就绪",
                "请先返回「我的设备」完成设备扫描后再应用配置。",
            ));
            cx.notify();
            return;
        };
        self.applying = true;
        let work = cx.background_executor().spawn(async move {
            let mut executor = PlatformControlExecutor::new(ctx, dashboard);
            rigpanel_platform::apply_profile(&profile, &mut executor)
        });
        cx.spawn(async move |view, cx| {
            let report = work.await;
            let _ = view.update(cx, |page, cx| {
                page.applying = false;
                page.state.record_apply_report(report);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    #[cfg(test)]
    pub(in crate::panel) fn install_smoke_fixture(&mut self, cx: &mut Context<Self>) {
        use rigpanel_platform::{
            CapabilityId, DigitalFilter, GlobalProfile, PROFILE_SCHEMA_VERSION,
            ProfileApplyItemReport, ProfileApplyReport, ProfileTarget, Setting, SettingValue,
            TargetAvailability,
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
                description: Some("低延时回报率与脚步声均衡器预设".into()),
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
                    key: rigpanel_platform::SettingKey::Standard(CapabilityId::MouseDpiActive),
                    state: ApplyState::Verified,
                    skip_reason: None,
                    verified_value: Some(SettingValue::Standard(Setting::DeviceVolume(65))),
                    detail: Some("写后读回核验一致".into()),
                },
                ProfileApplyItemReport {
                    target: kb_id,
                    key: rigpanel_platform::SettingKey::Standard(CapabilityId::KeyboardActuation),
                    state: ApplyState::NotExecuted,
                    skip_reason: Some(TargetAvailability::Unauthorized),
                    verified_value: None,
                    detail: Some("目标未授予调节权限，已安全跳过".into()),
                },
                ProfileApplyItemReport {
                    target: dac_id,
                    key: rigpanel_platform::SettingKey::Standard(CapabilityId::AudioDeviceVolume),
                    state: ApplyState::UnverifiedNotRestored,
                    skip_reason: None,
                    verified_value: None,
                    detail: Some("写后读回超时，已停止自动恢复与重试".into()),
                },
            ],
        });
        cx.notify();
    }

    fn render_notice(&self, _p: Palette, cx: &mut Context<Self>) -> Option<AnyElement> {
        let notice = self.state.notice.as_ref()?;
        let tone = match notice.kind {
            ProfileNoticeKind::Info => NoticeTone::Info,
            ProfileNoticeKind::Online => NoticeTone::Online,
            ProfileNoticeKind::Warning => NoticeTone::Warning,
            ProfileNoticeKind::Danger => NoticeTone::Danger,
        };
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

    fn render_profiles_card(
        &self,
        any_form_open: bool,
        p: Palette,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected_id = self.state.selected_id.clone();
        let pinned_id = self.state.pinned_profile_id().map(str::to_owned);
        let selected_is_pinned =
            selected_id.is_some() && selected_id.as_deref() == pinned_id.as_deref();
        let has_selected = selected_id.is_some();
        let profile_count = self.state.profiles.len();

        let rows = self
            .state
            .profiles
            .iter()
            .enumerate()
            .map(|(index, profile)| {
                let id = profile.id.clone();
                let is_selected = selected_id.as_deref() == Some(id.as_str());
                let is_pinned = pinned_id.as_deref() == Some(id.as_str());
                let is_last = index + 1 == profile_count;
                let target_count = profile.targets.len();
                let name = profile.name.clone();
                let desc = profile.description.clone();
                let macro_set = profile.macro_set_id.clone();
                // Zero-Gray-On-Tint: selected rows on `p.accent_subtle` use `p.ink` or `p.accent_ink`, never neutral gray.
                let meta_ink = if is_selected { p.accent_ink } else { p.muted };
                let desc_ink = if is_selected { p.ink } else { p.secondary };
                div()
                    .id(format!("profile-row:{id}"))
                    .accessibility_id(format!("profile-row:{id}"))
                    .role(Role::Button)
                    .aria_label(format!(
                        "{name}{}",
                        if is_pinned {
                            "（已手动固定）"
                        } else if is_selected {
                            "（当前选中）"
                        } else {
                            ""
                        }
                    ))
                    .cursor_pointer()
                    .px_3()
                    .py_3()
                    .rounded(RADIUS_SHARP)
                    .bg(if is_selected { p.accent_subtle } else { p.well })
                    .when(!is_last, |d| d.border_b_1().border_color(p.border))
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
                                    .when(is_selected, |row| {
                                        row.child(status_pill(
                                            format!("profile-selected-pill:{}", profile.id),
                                            "当前选中",
                                            p.accent_ink,
                                            p,
                                        ))
                                    })
                                    .when(is_pinned, |row| {
                                        row.child(status_pill(
                                            format!("profile-pinned-pill:{}", profile.id),
                                            "已固定",
                                            p.accent_ink,
                                            p,
                                        ))
                                    }),
                            )
                            .child(div().text_size(CAPTION).line_height(LH_CAPTION).child(
                                mixed_telemetry_text(
                                    format!("{target_count} 台设备"),
                                    meta_ink,
                                    cx,
                                ),
                            )),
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
                                    .text_color(meta_ink),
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
                                .text_color(desc_ink)
                                .whitespace_normal(),
                        )
                    })
            });

        let create_form = self.show_create_form.then(|| {
            div()
                .id("profiles-create-form")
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

        let apply_btn = {
            let btn = Button::new("profiles-apply")
                .accessibility_id("profiles-apply")
                .small()
                .label(if self.applying {
                    "正在应用…"
                } else {
                    "应用到已连接设备"
                })
                .disabled(!has_selected || self.applying)
                .on_click(cx.listener(|page, _, _, cx| {
                    page.apply_selected_profile_action(cx);
                }));
            if any_form_open {
                btn.outline()
            } else {
                btn.primary()
            }
        };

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
                        div().text_size(CAPTION).child(mixed_telemetry_text(
                            format!("共 {profile_count} 份"),
                            p.muted,
                            cx,
                        )),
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
                                    let unpin =
                                        page.state.pinned_profile_id() == Some(id.as_str());
                                    let target = (!unpin).then_some(id.as_str());
                                    match page.state.set_pinned_local(target) {
                                        Ok(()) => {
                                            if let Some(host) = &page.automation_host {
                                                host.set_pinned_profile(
                                                    (!unpin).then_some(id),
                                                );
                                            }
                                        }
                                        Err(err) => {
                                            page.state.notice =
                                                Some(ProfileNotice::danger("固定失败", err));
                                        }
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
                                    page.show_rule_form = false;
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
                                        Ok(()) => {
                                            clear_target_if_deleted(
                                                &mut page.rule_target_profile,
                                                &id,
                                            );
                                            page.delete_profile_async(id, cx);
                                        }
                                        Err(err) => {
                                            page.state.notice =
                                                Some(ProfileNotice::danger("删除失败", err));
                                        }
                                    }
                                    cx.notify();
                                }
                            })),
                    )
                    .child(apply_btn),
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
                Some(report) => {
                    let total_items = report.items.len();
                    div()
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
                                    format!(
                                        "待核实未恢复 {}",
                                        report.unverified_not_restored_count()
                                    ),
                                    p.danger_ink,
                                    p,
                                )),
                        )
                        .children(report.items.iter().enumerate().map(|(idx, item)| {
                            let is_last = idx + 1 == total_items;
                            let is_unverified = item.state == ApplyState::UnverifiedNotRestored;
                            let state_text = apply_state_label(item.state);
                            let state_ink = match item.state {
                                ApplyState::Verified => p.online_ink,
                                ApplyState::NotExecuted => p.muted,
                                ApplyState::UnverifiedNotRestored => p.danger_ink,
                            };
                            let dev_name = self.state.device_display_name(&item.target);
                            let detail_line = sanitize_apply_detail(
                                item.state,
                                item.skip_reason,
                                item.detail.as_deref(),
                            );
                            // Zero-Gray-On-Tint: use `p.ink` on `p.danger_bg`.
                            let sub_ink = if is_unverified { p.ink } else { p.muted };
                            let detail_ink = if is_unverified { p.ink } else { p.secondary };
                            div()
                                .id(format!("profiles-diag-item:{idx}"))
                                .px_3()
                                .py_2()
                                .rounded(RADIUS_SHARP)
                                .bg(if is_unverified { p.danger_bg } else { p.well })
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
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .items_center()
                                        .gap_1()
                                        .child(
                                            Label::new(item.target.plugin_id.clone())
                                                .font(mono_font(cx))
                                                .text_size(CAPTION)
                                                .text_color(sub_ink),
                                        )
                                        .child(
                                            Label::new("·")
                                                .text_size(CAPTION)
                                                .text_color(sub_ink),
                                        )
                                        .child(
                                            Label::new(setting_key_display(&item.key))
                                                .text_size(CAPTION)
                                                .text_color(sub_ink),
                                        ),
                                )
                                .when(!detail_line.is_empty(), |col| {
                                    col.child(
                                        div()
                                            .text_size(CAPTION)
                                            .line_height(LH_CAPTION)
                                            .whitespace_normal()
                                            .child(mixed_telemetry_text(
                                                detail_line,
                                                detail_ink,
                                                cx,
                                            )),
                                    )
                                })
                        }))
                        .into_any_element()
                }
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
                                            let raw_priority =
                                                page.rule_priority.read(cx).value().to_string();
                                            let priority = match parse_rule_priority(&raw_priority)
                                            {
                                                Ok(value) => value,
                                                Err(err) => {
                                                    page.state.notice = Some(
                                                        ProfileNotice::danger("添加规则失败", err),
                                                    );
                                                    cx.notify();
                                                    return;
                                                }
                                            };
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
                                                    page.persist_rules_async(cx);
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
                                    "按优先级降序评估；同优先级严格按保存顺序决胜 · 窗口切换防抖 {} ms",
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
                                if page.show_rule_form {
                                    page.show_create_form = false;
                                    page.show_rename_form = false;
                                }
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
                    .children(sorted_indices.into_iter().enumerate().map(|(rank, idx)| {
                        let is_last = rank + 1 == total;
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
                        let can_up = rank > 0;
                        let can_down = rank + 1 < total;
                        div()
                            .id(format!("profiles-rule-row:{rule_id}"))
                            .px_3()
                            .py_3()
                            .rounded(RADIUS_SHARP)
                            .bg(if enabled { p.well } else { p.canvas })
                            .when(!is_last, |d| d.border_b_1().border_color(p.border))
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
                                                        if page.state.move_rule_up(&move_up_id) {
                                                            page.persist_rules_async(cx);
                                                        }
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
                                                        if page.state.move_rule_down(&move_down_id) {
                                                            page.persist_rules_async(cx);
                                                        }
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
                                                    if page
                                                        .state
                                                        .toggle_rule_pause_host_macros(
                                                            &pause_toggle_id,
                                                        )
                                                        .is_ok()
                                                    {
                                                        page.persist_rules_async(cx);
                                                    }
                                                    cx.notify();
                                                })),
                                            )
                                            .child(
                                                Switch::new(format!("profiles-rule-enable:{toggle_id}"))
                                                    .accessibility_label(format!("启用规则 {}", rule.name))
                                                    .checked(enabled)
                                                    .on_change(cx.listener(move |page, _, _, cx| {
                                                        page.state.toggle_rule_enabled(&toggle_id);
                                                        page.persist_rules_async(cx);
                                                        cx.notify();
                                                    })),
                                            )
                                            .child(
                                                Button::new(format!("profiles-rule-del:{delete_id}"))
                                                    .xsmall()
                                                    .danger_outline()
                                                    .label("删除")
                                                    .on_click(cx.listener(move |page, _, _, cx| {
                                                        if page.state.delete_rule(&delete_id) {
                                                            page.persist_rules_async(cx);
                                                        }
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
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_1()
                                            .child(
                                                Label::new("进程：")
                                                    .text_size(CAPTION)
                                                    .text_color(p.secondary),
                                            )
                                            .child(
                                                Label::new(procs)
                                                    .font(mono_font(cx))
                                                    .text_size(CAPTION)
                                                    .text_color(p.secondary),
                                            ),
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
                        Label::new("仅接受纯净配置 JSON · 自动拒绝设备通信与授权字段")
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
                            .outline()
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
                                        "导出 JSON 已复制，不包含敏感连接信息或设备路径。",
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
        let any_form_open = self.show_create_form || self.show_rename_form || self.show_rule_form;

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
                                    let _ = page.state.set_pinned_local(None);
                                    if let Some(host) = &page.automation_host {
                                        host.set_pinned_profile(None);
                                    }
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .when_some(self.state.source_warnings.first(), |col, warning| {
                col.child(
                    NoticeBar::new(
                        "profiles-source-warning",
                        NoticeTone::Warning,
                        "监听未完全启用",
                    )
                    .detail(warning.clone())
                    .alert(false),
                )
            })
            .when_some(self.render_notice(p, cx), |col, notice| col.child(notice))
            .child(if two_col {
                div()
                    .w_full()
                    .grid()
                    .grid_cols(2)
                    .gap_4()
                    .items_start()
                    .child(self.render_profiles_card(any_form_open, p, cx))
                    .child(self.render_diagnostics_card(p, cx))
                    .into_any_element()
            } else {
                div()
                    .w_full()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .child(self.render_profiles_card(any_form_open, p, cx))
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
                                                    .checked(self.state.linkage_enabled)
                                                    .on_change(cx.listener(
                                                        |page, &enabled, _, cx| {
                                                            page.state.set_linkage_enabled(enabled);
                                                            if let Some(host) =
                                                                &page.automation_host
                                                            {
                                                                host.set_linkage_enabled(enabled);
                                                            }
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
                                            .outline()
                                            .label("新建配置")
                                            .on_click(cx.listener(|page, _, _, cx| {
                                                page.show_create_form = !page.show_create_form;
                                                if page.show_create_form {
                                                    page.show_rename_form = false;
                                                    page.show_rule_form = false;
                                                }
                                                cx.notify();
                                            })),
                                    ),
                            ),
                    ),
            )
            .child(shell.scroll("profiles-scroll", body))
    }
}

#[cfg(test)]
mod tests {
    use super::clear_target_if_deleted;

    #[test]
    fn deleting_selected_rule_target_profile_clears_dangling_id() {
        let mut target = Some("fps-arena".to_owned());
        assert!(!clear_target_if_deleted(&mut target, "office"));
        assert_eq!(target.as_deref(), Some("fps-arena"));
        assert!(clear_target_if_deleted(&mut target, "fps-arena"));
        assert_eq!(target, None);
    }
}
