//! Pure-Rust headless state machine for the visual macro rule editor,
//! `*.macro.luau` background script manager, honest backend badges, missing-key
//! `Dormant` isolation, `Blocked`/`Suspended` hints, non-anti-cheat disclosure,
//! and held-input safety release.
//!
//! Zero GPUI dependencies and zero real OS input injection.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use rigpanel_platform::{
    ApplyOutcome, ApplyState, AutomationSnapshot, BackendBadge, BindingResolver, BlockReason,
    CanonicalInputId, CapabilityId, Dashboard, DeviceTargetMatcher, ExecutionPreference,
    ExecutionRoute, GlobalProfile, HostInputError, HostInputEvent, HostInputSink, IrRuntime,
    LinkageRule, LogicalDeviceId, MACRO_IR_VERSION, MACRO_LIBRARY_SCHEMA_VERSION, MacroAction,
    MacroCompileError, MacroCompileStatus, MacroControlValue, MacroDeviceControlAction,
    MacroEntryKind, MacroHidAction, MacroLayerAction, MacroLibraryEntry, MacroLibraryError,
    MacroProgram, MacroReleaseReason, MacroRule, MacroTriggerMode, OnboardFailureAction,
    OnboardFlashResult, OnboardIncompatibility, OnlineDeviceSurface, PlannerPolicy, ResolvedRule,
    ResolverContext, RuleBindingState, SuspendReason,
};

use crate::panel::id::generate_safe_id;
use crate::panel::sanitize::sanitize_user_detail;

/// Collect every `macro_set_id` referenced by a `LinkageRule` or `GlobalProfile`.
/// Compiled `*.macro.luau` entries whose ID appears in this set are gated behind
/// foreground/profile selection and MUST NOT enter `always_active_programs`.
pub(in crate::panel) fn assigned_macro_set_ids(
    rules: &[LinkageRule],
    profiles: &[GlobalProfile],
) -> BTreeSet<String> {
    rules
        .iter()
        .filter_map(|r| r.macro_set_id.clone())
        .chain(profiles.iter().filter_map(|p| p.macro_set_id.clone()))
        .collect()
}

/// Split persisted macro library entries into `(always_active_programs, macro_sets)`.
/// Scripts assigned to a macro set are placed ONLY in `macro_sets`.
pub(in crate::panel) fn partition_library_entries(
    entries: &[MacroLibraryEntry],
    assigned_sets: &BTreeSet<String>,
) -> (Vec<MacroProgram>, Vec<(String, MacroProgram)>) {
    let mut always = Vec::new();
    let mut sets = Vec::new();
    for entry in entries {
        match &entry.entry {
            MacroEntryKind::Visual { program } if program.validate().is_ok() => {
                always.push(program.clone());
            }
            MacroEntryKind::LuauScript {
                compiled_ir: Some(program),
                ..
            } if program.validate().is_ok() => {
                if !assigned_sets.contains(&entry.id) {
                    always.push(program.clone());
                }
                sets.push((entry.id.clone(), program.clone()));
            }
            _ => {}
        }
    }
    (always, sets)
}

pub(super) const VISUAL_MACROS_ENTRY_ID: &str = "visual-macros";

pub(super) const HOST_OS_DISCLOSURE_TITLE: &str = "主机模拟适用边界说明（无反作弊安全承诺）";
pub(super) const HOST_OS_DISCLOSURE_BODY: &str = "「主机模拟」通过 Windows 标准软件输入机制模拟键鼠操作，仅适用于日常办公、单机游戏或明确允许软件宏的环境，不提供任何反作弊检测规避或封号安全保证。反作弊竞技游戏请仅使用硬件「板载固件」宏，或在前台联动规则中勾选自动暂停主机模拟。";

pub(super) const EXECUTION_PREFERENCES: [ExecutionPreference; 4] = [
    ExecutionPreference::OnboardOnly,
    ExecutionPreference::PreferOnboard,
    ExecutionPreference::DeviceControlOnly,
    ExecutionPreference::HostFallbackAllowed,
];

pub(super) const fn execution_preference_label(pref: ExecutionPreference) -> &'static str {
    match pref {
        ExecutionPreference::OnboardOnly => "仅板载固件",
        ExecutionPreference::PreferOnboard => "优先板载固件",
        ExecutionPreference::DeviceControlOnly => "仅设备控制",
        ExecutionPreference::HostFallbackAllowed => "允许主机模拟",
    }
}

pub(super) const fn execution_preference_code(pref: ExecutionPreference) -> &'static str {
    match pref {
        ExecutionPreference::OnboardOnly => "onboard_only",
        ExecutionPreference::PreferOnboard => "prefer_onboard",
        ExecutionPreference::DeviceControlOnly => "device_control_only",
        ExecutionPreference::HostFallbackAllowed => "host_fallback_allowed",
    }
}

