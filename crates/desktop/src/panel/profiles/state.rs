//! Pure-Rust headless state machine for Global Profiles, non-atomic 3-state
//! apply diagnostics, and foreground application linkage / auto-pause rules.
//!
//! Zero GPUI dependencies so every rule and diagnostic transition is directly
//! unit-testable.

use std::cmp::Reverse;
use std::collections::BTreeMap;

#[cfg(test)]
use rigpanel_platform::{
    ApplyOutcome, CapabilityError, DevicePatchExecutor, ForegroundEvent, ForegroundLinkageEngine,
    SettingKey, SettingValue,
};
use rigpanel_platform::{
    ApplyState, AutomationSnapshot, FOREGROUND_DEBOUNCE, GlobalProfile, LinkageRule,
    LogicalDeviceId, PROFILE_SCHEMA_VERSION, ProfileApplyReport, ProfileError, TargetAvailability,
    normalize_exe_name, validate_profile_json,
};

use crate::panel::id::generate_safe_id;
use crate::panel::sanitize::sanitize_user_detail;

/// Single cohesive offline fixture executor strictly confined to `#[cfg(test)]`
/// (unit tests and synthetic native smoke runs) so zero fake executors ship in
/// production binaries and tests never touch hardware or OS input injection.
#[cfg(test)]
pub(in crate::panel) struct OfflineFixtureExecutor;

#[cfg(test)]
impl DevicePatchExecutor for OfflineFixtureExecutor {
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

    fn apply_setting(&mut self, _: &LogicalDeviceId, _: &SettingValue) -> ApplyOutcome {
        ApplyOutcome::not_executed("离线预览环境未连接实时控制通道，未写入任何设备")
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum ProfileNoticeKind {
    Info,
    Online,
    Warning,
    Danger,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct ProfileNotice {
    pub(super) kind: ProfileNoticeKind,
    pub(super) title: String,
    pub(super) detail: String,
}

impl ProfileNotice {
    pub(super) fn info(title: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            kind: ProfileNoticeKind::Info,
            title: title.into(),
            detail: detail.into(),
        }
    }

    pub(super) fn online(title: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            kind: ProfileNoticeKind::Online,
            title: title.into(),
            detail: detail.into(),
        }
    }

    pub(super) fn warning(title: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            kind: ProfileNoticeKind::Warning,
            title: title.into(),
            detail: detail.into(),
        }
    }

    pub(super) fn danger(title: impl Into<String>, detail: impl Into<String>) -> Self {
        Self {
            kind: ProfileNoticeKind::Danger,
            title: title.into(),
            detail: detail.into(),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum DiagnosticBannerMode {
    ManualPin,
    ForegroundLinkage,
    Idle,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct DiagnosticBanner {
    pub(super) mode: DiagnosticBannerMode,
    pub(super) title: String,
    pub(super) detail: String,
}

pub(super) const fn apply_state_label(state: ApplyState) -> &'static str {
    match state {
        ApplyState::Verified => "已验证",
        ApplyState::NotExecuted => "未执行",
        ApplyState::UnverifiedNotRestored => "待核实未恢复",
    }
}

pub(super) const fn availability_label(avail: TargetAvailability) -> &'static str {
    match avail {
        TargetAvailability::Ready => "已就绪",
        TargetAvailability::Offline => "设备离线",
        TargetAvailability::Unauthorized => "未授权",
        TargetAvailability::Unverified => "连接未核验",
        TargetAvailability::Ambiguous => "多设备冲突",
        TargetAvailability::Unsupported => "能力不支持",
    }
}

/// Convert raw platform apply details into honest plain-Chinese copy so internal
/// Rust/protocol identifiers never leak into player-facing diagnostics.
pub(super) fn sanitize_apply_detail(
    state: ApplyState,
    skip_reason: Option<TargetAvailability>,
    detail: Option<&str>,
) -> String {
    if let Some(raw) = detail
        && let Some(clean) = sanitize_user_detail(raw)
    {
        return match skip_reason {
            Some(avail) => format!("{} · {clean}", availability_label(avail)),
            None => clean.to_owned(),
        };
    }
    match (state, skip_reason) {
        (ApplyState::Verified, _) => "写后读回核验一致".into(),
        (ApplyState::NotExecuted, Some(TargetAvailability::Offline)) => {
            "设备离线 · 已安全跳过，未执行写入".into()
        }
        (ApplyState::NotExecuted, Some(TargetAvailability::Unauthorized)) => {
            "未授权 · 缺少调节权限，已安全跳过".into()
        }
        (ApplyState::NotExecuted, Some(TargetAvailability::Unverified)) => {
            "连接未核验 · 已安全跳过，请刷新设备后重试".into()
        }
        (ApplyState::NotExecuted, Some(TargetAvailability::Ambiguous)) => {
            "多设备冲突 · 请仅保留单台目标设备后重试".into()
        }
        (ApplyState::NotExecuted, Some(TargetAvailability::Unsupported)) => {
            "能力不支持 · 当前设备未提供该项设置".into()
        }
        (ApplyState::NotExecuted, _) => "未满足写入条件，已安全跳过".into(),
        (ApplyState::UnverifiedNotRestored, _) => {
            "未能确认设备写入结果，已停止自动恢复与重试".into()
        }
    }
}

pub(super) fn format_profile_error(err: &ProfileError) -> String {
    match err {
        ProfileError::ForbiddenField(field) => format!(
            "导入已拒绝：包含禁止字段「{field}」。全局配置不能携带设备通信数据、授权凭据或连接标识。"
        ),
        ProfileError::InvalidSchemaVersion(version) => format!(
            "导入已拒绝：不支持的配置版本 v{version}（当前仅支持 v{PROFILE_SCHEMA_VERSION}）。"
        ),
        ProfileError::Oversized { bytes, max } => {
            format!("导入已拒绝：配置体积超出上限（{bytes} B > {max} B）。")
        }
        ProfileError::InvalidId(id) => {
            format!("配置编号无效（「{id}」）：仅允许小写字母、数字、下划线和连字符。")
        }
        ProfileError::InvalidProfile(reason) => {
            let clean = if reason.contains("duplicate") {
                "存在重复的配置或规则编号"
            } else if reason.contains("process_names") {
                "进程文件名数量无效"
            } else if reason.contains("process name") {
                "包含无效的进程文件名"
            } else {
                "内容不符合格式要求"
            };
            format!("配置校验未通过：{clean}。")
        }
        ProfileError::Corrupt(_) => "配置 JSON 格式有误，请检查括号、引号与字段名称后重试。".into(),
        ProfileError::NotFound(id) => format!("未找到配置：{id}"),
        ProfileError::LimitExceeded(max) => format!("配置数量已达上限（最多 {max} 个）。"),
        ProfileError::IdMismatch { expected, actual } => {
            format!("配置编号与文件名不一致（文件「{expected}」，内容「{actual}」）。")
        }
        ProfileError::Storage(_) => "保存或读取配置文件失败，请检查本地数据目录权限后重试。".into(),
    }
}

pub(super) fn parse_process_names_csv(raw: &str) -> Vec<String> {
    let mut names = Vec::new();
    for item in raw.split([',', '，', ';', '；', '\n']) {
        let normalized = normalize_exe_name(item);
        if !normalized.is_empty() && !names.contains(&normalized) {
            names.push(normalized);
        }
    }
    names
}

pub(super) struct ProfilesState {
    pub(super) profiles: Vec<GlobalProfile>,
    pub(super) selected_id: Option<String>,
    pub(super) rules: Vec<LinkageRule>,
    pub(super) pinned_profile_id: Option<String>,
    pub(super) linkage_enabled: bool,
    pub(super) winning_profiles: BTreeMap<LogicalDeviceId, String>,
    pub(super) active_macro_set: Option<String>,
    pub(super) source_warnings: Vec<String>,
    pub(super) last_focused_exe: Option<String>,
    pub(super) last_apply_report: Option<ProfileApplyReport>,
    pub(super) import_error: Option<String>,
    pub(super) export_preview: Option<String>,
    pub(super) notice: Option<ProfileNotice>,
    pub(super) known_devices: Vec<(LogicalDeviceId, String)>,
    pub(super) loaded_from_disk: bool,
    #[cfg(test)]
    pub(super) engine: ForegroundLinkageEngine,
}

impl Default for ProfilesState {
    fn default() -> Self {
        Self::new()
    }
}

pub(super) fn parse_rule_priority(raw: &str) -> Result<i32, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("优先级不能为空，请输入整数（例如 100）。".into());
    }
    trimmed.parse::<i32>().map_err(|_| {
        format!(
            "优先级「{trimmed}」不是有效整数，请输入范围在 {} 至 {} 之间的整数。",
            i32::MIN,
            i32::MAX
        )
    })
}

