//! Pure-Rust headless state machine for the decoupled Macro IR visual editor,
//! `*.macro.luau` Compile-Once manager, honest backend badges, `Dormant`
//! sibling isolation, `Blocked`/`Suspended` hints, non-anti-cheat disclosure,
//! and held-input safety release.
//!
//! Zero GPUI dependencies and zero real OS input injection (`SendInput`).

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use rigpanel_platform::{
    BackendBadge, BlockReason, CanonicalInputId, CapabilityError, CapabilityId, DeviceCategory,
    HostInputError, HostInputEvent, HostInputSink, IrRuntime, LogicalDeviceId, MACRO_IR_VERSION,
    MacroTriggerMode, OnboardIncompatibility, OnlineDeviceSurface, PlannerPolicy, ResolvedRule,
    ResolverContext, RuleBindingState, SuspendReason,
};
#[cfg(test)]
use rigpanel_platform::{
    MACRO_LIBRARY_SCHEMA_VERSION, MacroCompileStatus, MacroEntryKind, MacroLibraryEntry,
};

use super::ir_dto::{
    DeviceTargetMatcherDraft, ExecutionPreferenceDraft, MacroActionDraft, MacroControlValueDraft,
    MacroDeviceControlActionDraft, MacroLayerActionDraft, MacroProgramDraft, MacroRuleDraft,
};

pub(super) const HOST_OS_DISCLOSURE_TITLE: &str = "主机模拟适用边界说明（无反作弊安全承诺）";
pub(super) const HOST_OS_DISCLOSURE_BODY: &str = "「主机模拟」通过标准 Windows SendInput 接口模拟输入，仅适用于日常办公、单机游戏或明确允许软件宏的环境，不提供任何反作弊检测规避或封号安全保证。反作弊竞技游戏请仅使用硬件「板载固件」宏，或在前台联动规则中勾选自动暂停主机模拟。";

pub(super) const TRIGGER_MODES: &[(MacroTriggerMode, &str)] = &[
    (MacroTriggerMode::OnceOnPress, "按下触发一次"),
    (MacroTriggerMode::HoldRepeat, "按住连发"),
    (MacroTriggerMode::ToggleRepeat, "切换连发"),
    (MacroTriggerMode::ToggleAnyKey, "任意键停止连发"),
    (MacroTriggerMode::RepeatCount, "固定次数重复"),
    (MacroTriggerMode::WhileHeld, "按住期间生效"),
    (MacroTriggerMode::OnRelease, "松开触发"),
];

pub(super) const fn trigger_mode_label(mode: MacroTriggerMode) -> &'static str {
    match mode {
        MacroTriggerMode::OnceOnPress => "按下触发一次",
        MacroTriggerMode::HoldRepeat => "按住连发",
        MacroTriggerMode::ToggleRepeat => "切换连发",
        MacroTriggerMode::ToggleAnyKey => "任意键停止连发",
        MacroTriggerMode::RepeatCount => "固定次数重复",
        MacroTriggerMode::WhileHeld => "按住期间生效",
        MacroTriggerMode::OnRelease => "松开触发",
    }
}

/// Curated `CanonicalInputId` choices (strictly USB HID Usage / canonical IDs;
/// Windows `VK_*` is NEVER offered or accepted).
pub(super) const CANONICAL_TRIGGER_CHOICES: &[(&str, &str)] = &[
    ("mouse_back", "鼠标后退"),
    ("mouse_forward", "鼠标前进"),
    ("mouse_middle", "鼠标中键"),
    ("KeyA", "KeyA"),
    ("KeyE", "KeyE"),
    ("KeyQ", "KeyQ"),
    ("KeyR", "KeyR"),
    ("KeyF", "KeyF"),
    ("F8", "F8"),
    ("F9", "F9"),
    ("F10", "F10"),
    ("F12", "F12"),
    ("Space", "Space"),
    ("MediaPlayPause", "播放/暂停"),
    ("VolumeMute", "系统静音"),
    ("encoder_press:0", "编码器按压 0"),
    ("mouse_aux:1", "鼠标扩展键 1"),
];

pub(super) const MODIFIER_CHOICES: &[(&str, &str)] = &[
    ("LeftCtrl", "左 Ctrl"),
    ("LeftShift", "左 Shift"),
    ("LeftAlt", "左 Alt"),
    ("RightCtrl", "右 Ctrl"),
    ("RightShift", "右 Shift"),
    ("RightAlt", "右 Alt"),
];

pub(super) const fn backend_badge_label(badge: BackendBadge) -> &'static str {
    match badge {
        BackendBadge::OnboardFirmware => "板载固件",
        BackendBadge::DeviceControl => "设备控制",
        BackendBadge::HostSimulation => "主机模拟",
        BackendBadge::HostAndDeviceControl => "主机模拟 + 设备控制",
    }
}

pub(super) fn parse_canonical_input_checked(raw: &str) -> Result<CanonicalInputId, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("逻辑输入 ID 不能为空。".into());
    }
    if trimmed.len() >= 3 && trimmed[..3].eq_ignore_ascii_case("vk_") {
        return Err(format!(
            "拒绝 Windows 虚拟键码「{trimmed}」：宏 IR 严禁使用 VK_*，请改用规范逻辑输入 ID（例如 KeyA、F9、mouse_back、encoder_press:0）。"
        ));
    }
    if trimmed.len() >= 2 && trimmed[..2].eq_ignore_ascii_case("0x") {
        return Err(format!(
            "拒绝原始十六进制键码「{trimmed}」：请改用规范逻辑输入 ID（例如 KeyA、mouse_left）。"
        ));
    }
    CanonicalInputId::parse(trimmed).map_err(|_| {
        format!(
            "无效的规范逻辑输入 ID「{trimmed}」：请使用标准 HID 名称（如 KeyA、F10、Space、mouse_back、encoder_press:0）。"
        )
    })
}