pub(super) const fn execution_preference_may_use_host_os(pref: ExecutionPreference) -> bool {
    matches!(
        pref,
        ExecutionPreference::PreferOnboard | ExecutionPreference::HostFallbackAllowed
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum LayerActionKind {
    Momentary,
    Toggle,
    Set,
}

pub(super) fn macro_action_summary(action: &MacroAction) -> String {
    match action {
        MacroAction::Hid(hid) => match hid {
            MacroHidAction::KeyDown { input } => format!("按下键 {}", input.as_str()),
            MacroHidAction::KeyUp { input } => format!("抬起键 {}", input.as_str()),
            MacroHidAction::KeyTap { input, hold_ms } => match hold_ms {
                Some(ms) => format!("轻按键 {}（{ms} ms）", input.as_str()),
                None => format!("轻按键 {}", input.as_str()),
            },
            MacroHidAction::MouseDown { input } => format!("鼠标按下 {}", input.as_str()),
            MacroHidAction::MouseUp { input } => format!("鼠标抬起 {}", input.as_str()),
            MacroHidAction::MouseClick { input, hold_ms } => match hold_ms {
                Some(ms) => format!("鼠标点击 {}（{ms} ms）", input.as_str()),
                None => format!("鼠标点击 {}", input.as_str()),
            },
            MacroHidAction::MouseMoveRel { dx, dy } => format!("相对移动 ({dx}, {dy})"),
            MacroHidAction::MouseWheel { delta_x, delta_y } => {
                format!("滚轮 ({delta_x}, {delta_y})")
            }
            MacroHidAction::Delay { ms } => format!("延时 {ms} ms"),
        },
        MacroAction::Layer(layer_action) => match layer_action {
            MacroLayerAction::LayerMomentary { layer } => format!("按住切层 L{layer}"),
            MacroLayerAction::LayerToggle { layer } => format!("切换图层 L{layer}"),
            MacroLayerAction::LayerSet { layer } => format!("设为基底层 L{layer}"),
        },
        MacroAction::DeviceControl(ctrl) => match ctrl {
            MacroDeviceControlAction::DevicePatch {
                target,
                capability,
                value,
                ..
            } => {
                let target_name = target
                    .logical_device_id
                    .as_ref()
                    .map(|id| id.plugin_id.as_str())
                    .or(target.plugin_id.as_deref())
                    .unwrap_or("按品类匹配");
                let val_str = match value {
                    MacroControlValue::Bool(v) => {
                        if *v {
                            "开启".to_owned()
                        } else {
                            "关闭".to_owned()
                        }
                    }
                    MacroControlValue::Integer(v) => v.to_string(),
                    MacroControlValue::Choice(v) => v.clone(),
                    MacroControlValue::Delta { delta } => format!("Δ{delta:+}"),
                };
                format!(
                    "设备控制 {target_name} · {} = {val_str}",
                    rigpanel_presentation::capability(*capability)
                )
            }
            MacroDeviceControlAction::SwitchProfile { profile_id } => {
                format!("切换配置 {profile_id}")
            }
        },
    }
}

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

/// Curated standard key/button choices (strictly hardware-standard logical names).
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
        return Err("触发按键名称不能为空。".into());
    }
    if trimmed.len() >= 3 && trimmed[..3].eq_ignore_ascii_case("vk_") {
        return Err(format!(
            "不支持 Windows 虚拟键码「{trimmed}」，请改用标准按键名称（例如 KeyA、F9、mouse_back、encoder_press:0）。"
        ));
    }
    if trimmed.len() >= 2 && trimmed[..2].eq_ignore_ascii_case("0x") {
        return Err(format!(
            "不支持原始十六进制键码「{trimmed}」，请改用标准按键名称（例如 KeyA、mouse_left）。"
        ));
    }
    CanonicalInputId::parse(trimmed).map_err(|_| {
        format!(
            "无法识别按键名称「{trimmed}」，请使用标准按键名称（例如 KeyA、F10、Space、mouse_back、encoder_press:0）。"
        )
    })
}

pub(super) fn format_compile_error(err: &MacroCompileError) -> String {
    if err.timed_out {
        return "脚本编译超时，已中止并保留先前有效规则。".into();
    }
    let msg = err.message.as_str();
    if msg.contains("empty") {
        "脚本内容为空，无法编译。".into()
    } else if msg.contains("exceeds") && msg.contains("byte") {
        "脚本或编译结果体积超出安全上限，请精简脚本后重试。".into()
    } else if msg.contains("Windows") {
        "当前平台不支持安全脚本编译。".into()
    } else if msg.contains("invalid") && msg.contains("response") {
        "脚本编译返回的规则格式无效，请检查脚本返回值。".into()
    } else {
        "脚本编译未通过或触发沙箱限制，请检查语法与可用接口后重试。".into()
    }
}

pub(super) fn format_library_error(err: &MacroLibraryError) -> String {
    match err {
        MacroLibraryError::InvalidId(id) => format!("宏编号无效（「{id}」）。"),
        MacroLibraryError::InvalidSchemaVersion(v) => format!("不支持的宏文件版本 v{v}。"),
        MacroLibraryError::Oversized { bytes, max } => {
            format!("宏文件体积超出上限（{bytes} B > {max} B）。")
        }
        MacroLibraryError::InvalidEntry(_) => "宏规则内容未通过校验。".into(),
        MacroLibraryError::Corrupt(_) => "本地宏文件已损坏，无法读取。".into(),
        MacroLibraryError::NotFound(id) => format!("未找到宏记录：{id}"),
        MacroLibraryError::LimitExceeded(max) => format!("宏数量已达上限（最多 {max} 项）。"),
        MacroLibraryError::IdMismatch { .. } => "宏编号与文件名不一致。".into(),
        MacroLibraryError::Storage(_) => "保存或读取本地宏文件失败，请检查数据目录权限。".into(),
    }
}

fn resolve_device_display_name<'a>(
    device: &'a LogicalDeviceId,
    device_names: &'a BTreeMap<String, String>,
) -> &'a str {
    let full_key = crate::panel::battery::logical_device_key(device);
    device_names
        .get(&full_key)
        .or_else(|| device_names.get(&device.plugin_id))
        .map(String::as_str)
        .unwrap_or(&device.plugin_id)
}

pub(super) fn format_block_reason(
    reason: &BlockReason,
    device_names: &BTreeMap<String, String>,
) -> (String, String) {
    match reason {
        BlockReason::CrossDeviceNotOnboard => (
            "规则包含设备控制动作，但策略限制为「仅板载固件」".into(),
            "恢复建议：将执行偏好切换为「仅设备控制」或「允许主机模拟」。不会静默回退至主机模拟。"
                .into(),
        ),
        BlockReason::HostInjectionDisabled => (
            "纯按键/鼠标动作无法通过设备控制通道执行".into(),
            "恢复建议：为兼容设备授予板载宏权限并选择「仅板载固件」，或显式切换为「允许主机模拟」。不会静默回退至主机模拟。"
                .into(),
        ),
        BlockReason::MixedRequiresHostFallback => (
            "混合动作（按键/图层 + 设备控制）无法写入板载固件".into(),
            "恢复建议：仅在允许软件宏的环境下显式将执行偏好设为「允许主机模拟」。不会静默回退至主机模拟。"
                .into(),
        ),
        BlockReason::OnboardUnavailable(incompat) => format_onboard_incompatibility(incompat),
        BlockReason::HostFallbackNotAllowed(incompat) => {
            let (title, _) = format_onboard_incompatibility(incompat);
            (
                format!("优先板载固件不可用且未允许主机回退：{title}"),
                "恢复建议：补齐设备板载权限或条件，或在偏好中显式允许主机模拟（无反作弊承诺）。不会静默回退至主机模拟。"
                    .into(),
            )
        }
        BlockReason::DeviceTargetUnavailable(dev) => (
            format!(
                "目标设备 {} 当前离线或连接未核验",
                resolve_device_display_name(dev, device_names)
            ),
            "恢复建议：重新连接并完成设备连接核验后自动恢复。不会静默回退至主机模拟。".into(),
        ),
        BlockReason::DeviceTargetUnauthorized(dev) => (
            format!(
                "目标设备 {} 缺少控制或调节权限",
                resolve_device_display_name(dev, device_names)
            ),
            "恢复建议：在设备详情页授予「调节」或「板载写入」权限。不会静默回退至主机模拟。"
                .into(),
        ),
        BlockReason::CapabilityUnsupported { device, capability } => (
            format!(
                "目标设备 {} 不支持「{}」功能",
                resolve_device_display_name(device, device_names),
                rigpanel_presentation::capability(*capability)
            ),
            "恢复建议：更换支持该功能的目标设备，或移除此动作步骤。不会静默回退至主机模拟。"
                .into(),
        ),
        BlockReason::NoMatchingDeviceTarget => (
            "未找到匹配该动作目标的在线设备".into(),
            "恢复建议：检查目标设备是否已连接并安装对应插件。不会静默回退至主机模拟。".into(),
        ),
    }
}