pub(super) fn toggle_rule_pause_host_macros_error(rule_id: &str) -> String {
    format!("未找到规则：{rule_id}")
}

impl ProfilesState {
    pub(super) fn new() -> Self {
        Self {
            profiles: Vec::new(),
            selected_id: None,
            rules: Vec::new(),
            pinned_profile_id: None,
            linkage_enabled: true,
            winning_profiles: BTreeMap::new(),
            active_macro_set: None,
            source_warnings: Vec::new(),
            last_focused_exe: None,
            last_apply_report: None,
            import_error: None,
            export_preview: None,
            notice: None,
            known_devices: Vec::new(),
            loaded_from_disk: false,
            #[cfg(test)]
            engine: ForegroundLinkageEngine::new(),
        }
    }

    pub(super) const fn debounce_ms() -> u64 {
        FOREGROUND_DEBOUNCE.as_millis() as u64
    }

    pub(super) fn selected_profile(&self) -> Option<&GlobalProfile> {
        let id = self.selected_id.as_deref()?;
        self.profiles.iter().find(|p| p.id == id)
    }

    pub(super) fn profile_name(&self, id: &str) -> Option<&str> {
        self.profiles
            .iter()
            .find(|p| p.id == id)
            .map(|p| p.name.as_str())
    }

    pub(super) fn device_display_name(&self, target: &LogicalDeviceId) -> String {
        self.known_devices
            .iter()
            .find(|(id, _)| id == target)
            .map(|(_, label)| label.clone())
            .unwrap_or_else(|| target.plugin_id.clone())
    }

    pub(super) fn pinned_profile_id(&self) -> Option<&str> {
        self.pinned_profile_id.as_deref()
    }

    pub(super) fn sync_automation_snapshot(&mut self, snapshot: &AutomationSnapshot) -> bool {
        let warnings: Vec<String> = snapshot
            .source_errors
            .iter()
            .map(|raw| {
                if raw.contains("foreground") {
                    "前台窗口监听未能启用，自动切换暂不可用，仍可手动应用或固定配置。".into()
                } else {
                    "设备按键监听未能启用，后台宏触发暂不可用。".into()
                }
            })
            .collect();
        let changed = self.pinned_profile_id != snapshot.pinned_profile_id
            || self.linkage_enabled != snapshot.linkage_enabled
            || self.winning_profiles != snapshot.winning_profiles
            || self.active_macro_set != snapshot.active_macro_set
            || self.source_warnings != warnings;
        if changed {
            self.pinned_profile_id = snapshot.pinned_profile_id.clone();
            self.linkage_enabled = snapshot.linkage_enabled;
            self.winning_profiles = snapshot.winning_profiles.clone();
            self.active_macro_set = snapshot.active_macro_set.clone();
            self.source_warnings = warnings;
        }
        changed
    }