pub(super) fn format_block_reason(reason: &BlockReason) -> (String, String) {
    match reason {
        BlockReason::CrossDeviceNotOnboard => (
            "规则包含设备控制动作，但策略限制为「仅板载固件」".into(),
            "恢复建议：将执行偏好切换为「仅设备控制」或「允许主机模拟」。不会静默回退至主机模拟。"
                .into(),
        ),
        BlockReason::HostInjectionDisabled => (
            "纯输入动作无法通过设备控制通道执行".into(),
            "恢复建议：为兼容设备授予板载宏权限并选择「仅板载固件」，或显式切换为「允许主机模拟」。不会静默回退至主机模拟。"
                .into(),
        ),
        BlockReason::MixedRequiresHostFallback => (
            "混合动作（按键/图层 + 设备控制）无法烧录进板载固件".into(),
            "恢复建议：仅在允许软件宏的环境下显式将执行偏好设为「允许主机模拟」。不会静默回退至主机模拟。"
                .into(),
        ),
        BlockReason::OnboardUnavailable(incompat) => format_onboard_incompatibility(incompat),
        BlockReason::HostFallbackNotAllowed(incompat) => {
            let (title, _) = format_onboard_incompatibility(incompat);
            (
                format!("优先板载固件不可用且未允许主机回退：{title}"),
                "恢复建议：补齐设备板载权限/条件，或在偏好中显式允许主机模拟（无反作弊承诺）。不会静默回退至主机模拟。"
                    .into(),
            )
        }
        BlockReason::DeviceTargetUnavailable(dev) => (
            format!("目标设备 {} 当前离线或连接未核验", dev.plugin_id),
            "恢复建议：重新连接并完成设备连接核验后自动恢复。不会静默回退至主机模拟。".into(),
        ),
        BlockReason::DeviceTargetUnauthorized(dev) => (
            format!("目标设备 {} 缺少控制/调节授权", dev.plugin_id),
            "恢复建议：在设备详情页授予「调节」或「板载写入」权限。不会静默回退至主机模拟。"
                .into(),
        ),
        BlockReason::NoMatchingDeviceTarget => (
            "未找到匹配该动作目标的在线设备".into(),
            "恢复建议：检查目标插件 ID 或设备品类，确保对应设备已连接。不会静默回退至主机模拟。"
                .into(),
        ),
    }
}

fn format_onboard_incompatibility(incompat: &OnboardIncompatibility) -> (String, String) {
    match incompat {
        OnboardIncompatibility::ModifiersOrLayerUnsupported => (
            "板载固件不支持组合修饰键或软件图层条件".into(),
            "恢复建议：移除修饰键/图层条件，或显式切换为「允许主机模拟」。不会静默回退至主机模拟。"
                .into(),
        ),
        OnboardIncompatibility::ContainsNonHidActions => (
            "规则包含非纯 HID 动作，无法编译为板载宏".into(),
            "恢复建议：拆分出纯按键步骤写入板载，或改用「设备控制」。不会静默回退至主机模拟。"
                .into(),
        ),
        OnboardIncompatibility::NoOnboardCapability => (
            "当前触发设备未声明板载宏能力（[onboard_macro]）".into(),
            "恢复建议：绑定支持板载宏的设备，或显式选择其他后端。不会静默回退至主机模拟。".into(),
        ),
        OnboardIncompatibility::MissingOnboardGrant => (
            "目标设备缺少「板载宏写入」授权（GrantClass::Onboard）".into(),
            "恢复建议：在设备详情页打开权限管理并勾选「板载写入」。不会静默回退至主机模拟。".into(),
        ),
        OnboardIncompatibility::SpecExceeded(err) => (
            format!("动作超出硬件板载宏上限（{err:?}）"),
            "恢复建议：减少步骤数、调整延时粒度或拆分规则。不会静默回退至主机模拟。".into(),
        ),
        OnboardIncompatibility::TargetOfflineOrUnverified => (
            "目标硬件当前离线或连接未核验".into(),
            "恢复建议：重新连接设备并完成核验。不会静默回退至主机模拟。".into(),
        ),
    }
}

