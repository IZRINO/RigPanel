//! Pure serde DTO mirrors for `rigpanel_plugin_api::macro_ir` types that
//! are not directly re-exported from `rigpanel_platform`.
//!
//! Validation and binding/planning ALWAYS delegate to the real platform
//! types (`MacroLibraryEntry::validate()` and `BindingResolver::resolve()`)
//! via JSON round-trip so schema drift is impossible.

#[cfg(test)]
use rigpanel_platform::MacroEntryKind;
use rigpanel_platform::{
    BindingResolver, CanonicalInputId, CapabilityId, DeviceCategory, LogicalDeviceId,
    MACRO_LIBRARY_SCHEMA_VERSION, MacroHidAction, MacroLibraryEntry, MacroTriggerMode,
    PatchSelector, ResolvedRule, ResolverContext,
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum ExecutionPreferenceDraft {
    OnboardOnly,
    PreferOnboard,
    DeviceControlOnly,
    HostFallbackAllowed,
}

impl ExecutionPreferenceDraft {
    pub(super) const ALL: [Self; 4] = [
        Self::OnboardOnly,
        Self::PreferOnboard,
        Self::DeviceControlOnly,
        Self::HostFallbackAllowed,
    ];

    pub(super) const fn label(self) -> &'static str {
        match self {
            Self::OnboardOnly => "仅板载固件",
            Self::PreferOnboard => "优先板载固件",
            Self::DeviceControlOnly => "仅设备控制",
            Self::HostFallbackAllowed => "允许主机模拟",
        }
    }

    pub(super) const fn short_code(self) -> &'static str {
        match self {
            Self::OnboardOnly => "onboard_only",
            Self::PreferOnboard => "prefer_onboard",
            Self::DeviceControlOnly => "device_control_only",
            Self::HostFallbackAllowed => "host_fallback_allowed",
        }
    }

    pub(super) const fn may_use_host_os(self) -> bool {
        matches!(self, Self::PreferOnboard | Self::HostFallbackAllowed)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DeviceTargetMatcherDraft {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) logical_device_id: Option<LogicalDeviceId>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) plugin_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(super) category: Option<DeviceCategory>,
}