    pub(super) fn diagnostic_banner(&self) -> DiagnosticBanner {
        if let Some(pinned_id) = self.pinned_profile_id.as_deref() {
            let name = self.profile_name(pinned_id).unwrap_or(pinned_id);
            return DiagnosticBanner {
                mode: DiagnosticBannerMode::ManualPin,
                title: format!("已手动固定：{name}"),
                detail: format!(
                    "手动固定优先级高于所有自动前景规则；解除固定后将按规则优先级恢复自动切换（防抖 {} ms）。",
                    Self::debounce_ms()
                ),
            };
        }
        if !self.linkage_enabled {
            return DiagnosticBanner {
                mode: DiagnosticBannerMode::Idle,
                title: "未接管 / 前景联动已停用".into(),
                detail: format!(
                    "仅按手动操作应用配置；启用前景联动后将在焦点稳定 {} ms 后自动匹配规则。",
                    Self::debounce_ms()
                ),
            };
        }
        if let Some(exe) = &self.last_focused_exe {
            let matched = self
                .sorted_rule_indices()
                .into_iter()
                .map(|idx| &self.rules[idx])
                .find(|rule| {
                    rule.enabled
                        && rule
                            .process_names
                            .iter()
                            .any(|proc_name| normalize_exe_name(proc_name) == *exe)
                });
            if let Some(rule) = matched {
                let mut actions = Vec::new();
                if let Some(pid) = rule.profile_id.as_deref() {
                    actions.push(format!("配置「{}」", self.profile_name(pid).unwrap_or(pid)));
                }
                if rule.pause_host_macros {
                    actions.push("暂停主机模拟宏".into());
                } else if let Some(set_id) = rule.macro_set_id.as_deref() {
                    actions.push(format!("宏集「{set_id}」"));
                }
                let action_text = if actions.is_empty() {
                    "仅匹配无动作".into()
                } else {
                    actions.join(" · ")
                };
                return DiagnosticBanner {
                    mode: DiagnosticBannerMode::ForegroundLinkage,
                    title: format!("前景规则联动中（{exe}）"),
                    detail: format!(
                        "命中规则「{}」（优先级 {}，{}）；防抖 {} ms。",
                        rule.name,
                        rule.priority,
                        action_text,
                        Self::debounce_ms()
                    ),
                };
            }
        }
        if !self.winning_profiles.is_empty() || self.active_macro_set.is_some() {
            let mut parts = Vec::new();
            if let Some((_dev, pid)) = self.winning_profiles.iter().next() {
                parts.push(format!("配置「{}」", self.profile_name(pid).unwrap_or(pid)));
            }
            if let Some(set_id) = self.active_macro_set.as_deref() {
                parts.push(format!("宏集「{set_id}」"));
            }
            return DiagnosticBanner {
                mode: DiagnosticBannerMode::ForegroundLinkage,
                title: "前景规则联动中".into(),
                detail: format!(
                    "当前生效：{}（焦点切换防抖 {} ms）。",
                    parts.join(" · "),
                    Self::debounce_ms()
                ),
            };
        }
        DiagnosticBanner {
            mode: DiagnosticBannerMode::Idle,
            title: "未接管 / 已恢复原值".into(),
            detail: format!(
                "当前无手动固定或命中的前景规则；焦点切换经 {} ms 防抖后按优先级降序与保存顺序评估。",
                Self::debounce_ms()
            ),
        }
    }

    /// Return rule indices sorted by `(priority DESC, saved_order ASC)` — exact
    /// evaluation order of `ForegroundLinkageEngine`.
    pub(super) fn sorted_rule_indices(&self) -> Vec<usize> {
        let mut indices: Vec<usize> = (0..self.rules.len()).collect();
        indices.sort_by_key(|&idx| (Reverse(self.rules[idx].priority), idx));
        indices
    }

    pub(super) fn set_known_devices(&mut self, devices: Vec<(LogicalDeviceId, String)>) {
        self.known_devices = devices;
    }

    pub(super) fn replace_loaded(&mut self, profiles: Vec<GlobalProfile>, rules: Vec<LinkageRule>) {
        self.loaded_from_disk = true;
        #[cfg(test)]
        {
            self.engine = ForegroundLinkageEngine::new();
            for p in &profiles {
                self.engine.register_profile(p.clone());
            }
            let mut exec = OfflineFixtureExecutor;
            self.engine.set_rules(rules.clone(), &mut exec);
            self.engine.set_enabled(self.linkage_enabled, &mut exec);
        }
        self.profiles = profiles;
        self.rules = rules;
        if let Some(pinned) = self.pinned_profile_id.as_deref()
            && !self.profiles.iter().any(|p| p.id == pinned)
        {
            self.pinned_profile_id = None;
        }
        if self
            .selected_id
            .as_deref()
            .is_none_or(|id| !self.profiles.iter().any(|p| p.id == id))
        {
            self.selected_id = self.profiles.first().map(|p| p.id.clone());
        }
    }