pub(super) const fn suspend_reason_label(reason: SuspendReason) -> &'static str {
    match reason {
        SuspendReason::GlobalPause => "全局暂停",
        SuspendReason::ForegroundPolicy => "前台策略自动暂停",
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum LuauImportState {
    #[cfg(test)]
    Pending,
    Compiling,
    Compiled {
        rule_count: usize,
    },
    Failed {
        error: String,
        preserved_previous_ir: bool,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct LuauScriptItem {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) source_path: Option<PathBuf>,
    pub(super) source: String,
    pub(super) last_valid_program: Option<MacroProgramDraft>,
    pub(super) status: LuauImportState,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct RuleViewMeta {
    pub(super) rule_id: String,
    pub(super) status_pill: &'static str,
    pub(super) backend_badge: Option<&'static str>,
    pub(super) is_dormant: bool,
    pub(super) missing_input: Option<String>,
    pub(super) detail_hint: String,
    pub(super) recovery_hint: Option<String>,
    pub(super) requires_anti_cheat_notice: bool,
}

impl RuleViewMeta {
    pub(super) fn from_resolved(resolved: &ResolvedRule) -> Self {
        let badge = resolved.badge.map(backend_badge_label);
        match &resolved.state {
            RuleBindingState::Active { .. } => Self {
                rule_id: resolved.rule_id.clone(),
                status_pill: "运行中",
                backend_badge: badge,
                is_dormant: false,
                missing_input: None,
                detail_hint: badge
                    .map(|b| format!("已绑定执行后端：{b}"))
                    .unwrap_or_else(|| "已就绪".into()),
                recovery_hint: None,
                requires_anti_cheat_notice: resolved.anti_cheat_disclaimer_required,
            },
            RuleBindingState::Dormant { missing_input } => Self {
                rule_id: resolved.rule_id.clone(),
                status_pill: "缺键降级",
                backend_badge: None,
                is_dormant: true,
                missing_input: Some(missing_input.as_str().to_owned()),
                detail_hint: format!(
                    "缺少物理输入：{}（仅此规则降级休眠，同组其他已就绪规则不受影响，重新接入后自动恢复）。",
                    missing_input.as_str()
                ),
                recovery_hint: Some(
                    "接入声明该输入的设备，或更换为当前设备已有的规范输入 ID。".into(),
                ),
                requires_anti_cheat_notice: false,
            },
            RuleBindingState::Blocked { reason } => {
                let (detail, recovery) = format_block_reason(reason);
                Self {
                    rule_id: resolved.rule_id.clone(),
                    status_pill: "条件受阻",
                    backend_badge: None,
                    is_dormant: false,
                    missing_input: None,
                    detail_hint: detail,
                    recovery_hint: Some(recovery),
                    requires_anti_cheat_notice: false,
                }
            }
            RuleBindingState::Suspended { reason } => Self {
                rule_id: resolved.rule_id.clone(),
                status_pill: "策略暂停",
                backend_badge: badge,
                is_dormant: false,
                missing_input: None,
                detail_hint: format!(
                    "{}（已释放所有按下输入，防卡键）",
                    suspend_reason_label(*reason)
                ),
                recovery_hint: Some(match reason {
                    SuspendReason::GlobalPause => "解除「全局暂停」后自动恢复监听。".into(),
                    SuspendReason::ForegroundPolicy => "切换离开受限前台应用后自动恢复。".into(),
                }),
                requires_anti_cheat_notice: resolved.anti_cheat_disclaimer_required,
            },
        }
    }
}

/// Safe non-injecting `HostInputSink` used inside headless state, unit tests,
/// and smoke runs so zero real OS `SendInput` events are ever emitted.
#[derive(Default)]
pub(super) struct SafeRecordingSink {
    held: BTreeSet<CanonicalInputId>,
    pub(super) released_log: Vec<CanonicalInputId>,
}

impl HostInputSink for SafeRecordingSink {
    fn emit(&mut self, event: HostInputEvent) -> Result<(), HostInputError> {
        match event {
            HostInputEvent::KeyDown(input) | HostInputEvent::MouseDown(input) => {
                self.held.insert(input);
            }
            HostInputEvent::KeyUp(input) | HostInputEvent::MouseUp(input) => {
                self.held.remove(&input);
            }
            HostInputEvent::MouseMoveRel { .. } | HostInputEvent::MouseWheel { .. } => {}
        }
        Ok(())
    }

    fn release_all(&mut self) -> Result<Vec<CanonicalInputId>, HostInputError> {
        let released: Vec<CanonicalInputId> = self.held.iter().cloned().collect();
        self.held.clear();
        self.released_log.extend(released.iter().cloned());
        Ok(released)
    }
}

pub(super) struct MacrosState {
    pub(super) program: MacroProgramDraft,
    pub(super) selected_rule_id: Option<String>,
    pub(super) devices: Vec<OnlineDeviceSurface>,
    pub(super) has_standard_keyboard: bool,
    pub(super) has_standard_mouse: bool,
    pub(super) planner_policy: PlannerPolicy,
    pub(super) global_paused: bool,
    pub(super) foreground_paused: bool,
    pub(super) resolved: Vec<ResolvedRule>,
    pub(super) validation_error: Option<String>,
    pub(super) scripts: Vec<LuauScriptItem>,
    pub(super) runtime: Arc<Mutex<IrRuntime>>,
    pub(super) safe_sink: Arc<Mutex<SafeRecordingSink>>,
    pub(super) last_release_note: Option<String>,
    pub(super) last_error: Option<String>,
}

impl Default for MacrosState {
    fn default() -> Self {
        Self::new()
    }
}

impl MacrosState {
    pub(super) fn new() -> Self {
        let program = MacroProgramDraft {
            ir_version: MACRO_IR_VERSION,
            name: "桌面宏方案".into(),
            description: Some("统一纯数据 Macro IR（支持板载固件、设备控制与主机模拟）".into()),
            rules: Vec::new(),
        };
        Self {
            program,
            selected_rule_id: None,
            devices: Vec::new(),
            has_standard_keyboard: true,
            has_standard_mouse: true,
            planner_policy: PlannerPolicy::default(),
            global_paused: false,
            foreground_paused: false,
            resolved: Vec::new(),
            validation_error: None,
            scripts: Vec::new(),
            runtime: Arc::new(Mutex::new(IrRuntime::new())),
            safe_sink: Arc::new(Mutex::new(SafeRecordingSink::default())),
            last_release_note: None,
            last_error: None,
        }
    }

    pub(super) fn resolver_context(&self) -> ResolverContext {
        ResolverContext {
            devices: self.devices.clone(),
            has_standard_keyboard: self.has_standard_keyboard,
            has_standard_mouse: self.has_standard_mouse,
            planner_policy: self.planner_policy,
            global_paused: self.global_paused,
            foreground_paused: self.foreground_paused,
        }
    }

    pub(super) fn recompute_resolution(&mut self) {
        if self.program.rules.is_empty() {
            self.resolved.clear();
            self.validation_error = None;
            return;
        }
        let ctx = self.resolver_context();
        match self.program.resolve_with(&ctx) {
            Ok(resolved) => {
                self.resolved = resolved;
                self.validation_error = None;
            }
            Err(err) => {
                self.validation_error = Some(err);
                self.resolved.clear();
            }
        }
    }

    pub(super) fn rule_meta(&self, rule_id: &str) -> Option<RuleViewMeta> {
        self.resolved
            .iter()
            .find(|r| r.rule_id == rule_id)
            .map(RuleViewMeta::from_resolved)
    }

    pub(super) fn any_host_os_disclosure_needed(&self) -> bool {
        self.resolved
            .iter()
            .any(|r| r.anti_cheat_disclaimer_required)
            || self.program.rules.iter().any(|r| {
                r.preference
                    .is_some_and(ExecutionPreferenceDraft::may_use_host_os)
            })
    }

    pub(super) fn selected_rule(&self) -> Option<&MacroRuleDraft> {
        let id = self.selected_rule_id.as_deref()?;
        self.program.rules.iter().find(|r| r.id == id)
    }

    pub(super) fn selected_rule_mut(&mut self) -> Option<&mut MacroRuleDraft> {
        let id = self.selected_rule_id.as_deref()?.to_owned();
        self.program.rules.iter_mut().find(|r| r.id == id)
    }

    pub(super) fn add_rule(
        &mut self,
        name: &str,
        trigger_raw: &str,
        mode: MacroTriggerMode,
        preference: ExecutionPreferenceDraft,
        actions: Vec<MacroActionDraft>,
    ) -> Result<String, String> {
        let name = name.trim();
        if name.is_empty() {
            let msg = "规则名称不能为空。".to_owned();
            self.last_error = Some(msg.clone());
            return Err(msg);
        }
        let trigger = match parse_canonical_input_checked(trigger_raw) {
            Ok(id) => id,
            Err(msg) => {
                self.last_error = Some(msg.clone());
                return Err(msg);
            }
        };
        let existing: Vec<String> = self.program.rules.iter().map(|r| r.id.clone()).collect();
        let id =
            crate::panel::profiles::state::generate_safe_id(&format!("macro-{name}"), &existing);
        let repeat_interval_ms = mode.is_repeating().then_some(50);
        let repeat_count = (mode == MacroTriggerMode::RepeatCount).then_some(2);
        let rule = MacroRuleDraft {
            id: id.clone(),
            name: name.to_owned(),
            trigger,
            modifiers: Vec::new(),
            layer: None,
            trigger_mode: mode,
            repeat_interval_ms,
            repeat_count,
            preference: Some(preference),
            actions,
        };
        self.program.rules.push(rule);
        self.selected_rule_id = Some(id.clone());
        self.last_error = None;
        self.recompute_resolution();
        if let Some(err) = &self.validation_error {
            self.last_error = Some(err.clone());
        }
        Ok(id)
    }

    pub(super) fn delete_rule(&mut self, rule_id: &str) -> bool {
        let before = self.program.rules.len();
        self.program.rules.retain(|r| r.id != rule_id);
        let removed = self.program.rules.len() != before;
        if removed {
            if self.selected_rule_id.as_deref() == Some(rule_id) {
                self.selected_rule_id = self.program.rules.first().map(|r| r.id.clone());
            }
            self.recompute_resolution();
        }
        removed
    }

    pub(super) fn update_selected_trigger(&mut self, raw: &str) -> Result<(), String> {
        let trigger = match parse_canonical_input_checked(raw) {
            Ok(id) => id,
            Err(err) => {
                self.validation_error = Some(err.clone());
                self.last_error = Some(err.clone());
                return Err(err);
            }
        };
        if let Some(rule) = self.selected_rule_mut() {
            rule.trigger = trigger;
            self.last_error = None;
            self.recompute_resolution();
            Ok(())
        } else {
            Err("未选中任何规则。".into())
        }
    }

    pub(super) fn toggle_selected_modifier(&mut self, modifier_raw: &str) -> Result<(), String> {
        let modifier = parse_canonical_input_checked(modifier_raw)?;
        if let Some(rule) = self.selected_rule_mut() {
            if let Some(pos) = rule.modifiers.iter().position(|m| m == &modifier) {
                rule.modifiers.remove(pos);
            } else if rule.modifiers.len() < 8 {
                rule.modifiers.push(modifier);
            } else {
                return Err("修饰键数量已达上限（最多 8 个）。".into());
            }
            self.recompute_resolution();
            Ok(())
        } else {
            Err("未选中任何规则。".into())
        }
    }

    pub(super) fn set_selected_trigger_mode(&mut self, mode: MacroTriggerMode) {
        if let Some(rule) = self.selected_rule_mut() {
            rule.trigger_mode = mode;
            if mode == MacroTriggerMode::RepeatCount {
                rule.repeat_count.get_or_insert(2);
                rule.repeat_interval_ms = None;
            } else {
                rule.repeat_count = None;
                if mode.is_repeating() {
                    rule.repeat_interval_ms.get_or_insert(50);
                } else {
                    rule.repeat_interval_ms = None;
                }
            }
            self.recompute_resolution();
        }
    }

    pub(super) fn set_selected_preference(&mut self, preference: ExecutionPreferenceDraft) {
        if let Some(rule) = self.selected_rule_mut() {
            rule.preference = Some(preference);
            self.recompute_resolution();
        }
    }

    pub(super) fn append_step_to_selected(&mut self, action: MacroActionDraft) {
        if let Some(rule) = self.selected_rule_mut() {
            rule.actions.push(action);
            self.recompute_resolution();
        }
    }

    pub(super) fn remove_step_from_selected(&mut self, index: usize) -> bool {
        if let Some(rule) = self.selected_rule_mut()
            && index < rule.actions.len()
        {
            rule.actions.remove(index);
            self.recompute_resolution();
            return true;
        }
        false
    }

    pub(super) fn move_selected_step_up(&mut self, index: usize) -> bool {
        if let Some(rule) = self.selected_rule_mut()
            && index > 0
            && index < rule.actions.len()
        {
            rule.actions.swap(index - 1, index);
            self.recompute_resolution();
            return true;
        }
        false
    }

    pub(super) fn move_selected_step_down(&mut self, index: usize) -> bool {
        if let Some(rule) = self.selected_rule_mut()
            && index + 1 < rule.actions.len()
        {
            rule.actions.swap(index, index + 1);
            self.recompute_resolution();
            return true;
        }
        false
    }

    /// Quick step constructors supporting every Macro IR action category.
    pub(super) fn sample_device_patch_action(plugin_id: &str) -> MacroActionDraft {
        MacroActionDraft::DeviceControl(MacroDeviceControlActionDraft::DevicePatch {
            target: DeviceTargetMatcherDraft {
                logical_device_id: Some(LogicalDeviceId::new(plugin_id)),
                plugin_id: None,
                category: None,
            },
            capability: CapabilityId::AudioDeviceMute,
            selector: None,
            value: MacroControlValueDraft::Bool(true),
        })
    }

    pub(super) fn sample_switch_profile_action(profile_id: &str) -> MacroActionDraft {
        MacroActionDraft::DeviceControl(MacroDeviceControlActionDraft::SwitchProfile {
            profile_id: profile_id.to_owned(),
        })
    }

    pub(super) fn sample_layer_action(layer: u16, kind: u8) -> MacroActionDraft {
        MacroActionDraft::Layer(match kind {
            0 => MacroLayerActionDraft::LayerMomentary { layer },
            1 => MacroLayerActionDraft::LayerToggle { layer },
            _ => MacroLayerActionDraft::LayerSet { layer },
        })
    }

    pub(super) fn set_global_paused(&mut self, paused: bool, reason: &'static str) -> usize {
        self.global_paused = paused;
        let released = if paused {
            let count = if let (Ok(mut runtime), Ok(mut sink)) =
                (self.runtime.lock(), self.safe_sink.lock())
            {
                runtime.set_paused(true, &mut *sink).released_inputs.len()
            } else {
                0
            };
            self.last_release_note = Some(format!(
                "已触发全局暂停并释放按下输入（原因：{reason}，释放 {count} 项）。"
            ));
            count
        } else {
            if let (Ok(mut runtime), Ok(mut sink)) = (self.runtime.lock(), self.safe_sink.lock()) {
                let _ = runtime.set_paused(false, &mut *sink);
            }
            0
        };
        self.recompute_resolution();
        released
    }

    #[cfg(test)]
    pub(super) fn set_foreground_paused(&mut self, paused: bool) -> usize {
        self.foreground_paused = paused;
        let count =
            if let (Ok(mut runtime), Ok(mut sink)) = (self.runtime.lock(), self.safe_sink.lock()) {
                runtime
                    .set_foreground_paused(paused, &mut *sink)
                    .released_inputs
                    .len()
            } else {
                0
            };
        if paused {
            self.last_release_note = Some(format!(
                "前台策略自动暂停主机模拟并释放按下输入（释放 {count} 项）。"
            ));
        }
        self.recompute_resolution();
        count
    }

    /// Release all held inputs via `IrRuntime::release_all_inputs` / `shutdown`,
    /// guaranteeing zero stuck keys on pause, window close, suspend, or exit.
    pub(super) fn release_all_inputs(&mut self, reason: &'static str) -> usize {
        let count =
            if let (Ok(mut runtime), Ok(mut sink)) = (self.runtime.lock(), self.safe_sink.lock()) {
                if matches!(reason, "exit" | "shutdown" | "window_close") {
                    runtime.shutdown(&mut *sink).released_inputs.len()
                } else {
                    runtime.release_all_inputs(&mut *sink).released_inputs.len()
                }
            } else {
                0
            };
        self.last_release_note = Some(format!(
            "已释放全部按下输入（原因：{reason}，释放 {count} 项）。"
        ));
        count
    }

    pub(super) fn release_handle(&self) -> impl Fn(&'static str) + Send + Sync + 'static {
        let runtime = Arc::clone(&self.runtime);
        let safe_sink = Arc::clone(&self.safe_sink);
        move |reason| {
            if let (Ok(mut runtime), Ok(mut sink)) = (runtime.lock(), safe_sink.lock()) {
                if matches!(reason, "exit" | "shutdown" | "window_close") {
                    let _ = runtime.shutdown(&mut *sink);
                } else {
                    let _ = runtime.release_all_inputs(&mut *sink);
                }
            }
        }
    }

    /// Register or update a `*.macro.luau` script entry and mark it compiling.
    pub(super) fn begin_luau_import(
        &mut self,
        id: String,
        name: String,
        source: String,
        source_path: Option<PathBuf>,
    ) {
        if let Some(existing) = self.scripts.iter_mut().find(|s| s.id == id) {
            existing.name = name;
            existing.source = source;
            existing.source_path = source_path;
            existing.status = LuauImportState::Compiling;
        } else {
            self.scripts.push(LuauScriptItem {
                id,
                name,
                source_path,
                source,
                last_valid_program: None,
                status: LuauImportState::Compiling,
            });
        }
    }

    /// Apply the result of an off-UI-thread `compile_macro_with` execution.
    /// On failure, **preserves** any previously compiled valid IR so users
    /// never lose working bindings because of a syntax/sandbox error.
    pub(super) fn finish_luau_compile(
        &mut self,
        id: &str,
        result: Result<MacroProgramDraft, String>,
    ) {
        let Some(item) = self.scripts.iter_mut().find(|s| s.id == id) else {
            return;
        };
        match result {
            Ok(program) => {
                let count = program.rules.len();
                item.last_valid_program = Some(program);
                item.status = LuauImportState::Compiled { rule_count: count };
                self.last_error = None;
            }
            Err(error) => {
                let preserved = item.last_valid_program.is_some();
                item.status = LuauImportState::Failed {
                    error: error.clone(),
                    preserved_previous_ir: preserved,
                };
                self.last_error = Some(error);
            }
        }
    }

    /// Apply a persisted `MacroLibraryEntry` compile result loaded from disk.
    #[cfg(test)]
    pub(super) fn ingest_library_entry(&mut self, entry: &MacroLibraryEntry) {
        if let MacroEntryKind::LuauScript {
            source,
            compile_status,
            ..
        } = &entry.entry
        {
            let prev = self
                .scripts
                .iter()
                .find(|s| s.id == entry.id)
                .and_then(|s| s.last_valid_program.clone());
            let (last_valid_program, status) = match compile_status {
                MacroCompileStatus::Compiled => {
                    let parsed = MacroProgramDraft::from_library_entry(entry).ok();
                    let count = parsed.as_ref().map_or(0, |p| p.rules.len());
                    (
                        parsed.or(prev),
                        LuauImportState::Compiled { rule_count: count },
                    )
                }
                MacroCompileStatus::Failed { error } => {
                    let preserved = prev.is_some();
                    (
                        prev,
                        LuauImportState::Failed {
                            error: error.clone(),
                            preserved_previous_ir: preserved,
                        },
                    )
                }
                MacroCompileStatus::Pending => (prev, LuauImportState::Pending),
            };
            if let Some(existing) = self.scripts.iter_mut().find(|s| s.id == entry.id) {
                existing.name = entry.name.clone();
                existing.source = source.clone();
                existing.last_valid_program = last_valid_program;
                existing.status = status;
            } else {
                self.scripts.push(LuauScriptItem {
                    id: entry.id.clone(),
                    name: entry.name.clone(),
                    source_path: None,
                    source: source.clone(),
                    last_valid_program,
                    status,
                });
            }
        }
    }

    pub(super) fn remove_script(&mut self, id: &str) -> bool {
        let before = self.scripts.len();
        self.scripts.retain(|s| s.id != id);
        self.scripts.len() != before
    }

    #[cfg(test)]
    pub(super) fn build_sample_onboard_spec() -> rigpanel_platform::OnboardMacroSpec {
        use rigpanel_platform::MacroOpKind;
        rigpanel_platform::OnboardMacroSpec {
            supported_ops: vec![
                MacroOpKind::KeyDown,
                MacroOpKind::KeyUp,
                MacroOpKind::KeyTap,
                MacroOpKind::MouseClick,
                MacroOpKind::Delay,
            ],
            supported_triggers: vec![MacroTriggerMode::OnceOnPress, MacroTriggerMode::HoldRepeat],
            max_slots: 8,
            max_events_per_slot: 64,
            delay_granularity_ms: 1,
            max_delay_ms: 65_535,
            readback: rigpanel_platform::ReadbackRule::Normalized,
        }
    }

    #[cfg(test)]
    pub(super) fn make_demo_entry(
        id: &str,
        name: &str,
        source: &str,
        program: Option<&MacroProgramDraft>,
    ) -> MacroLibraryEntry {
        let (compiled_ir, compile_status) = match program {
            Some(draft) => {
                let visual = draft.to_platform_entry(id, name).ok();
                let prog_json = visual.and_then(|e| {
                    serde_json::to_value(e)
                        .ok()
                        .and_then(|v| v.get("entry")?.get("program").cloned())
                });
                if let Some(p) = prog_json {
                    (serde_json::from_value(p).ok(), MacroCompileStatus::Compiled)
                } else {
                    (
                        None,
                        MacroCompileStatus::Failed {
                            error: "无法转换编译结果".into(),
                        },
                    )
                }
            }
            None => (None, MacroCompileStatus::Pending),
        };
        MacroLibraryEntry {
            schema_version: MACRO_LIBRARY_SCHEMA_VERSION,
            id: id.into(),
            name: name.into(),
            entry: MacroEntryKind::LuauScript {
                source: source.into(),
                compiled_ir,
                compile_status,
            },
        }
    }
}

/// Suppress dead-code warnings in non-test builds when helper is only used by
/// smoke/tests while keeping signatures honest.
#[allow(dead_code)]
pub(super) fn _check_capability_error(_: CapabilityError) -> DeviceCategory {
    DeviceCategory::Mouse
}

#[cfg(test)]
mod tests {
    use super::*;
    use rigpanel_platform::{
        BindingPermissions, InputSurfaceSpec, InputTriggerSpec, MacroHidAction, PhysicalDeviceKey,
        TriggerSource,
    };

    fn mouse_surface(onboard_granted: bool) -> OnlineDeviceSurface {
        OnlineDeviceSurface {
            logical_device: LogicalDeviceId::new("example.atk-f1-extreme-demo"),
            physical_key: PhysicalDeviceKey::new(0x373b, 0x1010),
            category: DeviceCategory::Mouse,
            connected: true,
            verified: true,
            permissions: BindingPermissions {
                read: true,
                adjust: true,
                onboard: onboard_granted,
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
        }
    }

    fn dac_surface() -> OnlineDeviceSurface {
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
        }
    }

    fn tap_a() -> MacroActionDraft {
        MacroActionDraft::Hid(MacroHidAction::KeyTap {
            input: CanonicalInputId::parse("KeyA").unwrap(),
            hold_ms: Some(10),
        })
    }

    #[test]
    fn vk_codes_and_invalid_ir_are_rejected_with_clear_errors() {
        let mut state = MacrosState::new();
        let err = state
            .add_rule(
                "非法触发",
                "VK_F9",
                MacroTriggerMode::OnceOnPress,
                ExecutionPreferenceDraft::OnboardOnly,
                vec![tap_a()],
            )
            .unwrap_err();
        assert!(err.contains("VK_F9"));
        assert!(err.contains("严禁使用 VK_*"));

        let err = state
            .add_rule(
                "十六进制触发",
                "0x41",
                MacroTriggerMode::OnceOnPress,
                ExecutionPreferenceDraft::OnboardOnly,
                vec![tap_a()],
            )
            .unwrap_err();
        assert!(err.contains("十六进制"));

        // Unpaired KeyDown must fail real MacroLibraryEntry::validate().
        let _ = state
            .add_rule(
                "未配对按键",
                "KeyR",
                MacroTriggerMode::OnceOnPress,
                ExecutionPreferenceDraft::HostFallbackAllowed,
                vec![MacroActionDraft::Hid(MacroHidAction::KeyDown {
                    input: CanonicalInputId::parse("KeyA").unwrap(),
                })],
            )
            .unwrap();
        assert!(state.validation_error.is_some());
        assert!(state.resolved.is_empty());

        // Delete invalid rule, add zero-delay repeating loop -> also rejected.
        state.program.rules.clear();
        let _ = state
            .add_rule(
                "零延迟循环",
                "KeyR",
                MacroTriggerMode::HoldRepeat,
                ExecutionPreferenceDraft::HostFallbackAllowed,
                vec![tap_a()],
            )
            .unwrap();
        state.selected_rule_mut().unwrap().repeat_interval_ms = Some(0);
        state.selected_rule_mut().unwrap().actions =
            vec![MacroActionDraft::Hid(MacroHidAction::KeyTap {
                input: CanonicalInputId::parse("KeyA").unwrap(),
                hold_ms: None,
            })];
        state.recompute_resolution();
        assert!(state.validation_error.is_some());
    }

    #[test]
    fn all_four_backend_badges_dormant_isolation_and_blocked_hints() {
        let mut state = MacrosState::new();
        state.devices = vec![mouse_surface(true), dac_surface()];

        let r_onboard = state
            .add_rule(
                "板载快捷",
                "mouse_back",
                MacroTriggerMode::OnceOnPress,
                ExecutionPreferenceDraft::OnboardOnly,
                vec![tap_a()],
            )
            .unwrap();
        let r_device = state
            .add_rule(
                "耳放静音",
                "F10",
                MacroTriggerMode::OnceOnPress,
                ExecutionPreferenceDraft::DeviceControlOnly,
                vec![MacrosState::sample_device_patch_action("nicehck.pureaural")],
            )
            .unwrap();
        let r_host = state
            .add_rule(
                "主机模拟宏",
                "F9",
                MacroTriggerMode::OnceOnPress,
                ExecutionPreferenceDraft::HostFallbackAllowed,
                vec![tap_a()],
            )
            .unwrap();
        let r_mixed = state
            .add_rule(
                "混合宏",
                "F8",
                MacroTriggerMode::OnceOnPress,
                ExecutionPreferenceDraft::HostFallbackAllowed,
                vec![
                    tap_a(),
                    MacrosState::sample_device_patch_action("nicehck.pureaural"),
                ],
            )
            .unwrap();
        let r_dormant = state
            .add_rule(
                "缺键编码器",
                "encoder_press:0",
                MacroTriggerMode::OnceOnPress,
                ExecutionPreferenceDraft::HostFallbackAllowed,
                vec![tap_a()],
            )
            .unwrap();
        let r_blocked = state
            .add_rule(
                "受阻混合规则",
                "F12",
                MacroTriggerMode::OnceOnPress,
                ExecutionPreferenceDraft::OnboardOnly,
                vec![
                    tap_a(),
                    MacrosState::sample_device_patch_action("nicehck.pureaural"),
                ],
            )
            .unwrap();

        assert!(state.validation_error.is_none());
        let m_onboard = state.rule_meta(&r_onboard).unwrap();
        assert_eq!(m_onboard.status_pill, "运行中");
        assert_eq!(m_onboard.backend_badge, Some("板载固件"));
        assert!(!m_onboard.requires_anti_cheat_notice);

        let m_device = state.rule_meta(&r_device).unwrap();
        assert_eq!(m_device.status_pill, "运行中");
        assert_eq!(m_device.backend_badge, Some("设备控制"));
        assert!(!m_device.requires_anti_cheat_notice);

        let m_host = state.rule_meta(&r_host).unwrap();
        assert_eq!(m_host.status_pill, "运行中");
        assert_eq!(m_host.backend_badge, Some("主机模拟"));
        assert!(m_host.requires_anti_cheat_notice);

        let m_mixed = state.rule_meta(&r_mixed).unwrap();
        assert_eq!(m_mixed.status_pill, "运行中");
        assert_eq!(m_mixed.backend_badge, Some("主机模拟 + 设备控制"));
        assert!(m_mixed.requires_anti_cheat_notice);

        // Missing extended input turns ONLY that rule Dormant; siblings stay Active.
        let m_dormant = state.rule_meta(&r_dormant).unwrap();
        assert!(m_dormant.is_dormant);
        assert_eq!(m_dormant.status_pill, "缺键降级");
        assert_eq!(m_dormant.missing_input.as_deref(), Some("encoder_press:0"));
        assert!(m_dormant.detail_hint.contains("同组其他已就绪规则不受影响"));

        let m_blocked = state.rule_meta(&r_blocked).unwrap();
        assert_eq!(m_blocked.status_pill, "条件受阻");
        assert!(m_blocked.backend_badge.is_none());
        assert!(
            m_blocked
                .recovery_hint
                .as_deref()
                .unwrap()
                .contains("不会静默回退至主机模拟")
        );

        assert!(state.any_host_os_disclosure_needed());

        // Foreground policy pauses ONLY host-OS rules; onboard/device stay Active.
        let _ = state.set_foreground_paused(true);
        assert_eq!(state.rule_meta(&r_host).unwrap().status_pill, "策略暂停");
        assert_eq!(state.rule_meta(&r_mixed).unwrap().status_pill, "策略暂停");
        assert_eq!(state.rule_meta(&r_onboard).unwrap().status_pill, "运行中");
        assert_eq!(state.rule_meta(&r_device).unwrap().status_pill, "运行中");

        // Global pause suspends ALL active rules and logs release_all safety note.
        let _ = state.set_global_paused(true, "global_pause");
        assert_eq!(state.rule_meta(&r_onboard).unwrap().status_pill, "策略暂停");
        assert!(
            state
                .last_release_note
                .as_deref()
                .unwrap()
                .contains("global_pause")
        );
    }

    #[test]
    fn luau_import_failed_reload_preserves_previously_valid_ir() {
        let mut state = MacrosState::new();
        let valid_program = MacroProgramDraft {
            ir_version: MACRO_IR_VERSION,
            name: "脚本宏".into(),
            description: None,
            rules: vec![MacroRuleDraft {
                id: "s1".into(),
                name: "脚本按键".into(),
                trigger: CanonicalInputId::parse("F9").unwrap(),
                modifiers: Vec::new(),
                layer: None,
                trigger_mode: MacroTriggerMode::OnceOnPress,
                repeat_interval_ms: None,
                repeat_count: None,
                preference: Some(ExecutionPreferenceDraft::HostFallbackAllowed),
                actions: vec![tap_a()],
            }],
        };
        state.begin_luau_import(
            "demo".into(),
            "demo.macro.luau".into(),
            "return {}".into(),
            None,
        );
        state.finish_luau_compile("demo", Ok(valid_program.clone()));
        assert_eq!(
            state.scripts[0].status,
            LuauImportState::Compiled { rule_count: 1 }
        );

        // Failed reload must keep previous valid IR intact.
        state.begin_luau_import(
            "demo".into(),
            "demo.macro.luau".into(),
            "os.execute('x')".into(),
            None,
        );
        state.finish_luau_compile("demo", Err("sandbox blocked global 'os'".into()));
        assert_eq!(
            state.scripts[0].last_valid_program.as_ref(),
            Some(&valid_program)
        );
        assert!(matches!(
            &state.scripts[0].status,
            LuauImportState::Failed {
                preserved_previous_ir: true,
                error
            } if error.contains("sandbox")
        ));

        assert!(state.remove_script("demo"));
        assert!(state.scripts.is_empty());
    }

    #[test]
    fn release_all_inputs_drains_held_host_keys_without_os_injection() {
        let mut state = MacrosState::new();
        {
            let mut sink = state.safe_sink.lock().unwrap();
            sink.emit(HostInputEvent::KeyDown(
                CanonicalInputId::parse("LeftShift").unwrap(),
            ))
            .unwrap();
            let _ = sink.release_all().unwrap();
            assert_eq!(
                sink.released_log,
                vec![CanonicalInputId::parse("LeftShift").unwrap()]
            );
        }

        let _ = state.release_all_inputs("exit");
        assert!(
            state
                .last_release_note
                .as_deref()
                .unwrap()
                .contains("原因：exit")
        );
    }

    #[test]
    fn step_crud_and_reorder_update_rule_deterministically() {
        let mut state = MacrosState::new();
        let id = state
            .add_rule(
                "步序测试",
                "F9",
                MacroTriggerMode::OnceOnPress,
                ExecutionPreferenceDraft::HostFallbackAllowed,
                vec![
                    tap_a(),
                    MacroActionDraft::Hid(MacroHidAction::Delay { ms: 25 }),
                    MacrosState::sample_layer_action(1, 0),
                    MacrosState::sample_switch_profile_action("work-office"),
                ],
            )
            .unwrap();
        assert_eq!(state.program.rules[0].actions.len(), 4);
        assert!(state.move_selected_step_up(1));
        assert!(matches!(
            state.program.rules[0].actions[0],
            MacroActionDraft::Hid(MacroHidAction::Delay { ms: 25 })
        ));
        assert!(state.move_selected_step_down(0));
        assert!(matches!(
            state.program.rules[0].actions[1],
            MacroActionDraft::Hid(MacroHidAction::Delay { ms: 25 })
        ));
        assert!(state.remove_step_from_selected(3));
        assert_eq!(state.program.rules[0].actions.len(), 3);
        assert!(state.delete_rule(&id));
        assert!(state.program.rules.is_empty());
    }
}