#[allow(clippy::enum_variant_names)]
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum MacroLayerActionDraft {
    LayerMomentary { layer: u16 },
    LayerToggle { layer: u16 },
    LayerSet { layer: u16 },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum MacroControlValueDraft {
    Bool(bool),
    Integer(i64),
    Choice(String),
    Delta { delta: i64 },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum MacroDeviceControlActionDraft {
    DevicePatch {
        target: DeviceTargetMatcherDraft,
        capability: CapabilityId,
        #[serde(default)]
        selector: Option<PatchSelector>,
        value: MacroControlValueDraft,
    },
    SwitchProfile {
        profile_id: String,
    },
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum MacroActionDraft {
    Hid(MacroHidAction),
    Layer(MacroLayerActionDraft),
    DeviceControl(MacroDeviceControlActionDraft),
}

impl MacroActionDraft {
    pub(super) fn summary(&self) -> String {
        match self {
            Self::Hid(action) => match action {
                MacroHidAction::KeyDown { input } => {
                    format!("按下键 {}", input.as_str())
                }
                MacroHidAction::KeyUp { input } => {
                    format!("抬起键 {}", input.as_str())
                }
                MacroHidAction::KeyTap { input, hold_ms } => match hold_ms {
                    Some(ms) => format!("轻按键 {}（{ms} ms）", input.as_str()),
                    None => format!("轻按键 {}", input.as_str()),
                },
                MacroHidAction::MouseDown { input } => {
                    format!("鼠标按下 {}", input.as_str())
                }
                MacroHidAction::MouseUp { input } => {
                    format!("鼠标抬起 {}", input.as_str())
                }
                MacroHidAction::MouseClick { input, hold_ms } => match hold_ms {
                    Some(ms) => format!("鼠标点击 {}（{ms} ms）", input.as_str()),
                    None => format!("鼠标点击 {}", input.as_str()),
                },
                MacroHidAction::MouseMoveRel { dx, dy } => {
                    format!("相对移动 ({dx}, {dy})")
                }
                MacroHidAction::MouseWheel { delta_x, delta_y } => {
                    format!("滚轮 ({delta_x}, {delta_y})")
                }
                MacroHidAction::Delay { ms } => format!("延时 {ms} ms"),
            },
            Self::Layer(action) => match action {
                MacroLayerActionDraft::LayerMomentary { layer } => format!("按住切层 L{layer}"),
                MacroLayerActionDraft::LayerToggle { layer } => format!("切换图层 L{layer}"),
                MacroLayerActionDraft::LayerSet { layer } => format!("设为基底层 L{layer}"),
            },
            Self::DeviceControl(action) => match action {
                MacroDeviceControlActionDraft::DevicePatch {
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
                        MacroControlValueDraft::Bool(v) => v.to_string(),
                        MacroControlValueDraft::Integer(v) => v.to_string(),
                        MacroControlValueDraft::Choice(v) => v.clone(),
                        MacroControlValueDraft::Delta { delta } => format!("Δ{delta:+}"),
                    };
                    format!(
                        "设备控制 {target_name} · {} = {val_str}",
                        capability.as_str()
                    )
                }
                MacroDeviceControlActionDraft::SwitchProfile { profile_id } => {
                    format!("切换配置 {profile_id}")
                }
            },
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MacroRuleDraft {
    pub(super) id: String,
    pub(super) name: String,
    pub(super) trigger: CanonicalInputId,
    #[serde(default)]
    pub(super) modifiers: Vec<CanonicalInputId>,
    #[serde(default)]
    pub(super) layer: Option<u16>,
    pub(super) trigger_mode: MacroTriggerMode,
    #[serde(default)]
    pub(super) repeat_interval_ms: Option<u32>,
    #[serde(default)]
    pub(super) repeat_count: Option<u16>,
    #[serde(default)]
    pub(super) preference: Option<ExecutionPreferenceDraft>,
    pub(super) actions: Vec<MacroActionDraft>,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MacroProgramDraft {
    pub(super) ir_version: u16,
    pub(super) name: String,
    #[serde(default)]
    pub(super) description: Option<String>,
    pub(super) rules: Vec<MacroRuleDraft>,
}

impl MacroProgramDraft {
    pub(super) fn to_platform_entry(
        &self,
        id: &str,
        title: &str,
    ) -> Result<MacroLibraryEntry, String> {
        let json = serde_json::json!({
            "schema_version": MACRO_LIBRARY_SCHEMA_VERSION,
            "id": id,
            "name": title,
            "entry": {
                "kind": "visual",
                "program": self,
            }
        });
        let entry: MacroLibraryEntry =
            serde_json::from_value(json).map_err(|err| format!("IR 结构无效：{err}"))?;
        entry
            .validate()
            .map_err(|err| format!("IR 校验未通过：{err}"))?;
        Ok(entry)
    }

    #[cfg(test)]
    pub(super) fn from_library_entry(entry: &MacroLibraryEntry) -> Result<Self, String> {
        let json = serde_json::to_value(entry).map_err(|err| format!("IR 序列化失败：{err}"))?;
        let program = match entry.entry {
            MacroEntryKind::Visual { .. } => json
                .get("entry")
                .and_then(|e| e.get("program"))
                .cloned()
                .ok_or_else(|| "缺少 visual program 字段".to_owned())?,
            MacroEntryKind::LuauScript { .. } => json
                .get("entry")
                .and_then(|e| e.get("compiled_ir"))
                .filter(|v| !v.is_null())
                .cloned()
                .ok_or_else(|| "脚本尚无已编译的有效 IR".to_owned())?,
        };
        serde_json::from_value(program).map_err(|err| format!("IR 解析失败：{err}"))
    }

    pub(super) fn resolve_with(&self, ctx: &ResolverContext) -> Result<Vec<ResolvedRule>, String> {
        let entry = self.to_platform_entry("active-editor", &self.name)?;
        let Some(program) = entry.active_program() else {
            return Err("当前宏程序未包含可执行规则。".into());
        };
        Ok(BindingResolver::resolve(program, ctx))
    }
}