fn format_onboard_incompatibility(incompat: &OnboardIncompatibility) -> (String, String) {
    match incompat {
        OnboardIncompatibility::ModifiersOrLayerUnsupported => (
            "板载固件不支持组合修饰键或软件图层条件".into(),
            "恢复建议：移除修饰键或图层条件，或显式切换为「允许主机模拟」。不会静默回退至主机模拟。"
                .into(),
        ),
        OnboardIncompatibility::ContainsNonHidActions => (
            "规则包含非纯按键动作，无法写入板载宏".into(),
            "恢复建议：拆分出纯按键步骤写入板载，或改用「设备控制」。不会静默回退至主机模拟。"
                .into(),
        ),
        OnboardIncompatibility::NoOnboardCapability => (
            "当前触发设备未提供板载宏功能".into(),
            "恢复建议：绑定支持板载宏的设备，或显式选择其他执行方式。不会静默回退至主机模拟。"
                .into(),
        ),
        OnboardIncompatibility::MissingOnboardGrant => (
            "目标设备缺少「板载宏写入」权限".into(),
            "恢复建议：在设备详情页打开权限管理并勾选「板载写入」。不会静默回退至主机模拟。"
                .into(),
        ),
        OnboardIncompatibility::SpecExceeded(err) => (
            format!(
                "动作超出硬件板载宏上限（{}）",
                rigpanel_presentation::error(*err)
            ),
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

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum FlashNoticeTone {
    Online,
    Warning,
    Danger,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct FlashNotice {
    pub(super) tone: FlashNoticeTone,
    pub(super) title: String,
    pub(super) detail: String,
}

pub(super) fn flash_notice_from_result(
    slot: u16,
    result: Result<OnboardFlashResult, OnboardFailureAction>,
) -> FlashNotice {
    match result {
        Ok(res) => match res.outcome.state {
            ApplyState::Verified => FlashNotice {
                tone: FlashNoticeTone::Online,
                title: "板载宏已验证".into(),
                detail: format!("已写入设备槽位 {slot} 并读回确认一致。"),
            },
            ApplyState::NotExecuted => FlashNotice {
                tone: FlashNoticeTone::Warning,
                title: "板载宏未执行".into(),
                detail: format!(
                    "{}（不会回退到主机模拟）。",
                    sanitize_onboard_reason(&res.outcome, res.failure_action.as_ref())
                ),
            },
            ApplyState::UnverifiedNotRestored => FlashNotice {
                tone: FlashNoticeTone::Danger,
                title: "板载宏待核实未恢复".into(),
                detail: format!(
                    "{}（已停止自动重试，不会回退到主机模拟）。",
                    sanitize_onboard_reason(&res.outcome, res.failure_action.as_ref())
                ),
            },
        },
        Err(failure) => FlashNotice {
            tone: FlashNoticeTone::Warning,
            title: "板载宏未执行".into(),
            detail: format!(
                "{}（不会回退到主机模拟）。",
                rigpanel_presentation::error(failure.error)
            ),
        },
    }
}

fn sanitize_onboard_reason(
    outcome: &ApplyOutcome,
    failure: Option<&OnboardFailureAction>,
) -> String {
    if let Some(detail) = outcome.detail.as_deref() {
        if let Some(clean) = sanitize_user_detail(detail) {
            return clean.to_owned();
        }
        if detail.contains("GrantClass::Onboard") {
            return "目标设备缺少板载宏写入权限".into();
        }
        if detail.contains("does not declare") {
            return "目标设备未提供板载宏功能".into();
        }
        if detail.contains("not ready") {
            return "目标设备当前离线、未授权或连接未核验".into();
        }
        if detail.contains("incompatible") || detail.contains("invalid") {
            return "规则内容超出设备板载宏支持范围".into();
        }
        if detail.contains("baseline") {
            return "未能读取目标槽位的当前状态，已安全停止写入".into();
        }
    }
    if let Some(fail) = failure {
        return rigpanel_presentation::error(fail.error).to_owned();
    }
    "当前未满足板载写入条件".into()
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) enum LuauImportState {
    Pending,
    Compiling,
    Compiled {
        rule_count: usize,
    },
    Failed {
        error: String,
        preserved_previous_rules: bool,
    },
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct LuauScriptItem {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) source_path: Option<PathBuf>,
    pub(super) source: String,
    pub(super) last_valid_program: Option<MacroProgram>,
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
    pub(super) fn from_resolved(
        resolved: &ResolvedRule,
        device_names: &BTreeMap<String, String>,
    ) -> Self {
        let badge = resolved.badge.map(backend_badge_label);
        match &resolved.state {
            RuleBindingState::Active { .. } => Self {
                rule_id: resolved.rule_id.clone(),
                status_pill: "运行中",
                backend_badge: badge,
                is_dormant: false,
                missing_input: None,
                detail_hint: badge
                    .map(|b| format!("已绑定执行方式：{b}"))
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
                    "接入支持该按键的设备，或更换为当前设备已有的标准按键名称。".into(),
                ),
                requires_anti_cheat_notice: false,
            },
            RuleBindingState::Blocked { reason } => {
                let (detail, recovery) = format_block_reason(reason, device_names);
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
/// and smoke runs so zero real OS input injection events are ever emitted.
#[derive(Default)]
pub(super) struct SafeRecordingSink {
    held: BTreeSet<CanonicalInputId>,
    #[cfg(test)]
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
        #[cfg(test)]
        self.released_log.extend(released.iter().cloned());
        Ok(released)
    }
}

pub(super) struct MacrosState {
    pub(super) program: MacroProgram,
    pub(super) selected_rule_id: Option<String>,
    pub(super) devices: Vec<OnlineDeviceSurface>,
    pub(super) device_names: BTreeMap<String, String>,
    pub(super) has_standard_keyboard: bool,
    pub(super) has_standard_mouse: bool,
    pub(super) planner_policy: PlannerPolicy,
    pub(super) global_paused: bool,
    pub(super) foreground_paused: bool,
    pub(super) active_macro_set: Option<String>,
    pub(super) assigned_macro_sets: BTreeSet<String>,
    pub(super) resolved: Vec<ResolvedRule>,
    pub(super) resolved_scripts: BTreeMap<String, Vec<ResolvedRule>>,
    pub(super) validation_error: Option<String>,
    pub(super) scripts: Vec<LuauScriptItem>,
    pub(super) runtime: Arc<Mutex<IrRuntime>>,
    pub(super) safe_sink: Arc<Mutex<SafeRecordingSink>>,
    pub(super) onboard_slot: u16,
    pub(super) last_flash_notice: Option<FlashNotice>,
    pub(super) last_release_note: Option<String>,
    pub(super) last_error: Option<String>,
    pub(super) loaded_from_disk: bool,
}

impl Default for MacrosState {
    fn default() -> Self {
        Self::new()
    }
}

impl MacrosState {
    pub(super) fn new() -> Self {
        let program = MacroProgram {
            ir_version: MACRO_IR_VERSION,
            name: "桌面宏方案".into(),
            description: Some("统一跨设备宏规则（支持板载固件、设备控制与主机模拟）".into()),
            rules: Vec::new(),
        };
        Self {
            program,
            selected_rule_id: None,
            devices: Vec::new(),
            device_names: BTreeMap::new(),
            has_standard_keyboard: true,
            has_standard_mouse: true,
            planner_policy: PlannerPolicy::default(),
            global_paused: false,
            foreground_paused: false,
            active_macro_set: None,
            assigned_macro_sets: BTreeSet::new(),
            resolved: Vec::new(),
            resolved_scripts: BTreeMap::new(),
            validation_error: None,
            scripts: Vec::new(),
            runtime: Arc::new(Mutex::new(IrRuntime::new())),
            safe_sink: Arc::new(Mutex::new(SafeRecordingSink::default())),
            onboard_slot: 0,
            last_flash_notice: None,
            last_release_note: None,
            last_error: None,
            loaded_from_disk: false,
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
        let ctx = self.resolver_context();
        if self.program.rules.is_empty() {
            self.resolved.clear();
            self.validation_error = None;
        } else {
            match self.program.validate() {
                Ok(()) => {
                    self.resolved = BindingResolver::resolve(&self.program, &ctx);
                    self.validation_error = None;
                }
                Err(err) => {
                    self.validation_error = Some(format!(
                        "规则校验未通过：{}",
                        rigpanel_presentation::error(err)
                    ));
                    self.resolved.clear();
                }
            }
        }
        self.resolved_scripts.clear();
        for script in &self.scripts {
            if let Some(prog) = &script.last_valid_program
                && prog.validate().is_ok()
            {
                self.resolved_scripts
                    .insert(script.id.clone(), BindingResolver::resolve(prog, &ctx));
            }
        }
    }

    pub(super) fn set_online_surfaces(&mut self, surfaces: Vec<OnlineDeviceSurface>) {
        self.devices = surfaces;
        self.recompute_resolution();
    }

    pub(super) fn set_device_names_from_dashboard(&mut self, dashboard: &Dashboard) {
        self.device_names.clear();
        for row in &dashboard.devices {
            self.device_names
                .insert(row.plugin_id.clone(), row.name.clone());
            if let Some(logical) = &row.telemetry.logical_device {
                self.device_names.insert(
                    crate::panel::battery::logical_device_key(logical),
                    row.name.clone(),
                );
            }
        }
    }

    pub(super) fn set_assigned_macro_sets(&mut self, assigned: BTreeSet<String>) {
        self.assigned_macro_sets = assigned;
    }

    pub(super) fn sync_automation_snapshot(&mut self, snapshot: &AutomationSnapshot) -> bool {
        let changed = self.foreground_paused != snapshot.foreground_paused
            || self.global_paused != snapshot.global_paused
            || self.active_macro_set != snapshot.active_macro_set;
        if changed {
            self.global_paused = snapshot.global_paused;
            self.active_macro_set = snapshot.active_macro_set.clone();
            if self.foreground_paused != snapshot.foreground_paused {
                let _ = self.set_foreground_paused(snapshot.foreground_paused);
            } else {
                self.recompute_resolution();
            }
        }
        changed
    }

    pub(super) fn visual_library_entry(&self) -> Option<MacroLibraryEntry> {
        if self.program.rules.is_empty() || self.program.validate().is_err() {
            return None;
        }
        Some(MacroLibraryEntry {
            schema_version: MACRO_LIBRARY_SCHEMA_VERSION,
            id: VISUAL_MACROS_ENTRY_ID.into(),
            name: self.program.name.clone(),
            entry: MacroEntryKind::Visual {
                program: self.program.clone(),
            },
        })
    }

    /// Programs that should be actively loaded into `AutomationHost` immediately:
    /// the visual editor rules (when valid & non-empty) plus only unassigned /
    /// global compiled `*.macro.luau` scripts (scripts assigned to a macro set
    /// are gated behind `compiled_macro_sets()`).
    pub(super) fn active_programs(&self) -> Vec<MacroProgram> {
        let mut programs = Vec::new();
        if !self.program.rules.is_empty() && self.program.validate().is_ok() {
            programs.push(self.program.clone());
        }
        for script in &self.scripts {
            if self.assigned_macro_sets.contains(&script.id) {
                continue;
            }
            if let Some(prog) = &script.last_valid_program
                && prog.validate().is_ok()
            {
                programs.push(prog.clone());
            }
        }
        programs
    }

    pub(super) fn compiled_macro_sets(&self) -> Vec<(String, MacroProgram)> {
        self.scripts
            .iter()
            .filter_map(|script| {
                let prog = script.last_valid_program.as_ref()?;
                prog.validate().ok()?;
                Some((script.id.clone(), prog.clone()))
            })
            .collect()
    }

    pub(super) fn rule_meta(&self, rule_id: &str) -> Option<RuleViewMeta> {
        self.resolved
            .iter()
            .find(|r| r.rule_id == rule_id)
            .map(|r| RuleViewMeta::from_resolved(r, &self.device_names))
    }

    pub(super) fn selected_onboard_route(
        &self,
    ) -> Option<(
        String,
        LogicalDeviceId,
        rigpanel_platform::OnboardMacroIr,
        u16,
    )> {
        let id = self.selected_rule_id.as_deref()?;
        let resolved = self.resolved.iter().find(|r| r.rule_id == id)?;
        let RuleBindingState::Active {
            route: ExecutionRoute::OnboardFirmware { target, ir },
        } = &resolved.state
        else {
            return None;
        };
        let max_slots = self
            .devices
            .iter()
            .find(|d| &d.logical_device == target)
            .and_then(|d| d.onboard_macro.as_ref())
            .map_or(1, |spec| spec.max_slots.max(1));
        Some((id.to_owned(), target.clone(), ir.clone(), max_slots))
    }

    pub(super) fn any_host_os_disclosure_needed(&self) -> bool {
        self.resolved
            .iter()
            .chain(self.resolved_scripts.values().flatten())
            .any(|r| r.anti_cheat_disclaimer_required)
            || self.program.rules.iter().any(|r| {
                r.preference
                    .is_some_and(execution_preference_may_use_host_os)
            })
    }

    pub(super) fn selected_rule(&self) -> Option<&MacroRule> {
        let id = self.selected_rule_id.as_deref()?;
        self.program.rules.iter().find(|r| r.id == id)
    }

    pub(super) fn selected_rule_mut(&mut self) -> Option<&mut MacroRule> {
        let id = self.selected_rule_id.as_deref()?.to_owned();
        self.program.rules.iter_mut().find(|r| r.id == id)
    }

    pub(super) fn add_rule(
        &mut self,
        name: &str,
        trigger_raw: &str,
        mode: MacroTriggerMode,
        preference: ExecutionPreference,
        actions: Vec<MacroAction>,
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
        let id = generate_safe_id(&format!("macro-{name}"), "macro", &existing);
        let repeat_interval_ms = mode.is_repeating().then_some(50);
        let repeat_count = (mode == MacroTriggerMode::RepeatCount).then_some(2);
        let rule = MacroRule {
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
        self.onboard_slot = 0;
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
                self.onboard_slot = 0;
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

    pub(super) fn set_selected_preference(&mut self, preference: ExecutionPreference) {
        if let Some(rule) = self.selected_rule_mut() {
            rule.preference = Some(preference);
            self.recompute_resolution();
        }
    }

    pub(super) fn append_step_to_selected(&mut self, action: MacroAction) {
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

    /// Quick step constructors supporting every Macro action category.
    pub(super) fn sample_device_patch_action(&self) -> MacroAction {
        let plugin_id = self
            .devices
            .iter()
            .find(|d| {
                d.available_capabilities
                    .contains(&CapabilityId::AudioDeviceMute)
            })
            .map(|d| d.logical_device.plugin_id.clone())
            .or_else(|| {
                self.devices
                    .first()
                    .map(|d| d.logical_device.plugin_id.clone())
            })
            .unwrap_or_else(|| "nicehck.pureaural".into());
        Self::device_patch_action(&plugin_id)
    }

    pub(super) fn device_patch_action(plugin_id: &str) -> MacroAction {
        MacroAction::DeviceControl(MacroDeviceControlAction::DevicePatch {
            target: DeviceTargetMatcher {
                logical_device_id: Some(LogicalDeviceId::new(plugin_id)),
                plugin_id: None,
                category: None,
            },
            capability: CapabilityId::AudioDeviceMute,
            selector: None,
            value: MacroControlValue::Bool(true),
        })
    }

    pub(super) fn sample_switch_profile_action(profile_id: &str) -> MacroAction {
        MacroAction::DeviceControl(MacroDeviceControlAction::SwitchProfile {
            profile_id: profile_id.to_owned(),
        })
    }

    pub(super) fn sample_layer_action(layer: u16, kind: LayerActionKind) -> MacroAction {
        MacroAction::Layer(match kind {
            LayerActionKind::Momentary => MacroLayerAction::LayerMomentary { layer },
            LayerActionKind::Toggle => MacroLayerAction::LayerToggle { layer },
            LayerActionKind::Set => MacroLayerAction::LayerSet { layer },
        })
    }

    pub(super) fn set_global_paused(
        &mut self,
        paused: bool,
        reason: Option<MacroReleaseReason>,
    ) -> usize {
        self.global_paused = paused;
        let released = if paused {
            let count = if let (Ok(mut runtime), Ok(mut sink)) =
                (self.runtime.lock(), self.safe_sink.lock())
            {
                runtime.set_paused(true, &mut *sink).released_inputs.len()
            } else {
                0
            };
            let label = reason
                .unwrap_or(MacroReleaseReason::GlobalPause)
                .display_label();
            self.last_release_note = Some(format!(
                "已触发全局暂停并释放按下输入（原因：{label}，释放 {count} 项）。"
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

    /// Pause or resume software host-simulated rules based on foreground policy,
    /// releasing any held inputs immediately when paused.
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
                "已按{}释放按下输入（释放 {count} 项）。",
                MacroReleaseReason::ForegroundPause.display_label()
            ));
        }
        self.recompute_resolution();
        count
    }

    /// Release all held inputs via `IrRuntime::release_all_inputs` / `shutdown`,
    /// guaranteeing zero stuck keys on pause, window close, suspend, or exit.
    pub(super) fn release_all_inputs(&mut self, reason: MacroReleaseReason) -> usize {
        let count =
            if let (Ok(mut runtime), Ok(mut sink)) = (self.runtime.lock(), self.safe_sink.lock()) {
                if matches!(
                    reason,
                    MacroReleaseReason::Shutdown | MacroReleaseReason::WindowClose
                ) {
                    runtime.shutdown(&mut *sink).released_inputs.len()
                } else {
                    runtime.release_all_inputs(&mut *sink).released_inputs.len()
                }
            } else {
                0
            };
        self.last_release_note = Some(format!(
            "已释放全部按下输入（原因：{}，释放 {count} 项）。",
            reason.display_label()
        ));
        count
    }

    pub(super) fn release_handle(&self) -> impl Fn(MacroReleaseReason) + Send + Sync + 'static {
        let runtime = Arc::downgrade(&self.runtime);
        let safe_sink = Arc::downgrade(&self.safe_sink);
        move |reason| {
            let (Some(runtime), Some(safe_sink)) = (runtime.upgrade(), safe_sink.upgrade()) else {
                return;
            };
            if let (Ok(mut runtime), Ok(mut sink)) = (runtime.lock(), safe_sink.lock()) {
                if matches!(
                    reason,
                    MacroReleaseReason::Shutdown | MacroReleaseReason::WindowClose
                ) {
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
    /// On failure, **preserves** any previously compiled valid rules so users
    /// never lose working bindings because of a syntax or sandbox error.
    pub(super) fn finish_luau_compile(&mut self, id: &str, result: Result<MacroProgram, String>) {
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
                    preserved_previous_rules: preserved,
                };
                self.last_error = Some(error);
            }
        }
        self.recompute_resolution();
    }

    /// Load persisted `MacroLibraryEntry` records (visual program + compiled scripts).
    pub(super) fn replace_loaded_entries(&mut self, entries: Vec<MacroLibraryEntry>) {
        self.loaded_from_disk = true;
        for entry in entries {
            match entry.entry {
                MacroEntryKind::Visual { program } if entry.id == VISUAL_MACROS_ENTRY_ID => {
                    self.program = program;
                    self.selected_rule_id = self.program.rules.first().map(|r| r.id.clone());
                    self.onboard_slot = 0;
                }
                MacroEntryKind::LuauScript { .. } => {
                    self.ingest_library_entry(&entry);
                }
                MacroEntryKind::Visual { .. } => {}
            }
        }
        self.recompute_resolution();
    }

    /// Apply a persisted `MacroLibraryEntry` compile result loaded from disk.
    pub(super) fn ingest_library_entry(&mut self, entry: &MacroLibraryEntry) {
        if let MacroEntryKind::LuauScript {
            source,
            compiled_ir,
            compile_status,
        } = &entry.entry
        {
            let prev = self
                .scripts
                .iter()
                .find(|s| s.id == entry.id)
                .and_then(|s| s.last_valid_program.clone());
            let (last_valid_program, status) = match compile_status {
                MacroCompileStatus::Compiled => {
                    let next = compiled_ir.clone().or(prev);
                    let count = next.as_ref().map_or(0, |p| p.rules.len());
                    (next, LuauImportState::Compiled { rule_count: count })
                }
                MacroCompileStatus::Failed { error } => {
                    let preserved = compiled_ir.is_some() || prev.is_some();
                    (
                        compiled_ir.clone().or(prev),
                        LuauImportState::Failed {
                            error: error.clone(),
                            preserved_previous_rules: preserved,
                        },
                    )
                }
                MacroCompileStatus::Pending => {
                    (compiled_ir.clone().or(prev), LuauImportState::Pending)
                }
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
            self.recompute_resolution();
        }
    }

    pub(super) fn remove_script(&mut self, id: &str) -> bool {
        let before = self.scripts.len();
        self.scripts.retain(|s| s.id != id);
        let removed = self.scripts.len() != before;
        if removed {
            self.recompute_resolution();
        }
        removed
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
        program: Option<&MacroProgram>,
    ) -> MacroLibraryEntry {
        let (compiled_ir, compile_status) = match program {
            Some(prog) if prog.validate().is_ok() => {
                (Some(prog.clone()), MacroCompileStatus::Compiled)
            }
            Some(_) => (
                None,
                MacroCompileStatus::Failed {
                    error: "无法转换编译结果".into(),
                },
            ),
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

#[cfg(test)]
mod tests {
    use super::*;
    use rigpanel_platform::{
        BindingPermissions, CapabilityError, DeviceCategory, InputSurfaceSpec, InputTriggerSpec,
        PhysicalDeviceKey, TriggerSource,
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

    fn tap_a() -> MacroAction {
        MacroAction::Hid(MacroHidAction::KeyTap {
            input: CanonicalInputId::parse("KeyA").unwrap(),
            hold_ms: Some(10),
        })
    }

    #[test]
    fn vk_codes_and_invalid_rules_are_rejected_with_plain_chinese() {
        let mut state = MacrosState::new();
        let err = state
            .add_rule(
                "非法触发",
                "VK_F9",
                MacroTriggerMode::OnceOnPress,
                ExecutionPreference::OnboardOnly,
                vec![tap_a()],
            )
            .unwrap_err();
        assert!(err.contains("VK_F9"));
        assert!(err.contains("虚拟键码"));
        assert!(!err.contains("VK_*"));

        let err = state
            .add_rule(
                "十六进制触发",
                "0x41",
                MacroTriggerMode::OnceOnPress,
                ExecutionPreference::OnboardOnly,
                vec![tap_a()],
            )
            .unwrap_err();
        assert!(err.contains("十六进制"));

        let _ = state
            .add_rule(
                "未配对按键",
                "KeyR",
                MacroTriggerMode::OnceOnPress,
                ExecutionPreference::HostFallbackAllowed,
                vec![MacroAction::Hid(MacroHidAction::KeyDown {
                    input: CanonicalInputId::parse("KeyA").unwrap(),
                })],
            )
            .unwrap();
        assert!(state.validation_error.is_some());
        assert!(state.resolved.is_empty());

        state.program.rules.clear();
        let _ = state
            .add_rule(
                "零延迟循环",
                "KeyR",
                MacroTriggerMode::HoldRepeat,
                ExecutionPreference::HostFallbackAllowed,
                vec![tap_a()],
            )
            .unwrap();
        state.selected_rule_mut().unwrap().repeat_interval_ms = Some(0);
        state.selected_rule_mut().unwrap().actions =
            vec![MacroAction::Hid(MacroHidAction::KeyTap {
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
                ExecutionPreference::OnboardOnly,
                vec![tap_a()],
            )
            .unwrap();
        let r_device = state
            .add_rule(
                "耳放静音",
                "F10",
                MacroTriggerMode::OnceOnPress,
                ExecutionPreference::DeviceControlOnly,
                vec![MacrosState::device_patch_action("nicehck.pureaural")],
            )
            .unwrap();
        let r_host = state
            .add_rule(
                "主机模拟宏",
                "F9",
                MacroTriggerMode::OnceOnPress,
                ExecutionPreference::HostFallbackAllowed,
                vec![tap_a()],
            )
            .unwrap();
        let r_mixed = state
            .add_rule(
                "混合宏",
                "F8",
                MacroTriggerMode::OnceOnPress,
                ExecutionPreference::HostFallbackAllowed,
                vec![
                    tap_a(),
                    MacrosState::device_patch_action("nicehck.pureaural"),
                ],
            )
            .unwrap();
        let r_dormant = state
            .add_rule(
                "缺键编码器",
                "encoder_press:0",
                MacroTriggerMode::OnceOnPress,
                ExecutionPreference::HostFallbackAllowed,
                vec![tap_a()],
            )
            .unwrap();
        let r_blocked = state
            .add_rule(
                "受阻混合规则",
                "F12",
                MacroTriggerMode::OnceOnPress,
                ExecutionPreference::OnboardOnly,
                vec![
                    tap_a(),
                    MacrosState::device_patch_action("nicehck.pureaural"),
                ],
            )
            .unwrap();

        assert!(state.validation_error.is_none());
        let m_onboard = state.rule_meta(&r_onboard).unwrap();
        assert_eq!(m_onboard.status_pill, "运行中");
        assert_eq!(m_onboard.backend_badge, Some("板载固件"));
        assert!(!m_onboard.requires_anti_cheat_notice);
        assert!(state.selected_onboard_route().is_none());
        state.selected_rule_id = Some(r_onboard.clone());
        assert!(state.selected_onboard_route().is_some());

        let m_device = state.rule_meta(&r_device).unwrap();
        assert_eq!(m_device.backend_badge, Some("设备控制"));
        let m_host = state.rule_meta(&r_host).unwrap();
        assert_eq!(m_host.backend_badge, Some("主机模拟"));
        assert!(m_host.requires_anti_cheat_notice);
        let m_mixed = state.rule_meta(&r_mixed).unwrap();
        assert_eq!(m_mixed.backend_badge, Some("主机模拟 + 设备控制"));
        assert!(m_mixed.requires_anti_cheat_notice);

        let m_dormant = state.rule_meta(&r_dormant).unwrap();
        assert!(m_dormant.is_dormant);
        assert_eq!(m_dormant.status_pill, "缺键降级");
        assert_eq!(m_dormant.missing_input.as_deref(), Some("encoder_press:0"));

        let m_blocked = state.rule_meta(&r_blocked).unwrap();
        assert_eq!(m_blocked.status_pill, "条件受阻");
        assert!(
            m_blocked
                .recovery_hint
                .as_deref()
                .unwrap()
                .contains("不会静默回退至主机模拟")
        );

        let _ = state.set_foreground_paused(true);
        assert_eq!(state.rule_meta(&r_host).unwrap().status_pill, "策略暂停");
        assert_eq!(state.rule_meta(&r_mixed).unwrap().status_pill, "策略暂停");
        assert_eq!(state.rule_meta(&r_onboard).unwrap().status_pill, "运行中");
        assert_eq!(state.rule_meta(&r_device).unwrap().status_pill, "运行中");

        let _ = state.set_global_paused(true, Some(MacroReleaseReason::GlobalPause));
        assert_eq!(state.rule_meta(&r_onboard).unwrap().status_pill, "策略暂停");
        assert!(
            state
                .last_release_note
                .as_deref()
                .unwrap()
                .contains("全局暂停")
        );
        assert!(
            !state
                .last_release_note
                .as_deref()
                .unwrap()
                .contains("global_pause")
        );
    }

    #[test]
    fn capability_unsupported_and_spec_exceeded_format_without_debug_or_jargon() {
        let mut device_names = BTreeMap::new();
        device_names.insert("test.dac".into(), "PureAural 解码耳放".into());

        let (title, recovery) = format_block_reason(
            &BlockReason::CapabilityUnsupported {
                device: LogicalDeviceId::new("test.dac"),
                capability: CapabilityId::MouseDpiActive,
            },
            &device_names,
        );
        assert!(title.contains("PureAural 解码耳放"));
        assert!(!title.contains("test.dac"));
        assert!(title.contains(rigpanel_presentation::capability(
            CapabilityId::MouseDpiActive
        )));
        assert!(recovery.contains("不会静默回退至主机模拟"));

        let (fallback_title, _) = format_block_reason(
            &BlockReason::DeviceTargetUnavailable(LogicalDeviceId::new("unknown.device")),
            &device_names,
        );
        assert!(fallback_title.contains("unknown.device"));

        let (title, _) = format_block_reason(
            &BlockReason::OnboardUnavailable(OnboardIncompatibility::SpecExceeded(
                CapabilityError::ConstraintViolation,
            )),
            &device_names,
        );
        assert!(!title.contains("ConstraintViolation"));
        assert!(!title.contains("[onboard_macro]"));
    }

    #[test]
    fn macro_set_assigned_scripts_are_gated_out_of_always_active_programs() {
        use rigpanel_platform::{ForegroundEvent, ForegroundLinkageEngine, LinkageRule};
        use std::time::{Duration, Instant};

        let make_program = |id: &str, trigger: &str| MacroProgram {
            ir_version: MACRO_IR_VERSION,
            name: id.into(),
            description: None,
            rules: vec![MacroRule {
                id: id.into(),
                name: id.into(),
                trigger: CanonicalInputId::parse(trigger).unwrap(),
                modifiers: Vec::new(),
                layer: None,
                trigger_mode: MacroTriggerMode::OnceOnPress,
                repeat_interval_ms: None,
                repeat_count: None,
                preference: Some(ExecutionPreference::HostFallbackAllowed),
                actions: vec![tap_a()],
            }],
        };

        let fps_prog = make_program("fps-rule", "F9");
        let global_prog = make_program("global-rule", "F10");
        let rule = LinkageRule {
            id: "r-fps".into(),
            name: "FPS 规则".into(),
            process_names: vec!["fps.exe".into()],
            priority: 100,
            profile_id: None,
            macro_set_id: Some("fps-set".into()),
            pause_host_macros: false,
            enabled: true,
        };
        let assigned = assigned_macro_set_ids(std::slice::from_ref(&rule), &[]);
        assert!(assigned.contains("fps-set"));

        let entries = vec![
            MacrosState::make_demo_entry("fps-set", "fps.macro.luau", "return {}", Some(&fps_prog)),
            MacrosState::make_demo_entry(
                "global-set",
                "global.macro.luau",
                "return {}",
                Some(&global_prog),
            ),
        ];
        let (always, sets) = partition_library_entries(&entries, &assigned);
        assert_eq!(always.len(), 1);
        assert_eq!(always[0].name, "global-rule");
        assert_eq!(sets.len(), 2);

        let mut state = MacrosState::new();
        state.replace_loaded_entries(entries);
        state.set_assigned_macro_sets(assigned);
        assert_eq!(state.active_programs().len(), 1);
        assert_eq!(state.active_programs()[0].name, "global-rule");
        assert_eq!(state.compiled_macro_sets().len(), 2);

        // Verify selection gating with ForegroundLinkageEngine:
        // inactive when no matching rule is focused, active once fps.exe wins.
        let mut engine = ForegroundLinkageEngine::new();
        let mut exec = crate::panel::profiles::state::OfflineFixtureExecutor;
        engine.set_rules(vec![rule], &mut exec);
        assert_eq!(engine.active_macro_set(), None);

        let t0 = Instant::now();
        engine.on_event(
            ForegroundEvent::FocusChanged {
                pid: 10,
                executable: "fps.exe".into(),
            },
            t0,
            &mut exec,
        );
        let _ = engine.advance_to(t0 + Duration::from_millis(300), &mut exec);
        assert_eq!(engine.active_macro_set(), Some("fps-set"));
        let active_set_prog = sets
            .iter()
            .find(|(id, _)| Some(id.as_str()) == engine.active_macro_set())
            .map(|(_, p)| p);
        assert_eq!(active_set_prog.map(|p| p.name.as_str()), Some("fps-rule"));
    }

    #[test]
    fn luau_import_failed_reload_preserves_previously_valid_rules_and_resolves() {
        let mut state = MacrosState::new();
        let valid_program = MacroProgram {
            ir_version: MACRO_IR_VERSION,
            name: "脚本宏".into(),
            description: None,
            rules: vec![MacroRule {
                id: "s1".into(),
                name: "脚本按键".into(),
                trigger: CanonicalInputId::parse("F9").unwrap(),
                modifiers: Vec::new(),
                layer: None,
                trigger_mode: MacroTriggerMode::OnceOnPress,
                repeat_interval_ms: None,
                repeat_count: None,
                preference: Some(ExecutionPreference::HostFallbackAllowed),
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
        assert!(state.resolved_scripts.contains_key("demo"));
        assert_eq!(state.active_programs().len(), 1);

        state.begin_luau_import(
            "demo".into(),
            "demo.macro.luau".into(),
            "os.execute('x')".into(),
            None,
        );
        state.finish_luau_compile("demo", Err("脚本编译未通过".into()));
        assert_eq!(
            state.scripts[0].last_valid_program.as_ref(),
            Some(&valid_program)
        );
        assert!(matches!(
            &state.scripts[0].status,
            LuauImportState::Failed {
                preserved_previous_rules: true,
                ..
            }
        ));
        assert_eq!(state.active_programs().len(), 1);

        assert!(state.remove_script("demo"));
        assert!(state.scripts.is_empty());
        assert!(state.resolved_scripts.is_empty());
    }

    #[test]
    fn release_all_inputs_uses_typed_reason_labels() {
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

        let _ = state.release_all_inputs(MacroReleaseReason::Shutdown);
        let note = state.last_release_note.as_deref().unwrap();
        assert!(note.contains("原因：程序退出"));
        assert!(!note.contains("exit"));
    }

    #[test]
    fn flash_notice_never_leaks_internal_names() {
        let notice = flash_notice_from_result(
            0,
            Ok(OnboardFlashResult {
                rule_id: "r1".into(),
                target: LogicalDeviceId::new("test.mouse"),
                slot: 0,
                outcome: ApplyOutcome::not_executed("missing GrantClass::Onboard permission"),
                failure_action: Some(OnboardFailureAction {
                    error: CapabilityError::PermissionDenied,
                    fallback_to_host: false,
                    message: "refusing fallback to HostOSBackend".into(),
                }),
            }),
        );
        assert_eq!(notice.title, "板载宏未执行");
        assert!(!notice.detail.contains("GrantClass"));
        assert!(!notice.detail.contains("HostOSBackend"));
        assert!(notice.detail.contains("不会回退到主机模拟"));

        let worker_leak = flash_notice_from_result(
            0,
            Ok(OnboardFlashResult {
                rule_id: "r2".into(),
                target: LogicalDeviceId::new("test.mouse"),
                slot: 0,
                outcome: ApplyOutcome::not_executed("失败：rigpanel-worker 进程未响应"),
                failure_action: None,
            }),
        );
        assert!(!worker_leak.detail.contains("rigpanel-worker"));
    }

    #[test]
    fn step_crud_and_reorder_update_rule_deterministically() {
        let mut state = MacrosState::new();
        let id = state
            .add_rule(
                "步序测试",
                "F9",
                MacroTriggerMode::OnceOnPress,
                ExecutionPreference::HostFallbackAllowed,
                vec![
                    tap_a(),
                    MacroAction::Hid(MacroHidAction::Delay { ms: 25 }),
                    MacrosState::sample_layer_action(1, LayerActionKind::Momentary),
                    MacrosState::sample_switch_profile_action("work-office"),
                ],
            )
            .unwrap();
        assert_eq!(state.program.rules[0].actions.len(), 4);
        assert!(state.move_selected_step_up(1));
        assert!(matches!(
            state.program.rules[0].actions[0],
            MacroAction::Hid(MacroHidAction::Delay { ms: 25 })
        ));
        assert!(state.move_selected_step_down(0));
        assert!(matches!(
            state.program.rules[0].actions[1],
            MacroAction::Hid(MacroHidAction::Delay { ms: 25 })
        ));
        assert!(state.remove_step_from_selected(3));
        assert_eq!(state.program.rules[0].actions.len(), 3);
        assert!(state.delete_rule(&id));
        assert!(state.program.rules.is_empty());
    }
}