    pub(super) fn create_profile(
        &mut self,
        name: &str,
        description: Option<&str>,
        macro_set_id: Option<&str>,
    ) -> Result<String, String> {
        let name = name.trim();
        let existing: Vec<String> = self.profiles.iter().map(|p| p.id.clone()).collect();
        let id = generate_safe_id(name, "profile", &existing);
        let desc = description
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let macro_set = macro_set_id
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let profile = GlobalProfile {
            schema_version: PROFILE_SCHEMA_VERSION,
            id: id.clone(),
            name: name.to_owned(),
            description: desc,
            macro_set_id: macro_set,
            targets: Vec::new(),
        };
        profile
            .validate()
            .map_err(|err| format_profile_error(&err))?;
        #[cfg(test)]
        self.engine.register_profile(profile.clone());
        self.profiles.push(profile);
        self.selected_id = Some(id.clone());
        self.notice = Some(ProfileNotice::online(
            "已创建配置",
            format!("配置「{name}」已就绪"),
        ));
        Ok(id)
    }

    pub(super) fn rename_profile(
        &mut self,
        id: &str,
        new_name: &str,
        new_description: Option<&str>,
    ) -> Result<(), String> {
        let idx = self
            .profiles
            .iter()
            .position(|p| p.id == id)
            .ok_or_else(|| format!("未找到配置：{id}"))?;
        let mut updated = self.profiles[idx].clone();
        updated.name = new_name.trim().to_owned();
        if let Some(desc) = new_description {
            let trimmed = desc.trim();
            updated.description = if trimmed.is_empty() {
                None
            } else {
                Some(trimmed.to_owned())
            };
        }
        updated
            .validate()
            .map_err(|err| format_profile_error(&err))?;
        let display = updated.name.clone();
        #[cfg(test)]
        self.engine.register_profile(updated.clone());
        self.profiles[idx] = updated;
        self.notice = Some(ProfileNotice::online(
            "已重命名配置",
            format!("当前名称：「{display}」"),
        ));
        Ok(())
    }

    pub(super) fn duplicate_profile(&mut self, id: &str) -> Result<String, String> {
        let source = self
            .profiles
            .iter()
            .find(|p| p.id == id)
            .cloned()
            .ok_or_else(|| format!("未找到配置：{id}"))?;
        let existing: Vec<String> = self.profiles.iter().map(|p| p.id.clone()).collect();
        let new_id = generate_safe_id(&format!("{}-copy", source.id), "profile", &existing);
        let mut copy_name = format!("{} 副本", source.name);
        if copy_name.chars().count() > rigpanel_platform::MAX_PROFILE_NAME_CHARS {
            copy_name = copy_name
                .chars()
                .take(rigpanel_platform::MAX_PROFILE_NAME_CHARS)
                .collect();
        }
        let copy = GlobalProfile {
            id: new_id.clone(),
            name: copy_name.clone(),
            ..source
        };
        copy.validate().map_err(|err| format_profile_error(&err))?;
        #[cfg(test)]
        self.engine.register_profile(copy.clone());
        self.profiles.push(copy);
        self.selected_id = Some(new_id.clone());
        self.notice = Some(ProfileNotice::online(
            "已复制配置",
            format!("已创建「{copy_name}」"),
        ));
        Ok(new_id)
    }

    pub(super) fn delete_profile(&mut self, id: &str) -> Result<(), String> {
        let idx = self
            .profiles
            .iter()
            .position(|p| p.id == id)
            .ok_or_else(|| format!("未找到配置：{id}"))?;
        let removed = self.profiles.remove(idx);
        if self.pinned_profile_id.as_deref() == Some(id) {
            self.pinned_profile_id = None;
        }
        for rule in &mut self.rules {
            if rule.profile_id.as_deref() == Some(id) {
                rule.profile_id = None;
            }
        }
        #[cfg(test)]
        {
            let mut exec = OfflineFixtureExecutor;
            self.engine.remove_profile(id, &mut exec);
            self.engine.set_rules(self.rules.clone(), &mut exec);
        }
        if self.selected_id.as_deref() == Some(id) {
            self.selected_id = self.profiles.first().map(|p| p.id.clone());
        }
        if self
            .last_apply_report
            .as_ref()
            .is_some_and(|report| report.profile_id == id)
        {
            self.last_apply_report = None;
        }
        self.notice = Some(ProfileNotice::info(
            "已删除配置",
            format!("已移除「{}」（若曾手动固定，已自动解除固定）", removed.name),
        ));
        Ok(())
    }

    pub(super) fn import_profile_json(&mut self, raw: &[u8]) -> Result<String, String> {
        let parsed = match validate_profile_json(raw) {
            Ok(profile) => profile,
            Err(err) => {
                let message = format_profile_error(&err);
                self.import_error = Some(message.clone());
                self.notice = Some(ProfileNotice::danger("配置导入失败", message.clone()));
                return Err(message);
            }
        };
        let id = parsed.id.clone();
        let name = parsed.name.clone();
        #[cfg(test)]
        self.engine.register_profile(parsed.clone());
        if let Some(existing) = self.profiles.iter_mut().find(|p| p.id == id) {
            *existing = parsed;
        } else {
            self.profiles.push(parsed);
        }
        self.selected_id = Some(id.clone());
        self.import_error = None;
        self.notice = Some(ProfileNotice::online(
            "已导入配置",
            format!("配置「{name}」（{id}）已通过格式校验"),
        ));
        Ok(id)
    }

    pub(super) fn export_profile_json(&mut self, id: &str) -> Result<String, String> {
        let profile = self
            .profiles
            .iter()
            .find(|p| p.id == id)
            .ok_or_else(|| format!("未找到配置：{id}"))?;
        profile
            .validate()
            .map_err(|err| format_profile_error(&err))?;
        let json = serde_json::to_string_pretty(profile)
            .map_err(|_| "配置导出序列化失败，请检查配置内容后重试。".to_owned())?;
        self.export_preview = Some(json.clone());
        self.notice = Some(ProfileNotice::info(
            "已生成导出 JSON",
            format!(
                "配置「{}」不包含任何设备通信帧、授权凭据或连接标识。",
                profile.name
            ),
        ));
        Ok(json)
    }

    pub(super) fn set_pinned_local(&mut self, id: Option<&str>) -> Result<(), String> {
        if let Some(profile_id) = id {
            if self.profile_name(profile_id).is_none() {
                return Err(format!("未找到配置：{profile_id}"));
            }
            self.pinned_profile_id = Some(profile_id.to_owned());
            self.selected_id = Some(profile_id.to_owned());
            #[cfg(test)]
            {
                let mut exec = OfflineFixtureExecutor;
                self.engine.pin_profile(profile_id, &mut exec);
            }
        } else {
            self.pinned_profile_id = None;
            #[cfg(test)]
            {
                let mut exec = OfflineFixtureExecutor;
                self.engine.unpin_profile(&mut exec);
            }
        }
        self.notice = None;
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn pin_profile(&mut self, id: &str) -> Result<(), String> {
        let mut exec = OfflineFixtureExecutor;
        self.pin_profile_with(id, &mut exec)
    }

    #[cfg(test)]
    pub(super) fn pin_profile_with(
        &mut self,
        id: &str,
        executor: &mut dyn DevicePatchExecutor,
    ) -> Result<(), String> {
        if self.profile_name(id).is_none() {
            return Err(format!("未找到配置：{id}"));
        }
        self.engine.pin_profile(id, executor);
        self.pinned_profile_id = Some(id.to_owned());
        self.selected_id = Some(id.to_owned());
        self.notice = None;
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn unpin_profile_with(&mut self, executor: &mut dyn DevicePatchExecutor) {
        self.engine.unpin_profile(executor);
        self.pinned_profile_id = None;
        self.notice = None;
    }

    pub(super) fn record_apply_report(&mut self, report: ProfileApplyReport) {
        let verified = report.verified_count();
        let not_exec = report.not_executed_count();
        let unverified = report.unverified_not_restored_count();
        let detail = format!(
            "跨设备应用并非原子事务：已验证 {verified} 项 · 未执行 {not_exec} 项 · 待核实未恢复 {unverified} 项。"
        );
        self.notice = Some(if unverified > 0 {
            ProfileNotice::danger("配置应用存在待核实项", detail)
        } else if not_exec > 0 {
            ProfileNotice::warning("配置部分项未执行", detail)
        } else {
            ProfileNotice::online("配置已逐项核验", detail)
        });
        self.last_apply_report = Some(report);
    }

    #[cfg(test)]
    pub(super) fn apply_selected_profile(
        &mut self,
        executor: &mut dyn DevicePatchExecutor,
    ) -> Option<ProfileApplyReport> {
        let profile = self.selected_profile()?.clone();
        let report = rigpanel_platform::apply_profile(&profile, executor);
        self.record_apply_report(report.clone());
        Some(report)
    }

    pub(super) fn add_rule(
        &mut self,
        name: &str,
        process_names_csv: &str,
        priority: i32,
        profile_id: Option<String>,
        macro_set_id: Option<String>,
        pause_host_macros: bool,
    ) -> Result<String, String> {
        let name = name.trim();
        if name.is_empty() {
            return Err("规则名称不能为空。".into());
        }
        let process_names = parse_process_names_csv(process_names_csv);
        if process_names.is_empty() {
            return Err("至少需要填写一个进程文件名（例如 game.exe）。".into());
        }
        if profile_id.is_none() && macro_set_id.is_none() && !pause_host_macros {
            return Err("请至少选择目标配置、宏集或勾选「暂停主机模拟宏」。".into());
        }
        let existing: Vec<String> = self.rules.iter().map(|r| r.id.clone()).collect();
        let id = generate_safe_id(&format!("rule-{name}"), "rule", &existing);
        self.rules.push(LinkageRule {
            id: id.clone(),
            name: name.to_owned(),
            process_names,
            priority,
            profile_id,
            macro_set_id,
            pause_host_macros,
            enabled: true,
        });
        #[cfg(test)]
        self.sync_engine_rules();
        self.notice = Some(ProfileNotice::online(
            "已添加前景规则",
            format!("规则「{name}」已保存（优先级 {priority}，同优先级按保存顺序生效）。"),
        ));
        Ok(id)
    }

    pub(super) fn delete_rule(&mut self, rule_id: &str) -> bool {
        let before = self.rules.len();
        self.rules.retain(|r| r.id != rule_id);
        let removed = self.rules.len() != before;
        #[cfg(test)]
        if removed {
            self.sync_engine_rules();
        }
        removed
    }

    pub(super) fn toggle_rule_enabled(&mut self, rule_id: &str) -> bool {
        if let Some(rule) = self.rules.iter_mut().find(|r| r.id == rule_id) {
            rule.enabled = !rule.enabled;
            let state = rule.enabled;
            #[cfg(test)]
            self.sync_engine_rules();
            return state;
        }
        false
    }

    pub(super) fn toggle_rule_pause_host_macros(&mut self, rule_id: &str) -> Result<bool, String> {
        let Some(rule) = self.rules.iter_mut().find(|r| r.id == rule_id) else {
            return Err(toggle_rule_pause_host_macros_error(rule_id));
        };
        let next = !rule.pause_host_macros;
        if !next && rule.profile_id.is_none() && rule.macro_set_id.is_none() {
            let msg =
                "无法关闭「暂停主机模拟宏」：规则至少需要保留目标配置、宏集或暂停主机模拟宏之一。"
                    .to_owned();
            self.notice = Some(ProfileNotice::warning("未能修改规则", msg.clone()));
            return Err(msg);
        }
        rule.pause_host_macros = next;
        #[cfg(test)]
        self.sync_engine_rules();
        Ok(next)
    }

    pub(super) fn move_rule_up(&mut self, rule_id: &str) -> bool {
        let mut order = self.sorted_rule_indices();
        let Some(rank) = order.iter().position(|&idx| self.rules[idx].id == rule_id) else {
            return false;
        };
        if rank == 0 {
            return false;
        }
        let prev_idx = order[rank - 1];
        let curr_idx = order[rank];
        if self.rules[prev_idx].priority > self.rules[curr_idx].priority {
            self.rules[curr_idx].priority = self.rules[prev_idx].priority;
        }
        order.swap(rank - 1, rank);
        self.rebuild_rules_in_order(&order);
        #[cfg(test)]
        self.sync_engine_rules();
        true
    }

    pub(super) fn move_rule_down(&mut self, rule_id: &str) -> bool {
        let mut order = self.sorted_rule_indices();
        let Some(rank) = order.iter().position(|&idx| self.rules[idx].id == rule_id) else {
            return false;
        };
        if rank + 1 >= order.len() {
            return false;
        }
        let curr_idx = order[rank];
        let next_idx = order[rank + 1];
        if self.rules[curr_idx].priority > self.rules[next_idx].priority {
            self.rules[curr_idx].priority = self.rules[next_idx].priority;
        }
        order.swap(rank, rank + 1);
        self.rebuild_rules_in_order(&order);
        #[cfg(test)]
        self.sync_engine_rules();
        true
    }

    fn rebuild_rules_in_order(&mut self, order: &[usize]) {
        let old = std::mem::take(&mut self.rules);
        let mut slots: Vec<Option<LinkageRule>> = old.into_iter().map(Some).collect();
        self.rules = order
            .iter()
            .filter_map(|&idx| slots.get_mut(idx).and_then(Option::take))
            .collect();
    }

    pub(super) fn set_linkage_enabled(&mut self, enabled: bool) {
        self.linkage_enabled = enabled;
        #[cfg(test)]
        {
            let mut exec = OfflineFixtureExecutor;
            self.engine.set_enabled(enabled, &mut exec);
        }
        self.notice = Some(ProfileNotice::info(
            if enabled {
                "已启用前景联动"
            } else {
                "已停用前景联动"
            },
            if enabled {
                format!(
                    "窗口焦点切换经 {} ms 防抖后匹配启用的规则；手动固定仍拥有最高优先级。",
                    Self::debounce_ms()
                )
            } else {
                "已停止自动切换，仅保留手动固定与手动应用。".into()
            },
        ));
    }

    #[cfg(test)]
    pub(super) fn simulate_focus_change(
        &mut self,
        pid: u32,
        executable: &str,
        now: std::time::Instant,
        executor: &mut dyn DevicePatchExecutor,
    ) -> bool {
        let normalized = normalize_exe_name(executable);
        let _ = self.engine.on_event(
            ForegroundEvent::FocusChanged {
                pid,
                executable: normalized.clone(),
            },
            now,
            executor,
        );
        if self.engine.next_deadline().is_some() {
            return false;
        }
        self.last_focused_exe = (!normalized.is_empty()).then_some(normalized);
        true
    }

    #[cfg(test)]
    pub(super) fn advance_focus_to(
        &mut self,
        now: std::time::Instant,
        executor: &mut dyn DevicePatchExecutor,
    ) -> bool {
        let before_deadline = self.engine.next_deadline();
        if before_deadline.is_some_and(|deadline| now >= deadline) {
            let update = self.engine.advance_to(now, executor);
            if update.is_some() {
                return true;
            }
        }
        false
    }

    #[cfg(test)]
    fn sync_engine_rules(&mut self) {
        let mut exec = OfflineFixtureExecutor;
        self.engine.set_rules(self.rules.clone(), &mut exec);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rigpanel_platform::{
        CapabilityId, DigitalFilter, ProfileApplyItemReport, ProfileTarget, Setting,
    };
    use std::collections::BTreeMap;
    use std::time::{Duration, Instant};

    fn dac() -> LogicalDeviceId {
        LogicalDeviceId::new("nicehck.pureaural")
    }

    fn mouse() -> LogicalDeviceId {
        LogicalDeviceId::new("example.atk-f1-extreme-demo")
    }

    fn kb() -> LogicalDeviceId {
        LogicalDeviceId::new("example.asus-tx75-analog-demo")
    }

    struct MockExecutor {
        availability: BTreeMap<LogicalDeviceId, TargetAvailability>,
        values: BTreeMap<(LogicalDeviceId, SettingKey), SettingValue>,
        fail_unverified: BTreeMap<(LogicalDeviceId, SettingKey), String>,
    }

    impl MockExecutor {
        fn new() -> Self {
            Self {
                availability: BTreeMap::new(),
                values: BTreeMap::new(),
                fail_unverified: BTreeMap::new(),
            }
        }
    }

    impl DevicePatchExecutor for MockExecutor {
        fn check_target(&self, target: &LogicalDeviceId, _: &SettingKey) -> TargetAvailability {
            self.availability
                .get(target)
                .copied()
                .unwrap_or(TargetAvailability::Ready)
        }

        fn read_verified(
            &self,
            target: &LogicalDeviceId,
            key: &SettingKey,
        ) -> Result<Option<SettingValue>, CapabilityError> {
            Ok(self.values.get(&(target.clone(), key.clone())).cloned())
        }

        fn apply_setting(
            &mut self,
            target: &LogicalDeviceId,
            value: &SettingValue,
        ) -> ApplyOutcome {
            let key = (target.clone(), value.key());
            if let Some(reason) = self.fail_unverified.get(&key) {
                return ApplyOutcome::unverified_not_restored(reason.clone());
            }
            self.values.insert(key, value.clone());
            ApplyOutcome::verified(value.clone())
        }
    }

    #[test]
    fn profile_crud_and_unpin_on_delete() {
        let mut state = ProfilesState::new();
        let id = state
            .create_profile("日常办公", Some("低噪音设置"), None)
            .unwrap();
        assert_eq!(state.profiles.len(), 1);
        assert_eq!(state.selected_id.as_deref(), Some(id.as_str()));

        state
            .rename_profile(&id, "深夜办公", Some("静谧模式"))
            .unwrap();
        assert_eq!(state.profile_name(&id), Some("深夜办公"));
        assert_eq!(
            state.selected_profile().unwrap().description.as_deref(),
            Some("静谧模式")
        );

        let copy_id = state.duplicate_profile(&id).unwrap();
        assert_ne!(copy_id, id);
        assert_eq!(state.profiles.len(), 2);

        state.pin_profile(&copy_id).unwrap();
        assert_eq!(state.pinned_profile_id(), Some(copy_id.as_str()));
        assert_eq!(
            state.diagnostic_banner().mode,
            DiagnosticBannerMode::ManualPin
        );

        let exported = state.export_profile_json(&copy_id).unwrap();
        assert!(exported.contains("\"schema_version\": 1"));
        assert!(state.export_preview.is_some());

        state.delete_profile(&copy_id).unwrap();
        assert_eq!(state.pinned_profile_id(), None);
        assert_eq!(state.profiles.len(), 1);
    }

    #[test]
    fn import_rejects_forbidden_frame_grant_session_and_bad_version() {
        let mut state = ProfilesState::new();
        let bad_payloads = [
            (
                r#"{"schema_version":1,"id":"bad","name":"x","targets":[],"hid_frame":[1,2]}"#,
                "hid_frame",
            ),
            (
                r#"{"schema_version":1,"id":"bad","name":"x","targets":[],"grant":"abc"}"#,
                "grant",
            ),
            (
                r#"{"schema_version":1,"id":"bad","name":"x","targets":[],"session_id":"s1"}"#,
                "session_id",
            ),
            (
                r#"{"schema_version":1,"id":"bad","name":"x","targets":[],"attachment_proof":"p"}"#,
                "attachment_proof",
            ),
        ];
        for (json, field) in bad_payloads {
            let err = state.import_profile_json(json.as_bytes()).unwrap_err();
            assert!(err.contains(field), "expected field '{field}' in '{err}'");
            assert!(err.contains("禁止字段"));
            assert_eq!(state.import_error.as_deref(), Some(err.as_str()));
            assert!(state.profiles.is_empty());
        }

        let bad_version = r#"{"schema_version":99,"id":"bad","name":"x","targets":[]}"#;
        let err = state
            .import_profile_json(bad_version.as_bytes())
            .unwrap_err();
        assert!(err.contains("v99"));
        assert!(state.profiles.is_empty());
    }

    #[test]
    fn apply_reports_honest_three_state_non_atomic_diagnostics() {
        let mut state = ProfilesState::new();
        let vol = SettingValue::Standard(Setting::DeviceVolume(60));
        let filter = SettingValue::Standard(Setting::DigitalFilter(DigitalFilter::SlowLl));
        let mut exec = MockExecutor::new();
        exec.availability.insert(kb(), TargetAvailability::Offline);
        exec.fail_unverified.insert(
            (dac(), SettingKey::Standard(CapabilityId::AudioDeviceVolume)),
            "写后读回超时".into(),
        );

        let profile = GlobalProfile {
            schema_version: PROFILE_SCHEMA_VERSION,
            id: "mixed".into(),
            name: "混合核验".into(),
            description: None,
            macro_set_id: None,
            targets: vec![
                ProfileTarget {
                    logical_device: mouse(),
                    settings: vec![filter],
                },
                ProfileTarget {
                    logical_device: kb(),
                    settings: vec![SettingValue::Standard(Setting::DeviceVolume(30))],
                },
                ProfileTarget {
                    logical_device: dac(),
                    settings: vec![vol],
                },
            ],
        };
        state.engine.register_profile(profile.clone());
        state.profiles.push(profile);
        state.selected_id = Some("mixed".into());

        let report = state.apply_selected_profile(&mut exec).unwrap();
        assert!(!report.is_atomic_transaction);
        assert_eq!(report.verified_count(), 1);
        assert_eq!(report.not_executed_count(), 1);
        assert_eq!(report.unverified_not_restored_count(), 1);

        let states: Vec<&'static str> = report
            .items
            .iter()
            .map(|item: &ProfileApplyItemReport| apply_state_label(item.state))
            .collect();
        assert_eq!(states, vec!["已验证", "未执行", "待核实未恢复"]);
        assert!(
            state
                .notice
                .as_ref()
                .unwrap()
                .detail
                .contains("并非原子事务")
        );
    }

    #[test]
    fn sanitize_apply_detail_removes_internal_jargon() {
        assert_eq!(
            sanitize_apply_detail(
                ApplyState::NotExecuted,
                Some(TargetAvailability::Unauthorized),
                Some("missing GrantClass::Onboard permission"),
            ),
            "未授权 · 缺少调节权限，已安全跳过"
        );
        assert_eq!(
            sanitize_apply_detail(
                ApplyState::UnverifiedNotRestored,
                None,
                Some("target not ready (Unverified)"),
            ),
            "未能确认设备写入结果，已停止自动恢复与重试"
        );
        assert_eq!(
            sanitize_apply_detail(
                ApplyState::NotExecuted,
                Some(TargetAvailability::Offline),
                Some("连接 rigpanel-worker 失败"),
            ),
            "设备离线 · 已安全跳过，未执行写入"
        );
    }

    #[test]
    fn parse_rule_priority_rejects_invalid_values() {
        assert_eq!(parse_rule_priority(" 100 "), Ok(100));
        assert_eq!(parse_rule_priority("-5"), Ok(-5));
        assert_eq!(parse_rule_priority("0"), Ok(0));
        assert!(parse_rule_priority("").is_err());
        assert!(parse_rule_priority("abc").is_err());
        assert!(parse_rule_priority("12.5").is_err());
        assert!(parse_rule_priority("999999999999").is_err());
    }

    #[test]
    fn toggle_rule_pause_host_macros_prevents_zero_action_rule() {
        let mut state = ProfilesState::new();
        let profile_id = state.create_profile("竞技", None, None).unwrap();
        let pause_only = state
            .add_rule("仅暂停", "anticheat.exe", 200, None, None, true)
            .unwrap();
        let with_profile = state
            .add_rule("切配置+暂停", "game.exe", 100, Some(profile_id), None, true)
            .unwrap();

        let err = state
            .toggle_rule_pause_host_macros(&pause_only)
            .unwrap_err();
        assert!(err.contains("无法关闭"));
        assert!(
            state
                .rules
                .iter()
                .find(|r| r.id == pause_only)
                .unwrap()
                .pause_host_macros
        );

        assert!(!state.toggle_rule_pause_host_macros(&with_profile).unwrap());
        assert!(
            !state
                .rules
                .iter()
                .find(|r| r.id == with_profile)
                .unwrap()
                .pause_host_macros
        );
    }

    #[test]
    fn move_rule_up_and_down_follow_displayed_priority_order() {
        let mut state = ProfilesState::new();
        let r_a = state
            .add_rule("规则A", "a.exe", 100, None, None, true)
            .unwrap();
        let r_b = state
            .add_rule("规则B", "b.exe", 200, None, None, true)
            .unwrap();
        let r_c = state
            .add_rule("规则C", "c.exe", 100, None, None, true)
            .unwrap();

        let order = |s: &ProfilesState| -> Vec<String> {
            s.sorted_rule_indices()
                .into_iter()
                .map(|i| s.rules[i].id.clone())
                .collect()
        };
        assert_eq!(order(&state), vec![r_b.clone(), r_a.clone(), r_c.clone()]);
        assert!(!state.move_rule_up(&r_b));
        assert!(!state.move_rule_down(&r_c));

        assert!(state.move_rule_up(&r_a));
        assert_eq!(order(&state), vec![r_a.clone(), r_b.clone(), r_c.clone()]);

        assert!(state.move_rule_down(&r_a));
        assert_eq!(order(&state), vec![r_b.clone(), r_a.clone(), r_c.clone()]);

        assert!(state.move_rule_up(&r_c));
        assert_eq!(order(&state), vec![r_b.clone(), r_c.clone(), r_a.clone()]);
    }

    #[test]
    fn foreground_rule_ordering_pin_precedence_and_debounce() {
        let mut state = ProfilesState::new();
        let p_game = state.create_profile("竞技", None, None).unwrap();
        let p_work = state.create_profile("办公", None, None).unwrap();
        let p_manual = state.create_profile("手动", None, None).unwrap();

        let r_tie_first = state
            .add_rule(
                "同权先存",
                "game.exe",
                100,
                Some(p_game.clone()),
                None,
                false,
            )
            .unwrap();
        let r_tie_second = state
            .add_rule(
                "同权后存",
                "game.exe",
                100,
                Some(p_work.clone()),
                None,
                false,
            )
            .unwrap();
        let r_top = state
            .add_rule("最高优先", "anticheat.exe", 200, None, None, true)
            .unwrap();
        let r_low = state
            .add_rule(
                "低优先",
                "editor.exe",
                10,
                Some(p_work.clone()),
                None,
                false,
            )
            .unwrap();

        let order: Vec<&str> = state
            .sorted_rule_indices()
            .into_iter()
            .map(|idx| state.rules[idx].id.as_str())
            .collect();
        assert_eq!(
            order,
            vec![r_top, r_tie_first.clone(), r_tie_second.clone(), r_low]
        );

        assert!(state.move_rule_up(&r_tie_second));
        let order_after: Vec<&str> = state
            .sorted_rule_indices()
            .into_iter()
            .map(|idx| state.rules[idx].id.as_str())
            .collect();
        assert_eq!(order_after[1], r_tie_second);
        assert_eq!(order_after[2], r_tie_first);

        assert!(!state.toggle_rule_enabled(&r_tie_second));
        assert!(
            !state
                .rules
                .iter()
                .find(|r| r.id == r_tie_second)
                .unwrap()
                .enabled
        );

        assert_eq!(ProfilesState::debounce_ms(), 300);
        let mut exec = MockExecutor::new();
        let t0 = Instant::now();
        assert!(!state.simulate_focus_change(42, r"C:\Games\game.exe", t0, &mut exec));
        assert!(state.engine.next_deadline().is_some());
        assert!(!state.advance_focus_to(t0 + Duration::from_millis(299), &mut exec));
        assert!(state.advance_focus_to(t0 + Duration::from_millis(300), &mut exec));
        state.last_focused_exe = Some("game.exe".into());
        assert_eq!(
            state.diagnostic_banner().mode,
            DiagnosticBannerMode::ForegroundLinkage
        );

        state.pin_profile_with(&p_manual, &mut exec).unwrap();
        let banner = state.diagnostic_banner();
        assert_eq!(banner.mode, DiagnosticBannerMode::ManualPin);
        assert!(banner.detail.contains("高于所有自动前景规则"));

        state.unpin_profile_with(&mut exec);
        assert_eq!(
            state.diagnostic_banner().mode,
            DiagnosticBannerMode::ForegroundLinkage
        );
    }
}
