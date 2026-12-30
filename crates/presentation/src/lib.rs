//! Shared display text for the two clients. This module performs no I/O.
use rigpanel_platform::{
    AmplifierMode, CapabilityError as Error, CapabilityId, Connection, CustomValue, DigitalFilter,
    EndpointCounts, ExtendedInputKind, ExternalMatch, ExternalSetting, FirmwareVersion, Inspection,
    MacroOpKind, MacroTriggerMode, ModelRow, MouseProfile, Observation, OutputGain, PatchSelector,
    PresetSource, Reason, Setting, TriggerSource, Unit, ValueSpecView,
};

mod offline_trace;
pub use offline_trace::offline_hid_trace_line;

pub fn connection(row: &ModelRow) -> String {
    let label = connection_label(row.connection);
    if row.connected_count > 1 {
        format!("{label} ×{}", row.connected_count)
    } else {
        label.into()
    }
}

pub fn connection_label(connection: Connection) -> &'static str {
    match connection {
        Connection::UsbTypeCAudioBox => "USB 音频盒",
        Connection::UsbTypeC => "USB-C",
        Connection::Usb => "USB",
        Connection::Wireless24g => "2.4G 无线",
        Connection::Ble => "蓝牙",
    }
}

pub fn external_match_targets(
    matches: &[ExternalMatch],
    fallback_vid: u16,
    fallback_pid: u16,
    fallback_connection: Connection,
) -> String {
    if matches.is_empty() {
        format!(
            "{fallback_vid:04X}:{fallback_pid:04X} · {}",
            connection_label(fallback_connection)
        )
    } else {
        matches
            .iter()
            .map(|item| {
                format!(
                    "{:04X}:{:04X} · {}",
                    item.vid,
                    item.pid,
                    connection_label(item.connection)
                )
            })
            .collect::<Vec<_>>()
            .join(" / ")
    }
}

pub fn trigger_source_label(source: TriggerSource) -> &'static str {
    match source {
        TriggerSource::StandardHid => "标准按键",
        TriggerSource::VendorReport => "扩展上报",
    }
}

pub fn surface_view_label(view_id: &str) -> String {
    match view_id {
        "top" => "俯视图".into(),
        "side" => "侧视图".into(),
        "front" => "正视图".into(),
        "bottom" => "底视图".into(),
        "left" => "左侧视图".into(),
        "right" => "右侧视图".into(),
        "rear" | "back" => "后视图".into(),
        other => other.into(),
    }
}

pub fn macro_trigger_mode_label(mode: MacroTriggerMode) -> &'static str {
    match mode {
        MacroTriggerMode::OnceOnPress => "按下触发一次",
        MacroTriggerMode::HoldRepeat => "按住循环重复",
        MacroTriggerMode::ToggleRepeat => "点击切换重复",
        MacroTriggerMode::ToggleAnyKey => "任意键停止重复",
        MacroTriggerMode::RepeatCount => "指定次数重复",
        MacroTriggerMode::WhileHeld => "按住持续生效",
        MacroTriggerMode::OnRelease => "松开时触发",
    }
}

pub fn macro_op_label(op: MacroOpKind) -> &'static str {
    match op {
        MacroOpKind::KeyDown => "按键按下",
        MacroOpKind::KeyUp => "按键抬起",
        MacroOpKind::KeyTap => "轻按按键",
        MacroOpKind::MouseDown => "鼠标按下",
        MacroOpKind::MouseUp => "鼠标抬起",
        MacroOpKind::MouseClick => "鼠标点击",
        MacroOpKind::MouseMoveRel => "相对移动",
        MacroOpKind::MouseWheel => "滚轮滚动",
        MacroOpKind::Delay => "延时",
    }
}

pub fn format_micrometer_mm(um: i64) -> String {
    let sign = if um < 0 { "-" } else { "" };
    let abs = um.unsigned_abs();
    let whole = abs / 1000;
    let hundredths = (abs % 1000) / 10;
    format!("{sign}{whole}.{hundredths:02} mm")
}

pub fn choice_display_label(capability: CapabilityId, raw: &str) -> String {
    match capability {
        CapabilityId::MousePollingRate | CapabilityId::KeyboardPollingRate => {
            if let Some(hz) = rigpanel_platform::parse_physical_choice(capability, raw) {
                format!("{hz} Hz")
            } else {
                raw.into()
            }
        }
        CapabilityId::MouseDebounce | CapabilityId::MouseBhopDelay => {
            if let Some(ms) = rigpanel_platform::parse_physical_choice(capability, raw) {
                format!("{ms} ms")
            } else {
                raw.into()
            }
        }
        CapabilityId::PowerSleepTimeout => {
            if let Some(secs) = rigpanel_platform::parse_physical_choice(capability, raw) {
                if secs == 0 {
                    "永不休眠".into()
                } else if secs >= 60 && secs % 60 == 0 {
                    format!("{} 分钟", secs / 60)
                } else {
                    format!("{secs} 秒")
                }
            } else {
                raw.into()
            }
        }
        CapabilityId::MouseLod => {
            if let Some(mm) = raw.strip_suffix("mm") {
                format!("{mm} mm")
            } else {
                raw.into()
            }
        }
        CapabilityId::DeviceActiveProfile => {
            if let Some(idx) = rigpanel_platform::parse_physical_choice(capability, raw) {
                format!("配置 {idx}")
            } else {
                raw.into()
            }
        }
        _ => raw.into(),
    }
}

pub fn mouse_profile(profile: &MouseProfile) -> String {
    match profile {
        MouseProfile::Number(number) => format!("配置 {number}"),
        MouseProfile::Label(label) => label.clone(),
    }
}

pub fn selector_label(selector: &PatchSelector) -> String {
    match selector {
        PatchSelector::Stage { index } => format!("档 {}", usize::from(*index) + 1),
        PatchSelector::Profile { index } => format!("配置 {}", usize::from(*index) + 1),
        PatchSelector::Band { index } => format!("频段 {}", usize::from(*index) + 1),
        PatchSelector::Layer { index } => format!("层 {}", usize::from(*index) + 1),
        PatchSelector::MacroSlot { slot, profile } => match profile {
            Some(profile) => format!(
                "配置 {} · 槽位 {}",
                usize::from(*profile) + 1,
                usize::from(*slot) + 1
            ),
            None => format!("槽位 {}", usize::from(*slot) + 1),
        },
        PatchSelector::Trigger {
            input,
            profile,
            layer,
        } => {
            let label = input_label(input);
            match (profile, layer) {
                (Some(profile), Some(layer)) => format!(
                    "配置 {} · 层 {} · {label}",
                    usize::from(*profile) + 1,
                    usize::from(*layer) + 1
                ),
                (Some(profile), None) => format!("配置 {} · {label}", usize::from(*profile) + 1),
                (None, Some(layer)) => format!("层 {} · {label}", usize::from(*layer) + 1),
                (None, None) => label,
            }
        }
    }
}

pub fn preset_source(source: PresetSource) -> &'static str {
    match source {
        PresetSource::LocalCustom => "本机自定义",
        PresetSource::Plugin => "插件附带",
    }
}

#[cfg(test)]
mod preset_source_tests {
    use super::preset_source;
    use rigpanel_platform::PresetSource;

    #[test]
    fn package_presets_have_a_source_distinct_from_user_presets() {
        assert_eq!(preset_source(PresetSource::Plugin), "插件附带");
        assert_eq!(preset_source(PresetSource::LocalCustom), "本机自定义");
    }
}

pub fn capability(id: CapabilityId) -> &'static str {
    match id {
        CapabilityId::AudioEndpointInventory => "播放与麦克风",
        CapabilityId::DeviceFirmwareVersion => "固件版本",
        CapabilityId::PowerBattery => "设备电量",
        CapabilityId::AudioDeviceVolume => "设备音量",
        CapabilityId::AudioDeviceMute => "设备静音",
        CapabilityId::AudioOutputGain => "输出增益",
        CapabilityId::AudioAmplifierMode => "功放模式",
        CapabilityId::AudioDigitalFilter => "数字滤波器",
        CapabilityId::AudioMicGain => "麦克风增益",
        CapabilityId::AudioChannelBalance => "左右声道平衡",
        CapabilityId::AudioPeq => "均衡器",
        CapabilityId::AudioOutputVolume => "播放音量",
        CapabilityId::AudioMicTest => "麦克风测试",
        CapabilityId::MouseDpiStage => "DPI 档位",
        CapabilityId::MouseDpiActive => "当前 DPI 档",
        CapabilityId::MousePollingRate => "鼠标回报率",
        CapabilityId::MouseLod => "静默高度",
        CapabilityId::MouseDebounce => "按键防抖",
        CapabilityId::MouseRemap => "鼠标改键",
        CapabilityId::MouseMotionSync => "移动同步",
        CapabilityId::MouseAngleSnap => "直线修正",
        CapabilityId::MouseRippleControl => "波纹修正",
        CapabilityId::MouseSensorAngle => "传感器旋转",
        CapabilityId::MouseSensorMode => "传感器模式",
        CapabilityId::MouseBhopDelay => "滚轮防误触",
        CapabilityId::KeyboardActuation => "触发行程",
        CapabilityId::KeyboardRapidTrigger => "快速触发",
        CapabilityId::KeyboardDeadZone => "上下死区",
        CapabilityId::KeyboardSocd => "反向急停优先",
        CapabilityId::KeyboardPollingRate => "键盘回报率",
        CapabilityId::KeyboardRemap => "键盘改键",
        CapabilityId::PowerSleepTimeout => "休眠时间",
        CapabilityId::DeviceActiveProfile => "板载配置档",
        CapabilityId::LightingEffect => "灯效模式",
        CapabilityId::MacroOnboard => "板载宏",
    }
}

pub fn plugin_permissions(
    permissions: rigpanel_platform::plugin_management::PluginPermissions,
) -> Vec<&'static str> {
    [
        (permissions.inspect, "检查设备状态"),
        (permissions.settings.read, "读取设备设置"),
        (permissions.background_battery, "后台读取电量"),
        (permissions.settings.adjust, "修改设备设置"),
        (permissions.settings.onboard, "保存设置到设备"),
    ]
    .into_iter()
    .filter_map(|(allowed, label)| allowed.then_some(label))
    .collect()
}

pub fn offline_plugin_error(error: Error) -> &'static str {
    match error {
        Error::InvalidDescriptor => "脚本未提供有效的插件脚本入口，请检查脚本和清单",
        Error::ConstraintViolation => "测试配置或脚本返回结果不符合声明的范围",
        Error::InvalidResponse => "结果和测试配置的预期不一致",
        Error::TimedOut => "离线检查超时，请检查脚本是否能正常结束",
        Error::CleanupPending => "离线检查未正常结束，请重启 RigPanel 后再试",
        Error::WorkerFailed | Error::WorkerIo | Error::WorkerExited => {
            "离线检查中断，请重试或检查插件脚本"
        }
        cause => self::error(cause),
    }
}

pub fn setting(value: &Setting) -> String {
    match value {
        Setting::DeviceVolume(percent) => format!("{percent}%"),
        Setting::DeviceMute(muted) => if *muted { "静音" } else { "未静音" }.into(),
        Setting::OutputGain(gain) => match gain {
            OutputGain::Low => "低",
            OutputGain::Medium => "中",
            OutputGain::High => "高",
        }
        .into(),
        Setting::AmplifierMode(mode) => match mode {
            AmplifierMode::ClassH => "Class H",
            AmplifierMode::ClassAb => "Class AB",
        }
        .into(),
        Setting::DigitalFilter(filter) => match filter {
            DigitalFilter::FastLl => "Fast LL",
            DigitalFilter::FastPc => "Fast PC",
            DigitalFilter::SlowLl => "Slow LL",
            DigitalFilter::SlowPc => "Slow PC",
            DigitalFilter::NonOversampling => "NOS",
        }
        .into(),
        Setting::MicGain(db) => half_decibel(i64::from(*db) * 2),
        Setting::MicGainHalfDb(ticks) => half_decibel(i64::from(*ticks)),
        Setting::ChannelBalance(0) => "居中".into(),
        Setting::ChannelBalance(position) => {
            let side = if *position < 0 { "左" } else { "右" };
            format!("{side} {}", position.unsigned_abs())
        }
        Setting::Peq(curve) => format!("{} 段，全局增益 {} dB", curve.bands.len(), curve.preamp_db),
        Setting::Canonical { capability, value } => match value {
            rigpanel_platform::Value::Bool(true) => "开启".into(),
            rigpanel_platform::Value::Bool(false) => "关闭".into(),
            rigpanel_platform::Value::Integer(number) => match capability {
                CapabilityId::MousePollingRate | CapabilityId::KeyboardPollingRate => {
                    format!("{number} Hz")
                }
                CapabilityId::MouseDebounce | CapabilityId::MouseBhopDelay => {
                    format!("{number} ms")
                }
                CapabilityId::MouseSensorAngle => format!("{number}°"),
                CapabilityId::PowerSleepTimeout => format!("{number} s"),
                CapabilityId::KeyboardActuation | CapabilityId::KeyboardDeadZone => {
                    format!("{number} µm")
                }
                _ => number.to_string(),
            },
            rigpanel_platform::Value::Choice(choice) => choice.clone(),
            rigpanel_platform::Value::FirmwareVersion(version) => version.clone(),
            rigpanel_platform::Value::TriggerBinding(binding) => match binding {
                rigpanel_platform::TriggerBindingValue::Disabled => "已禁用".into(),
                rigpanel_platform::TriggerBindingValue::Passthrough => "默认".into(),
                rigpanel_platform::TriggerBindingValue::Input { input } => input_label(input),
                rigpanel_platform::TriggerBindingValue::MacroSlot { slot } => {
                    format!("板载宏槽位 {}", usize::from(*slot) + 1)
                }
                rigpanel_platform::TriggerBindingValue::LayerMomentary { layer } => {
                    format!("瞬时层 {}", usize::from(*layer) + 1)
                }
                rigpanel_platform::TriggerBindingValue::LayerToggle { layer } => {
                    format!("切换层 {}", usize::from(*layer) + 1)
                }
            },
            rigpanel_platform::Value::OnboardMacro(ir) => {
                format!("{} 步动作", ir.events.len())
            }
            rigpanel_platform::Value::Record(_) => {
                if let Some((x, y)) = value.as_dpi_stage() {
                    if x == y {
                        format!("{x} DPI")
                    } else {
                        format!("{x} / {y} DPI")
                    }
                } else {
                    "结构化设置".into()
                }
            }
            rigpanel_platform::Value::HalfDecibel(ticks) => half_decibel(i64::from(*ticks)),
            rigpanel_platform::Value::Peq(curve) => {
                format!("{} 段，全局增益 {} dB", curve.bands.len(), curve.preamp_db)
            }
            rigpanel_platform::Value::List(items) => format!("{} 项", items.len()),
        },
    }
}

pub fn input_label(input: &rigpanel_platform::CanonicalInputId) -> String {
    let id = input.as_str();
    let label = match id {
        "mouse_left" => "左键",
        "mouse_right" => "右键",
        "mouse_middle" => "中键",
        "mouse_back" => "后退",
        "mouse_forward" => "前进",
        "wheel_up" => "滚轮上",
        "wheel_down" => "滚轮下",
        "wheel_left" => "滚轮左",
        "wheel_right" => "滚轮右",
        "Enter" => "回车",
        "Escape" => "退出键",
        "Backspace" => "退格",
        "Tab" => "制表键",
        "Space" => "空格",
        "CapsLock" => "大写锁定",
        "LeftCtrl" => "左 Ctrl",
        "RightCtrl" => "右 Ctrl",
        "LeftShift" => "左 Shift",
        "RightShift" => "右 Shift",
        "LeftAlt" => "左 Alt",
        "RightAlt" => "右 Alt",
        "LeftMeta" => "左系统键",
        "RightMeta" => "右系统键",
        "ArrowUp" => "方向键上",
        "ArrowDown" => "方向键下",
        "ArrowLeft" => "方向键左",
        "ArrowRight" => "方向键右",
        "Home" => "Home",
        "End" => "End",
        "PageUp" => "Page Up",
        "PageDown" => "Page Down",
        "Insert" => "Insert",
        "Delete" => "Delete",
        "PrintScreen" => "截屏键",
        "ScrollLock" => "滚动锁定",
        "Pause" => "暂停键",
        "Minus" => "-",
        "Equal" => "=",
        "BracketLeft" => "[",
        "BracketRight" => "]",
        "Backslash" => "\\",
        "Semicolon" => ";",
        "Quote" => "'",
        "Backquote" => "`",
        "Comma" => ",",
        "Period" => ".",
        "Slash" => "/",
        "NumpadEnter" => "小键盘回车",
        "NumpadAdd" => "小键盘 +",
        "NumpadSubtract" => "小键盘 -",
        "NumpadMultiply" => "小键盘 *",
        "NumpadDivide" => "小键盘 /",
        "NumpadDecimal" => "小键盘 .",
        "MediaPlayPause" => "播放/暂停",
        "MediaStop" => "停止播放",
        "MediaNextTrack" => "下一曲",
        "MediaPrevTrack" => "上一曲",
        "VolumeUp" => "音量加",
        "VolumeDown" => "音量减",
        "VolumeMute" => "静音",
        _ => {
            if let Some(rest) = id.strip_prefix("Key") {
                return rest.into();
            }
            if let Some(rest) = id.strip_prefix("Digit") {
                return rest.into();
            }
            if let Some(rest) = id.strip_prefix("Numpad") {
                return format!("小键盘 {rest}");
            }
            if let Some(extended) = input.extended_kind() {
                return match extended {
                    ExtendedInputKind::MouseAux(index) => format!("辅助键 {index}"),
                    ExtendedInputKind::DeviceAux(index) => format!("设备键 {index}"),
                    ExtendedInputKind::EncoderCw(index) => format!("编码器 {index} 顺时针"),
                    ExtendedInputKind::EncoderCcw(index) => format!("编码器 {index} 逆时针"),
                    ExtendedInputKind::EncoderPress(index) => format!("编码器 {index} 按下"),
                };
            }
            return id.into();
        }
    };
    label.into()
}

fn half_decibel(ticks: i64) -> String {
    if ticks == 0 {
        return "0 dB".into();
    }
    let sign = if ticks < 0 { '-' } else { '+' };
    let magnitude = ticks.unsigned_abs();
    let whole = magnitude / 2;
    let fraction = if magnitude.is_multiple_of(2) {
        ""
    } else {
        ".5"
    };
    format!("{sign}{whole}{fraction} dB")
}

pub fn custom_setting(descriptor: &ExternalSetting, value: &CustomValue) -> String {
    match value {
        CustomValue::Bool(true) => "开启".into(),
        CustomValue::Bool(false) => "关闭".into(),
        CustomValue::Choice(id) => descriptor
            .options()
            .iter()
            .find(|option| option.id == *id)
            .map_or_else(|| "未知档位".into(), |option| option.label.clone()),
        CustomValue::Integer(value) => {
            if let ValueSpecView::Integer {
                unit: Unit::HalfDecibel,
                ..
            } = descriptor.value_spec()
            {
                return half_decibel(i64::from(*value));
            }
            let suffix = match descriptor.value_spec() {
                ValueSpecView::Integer { unit, .. } => match unit {
                    Unit::Percent => "%",
                    Unit::Permille => "‰",
                    Unit::Decibel => " dB",
                    Unit::Hertz => " Hz",
                    Unit::Millisecond => " ms",
                    Unit::Second => " s",
                    Unit::Degree => "°",
                    Unit::Dpi => " DPI",
                    Unit::Micrometer => " µm",
                    _ => "",
                },
                _ => "",
            };
            format!("{value}{suffix}")
        }
    }
}

pub fn inspection(report: &Inspection) -> Result<String, Error> {
    use CapabilityId::{AudioEndpointInventory, DeviceFirmwareVersion};
    let capability = report
        .observations
        .first()
        .ok_or(Error::InvalidResponse)?
        .capability;
    let (device, note) = match capability {
        AudioEndpointInventory => ("音频盒", "此结果不代表声音或麦克风正常。"),
        DeviceFirmwareVersion => ("设备", ""),
        _ => return Err(Error::UnsupportedCapability),
    };
    let mut rows = Vec::with_capacity(report.observations.len());
    for (i, state) in report.observations.iter().enumerate() {
        if state.capability != capability {
            return Err(Error::InvalidResponse);
        }
        let value = match (capability, &state.result) {
            (AudioEndpointInventory, Observation::Known(value)) => {
                let counts = EndpointCounts::try_from(value)?;
                format!("播放 {}，麦克风 {}", counts.playback, counts.capture)
            }
            (AudioEndpointInventory, Observation::Unknown(Reason::IncompleteInventory)) => {
                "未能确认播放与麦克风数量".into()
            }
            (AudioEndpointInventory, Observation::Unavailable(Reason::Disconnected)) => {
                "设备已断开".into()
            }
            (DeviceFirmwareVersion, Observation::Known(value)) => {
                let version = FirmwareVersion::try_from(value)?;
                format!("固件版本 {}", version.as_str())
            }
            (DeviceFirmwareVersion, Observation::Unknown(reason)) => {
                let detail = match reason {
                    Reason::ControlCollectionUnverified => "无法确认设备连接",
                    Reason::ControlCollectionAmbiguous => "存在多个连接，无法确定目标",
                    Reason::InvalidReadback => "设备返回了无法识别的数据",
                    Reason::NoResponse => "设备未回复",
                    Reason::ReadFailed => "无法读取设备",
                    _ => return Err(Error::InvalidResponse),
                };
                format!("固件版本未知（{detail}）")
            }
            (DeviceFirmwareVersion, Observation::Unavailable(Reason::Disconnected)) => {
                "设备已断开".into()
            }
            _ => return Err(Error::InvalidResponse),
        };
        rows.push(format!("{device} {}：{value}", i + 1));
    }
    let limit = if report.total > rows.len() {
        format!("（仅列前 {} 个）", rows.len())
    } else {
        String::new()
    };
    Ok(format!("{}{limit}。{note}", rows.join("；")))
}

pub fn error(error: Error) -> &'static str {
    match error {
        Error::InvalidDescriptor => "设备设置无法显示，请更新 RigPanel 后重试",
        Error::ConstraintViolation => "设置超出设备支持的范围，请重新读取或调整参数",
        Error::PermissionDenied => "未开启这项权限，请检查设备的权限与安全设置",
        Error::GrantUnavailable => "无法读取设备权限，请停用后重新启用设备",
        Error::TargetInvalid => "设备已断开或连接已变化，请重新连接后再读取",
        Error::TargetAmbiguous => "无法确定要操作哪台设备，请只连接一台同型号设备后重试",
        Error::UnsupportedFirmware => "当前固件仅支持查看，暂不支持修改",
        Error::UnsafeWrite => "无法安全写入这项设置，请重新读取设备后再试",
        Error::Busy => "设备正在处理另一项操作，请稍后重试",
        Error::ExternalChange => "设备设置已变化，请重新读取",
        Error::UnsupportedCapability => "这台设备不支持此功能",
        Error::UnsupportedOperation => "设备不支持这项操作",
        Error::ReadbackMismatch => "设备当前值与请求值不一致，请重新读取确认",
        Error::Unconfirmed => "无法确认设备当前状态，请手动重新读取设备设置",
        Error::CleanupPending => "设备通信未正常结束，请重启 RigPanel 后再试",
        Error::EnumerationFailed => "Windows 未能找到设备列表，请刷新后重试",
        Error::InvalidResponse | Error::ResponseTooLarge => "设备返回了无法识别的数据",
        Error::UnsupportedPlatform => "设备操作仅支持 Windows",
        Error::WorkerFailed => "未能读取设备，请确认连接和权限后刷新",
        Error::WorkerIo | Error::WorkerExited => "与设备通信中断，请重试",
        Error::TimedOut => "设备未及时响应，请重新连接后重试",
        Error::SettingsStorage => "无法读取或保存本地预设，请检查本机存储后重试",
        Error::InvalidPreset => "预设名称、说明或曲线参数有误，请调整后重试",
        Error::DuplicatePreset => "已有同名预设，请换个名称",
        Error::PresetNotFound => "这套预设已不存在，请重新选择",
    }
}

pub fn platform_error(err: rigpanel_platform::PlatformError) -> &'static str {
    use rigpanel_platform::PlatformError::*;
    match err {
        Worker(cause) => error(cause),
        DiscoveryFormat => "无法识别设备列表，请刷新后重试",
        CatalogMismatch => "无法确认设备型号，请刷新后重试",
        PluginInventory => "无法读取本机插件列表，请刷新后重试",
        UnknownPlugin => "当前版本不支持这台设备",
        NoConnectedMatch => "未找到这台设备，请确认连接后刷新",
        MissingLocalData => "找不到本机设置目录，无法更改设备权限",
        InvalidGrant => "设备权限记录有误，请停用后重新启用",
        ReadGrant => "无法读取设备权限，请刷新后重试",
        RemoveGrant => "未能关闭设备权限，请重试",
        CreateGrantDir | SaveGrant => "未能保存设备权限，请检查本机存储后重试",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rigpanel_platform::ObservedState;

    #[test]
    fn microphone_gain_readback_displays_signed_decibels_and_unsigned_zero() {
        for (value, expected) in [
            (Setting::MicGainHalfDb(0), "0 dB"),
            (Setting::MicGain(0), "0 dB"),
            (Setting::MicGainHalfDb(-3), "-1.5 dB"),
            (Setting::MicGainHalfDb(3), "+1.5 dB"),
            (Setting::MicGainHalfDb(-1), "-0.5 dB"),
            (Setting::MicGainHalfDb(1), "+0.5 dB"),
            (Setting::MicGainHalfDb(6), "+3 dB"),
            (Setting::MicGain(-3), "-3 dB"),
            (Setting::MicGain(3), "+3 dB"),
        ] {
            assert_eq!(setting(&value), expected, "{value:?}");
        }
    }

    #[test]
    fn fixed_inspection_remains_visible_when_settings_are_revoked() {
        use rigpanel_platform::{ControlPermissions, plugin_management::PluginPermissions};
        let revoked_settings = PluginPermissions {
            inspect: true,
            settings: ControlPermissions::default(),
            background_battery: false,
        };
        let nothing = PluginPermissions::default();
        assert_eq!(plugin_permissions(revoked_settings), ["检查设备状态"]);
        assert!(plugin_permissions(nothing).is_empty());
    }

    #[test]
    fn both_clients_show_the_exact_firmware_version_and_different_readback_failures() {
        let observations = [
            Observation::Known(FirmwareVersion::parse("0.10").unwrap().into()),
            Observation::Unknown(Reason::ControlCollectionUnverified),
            Observation::Unknown(Reason::ControlCollectionAmbiguous),
            Observation::Unknown(Reason::InvalidReadback),
            Observation::Unknown(Reason::NoResponse),
            Observation::Unknown(Reason::ReadFailed),
            Observation::Unavailable(Reason::Disconnected),
        ]
        .map(|result| ObservedState {
            capability: CapabilityId::DeviceFirmwareVersion,
            selector: None,
            result,
        })
        .to_vec();
        let report = Inspection {
            total: observations.len(),
            observations,
        };
        assert_eq!(
            inspection(&report).unwrap(),
            concat!(
                "设备 1：固件版本 0.10；设备 2：固件版本未知（无法确认设备连接）；",
                "设备 3：固件版本未知（存在多个连接，无法确定目标）；",
                "设备 4：固件版本未知（设备返回了无法识别的数据）；",
                "设备 5：固件版本未知（设备未回复）；设备 6：固件版本未知（无法读取设备）；",
                "设备 7：设备已断开。"
            )
        );
    }

    #[test]
    fn both_clients_show_zero_unknown_and_unavailable_without_claiming_audio_health() {
        let observations = [
            Observation::Known(
                EndpointCounts {
                    playback: 0,
                    capture: 1,
                }
                .into(),
            ),
            Observation::Unknown(Reason::IncompleteInventory),
            Observation::Unavailable(Reason::Disconnected),
        ]
        .map(|result| ObservedState {
            capability: CapabilityId::AudioEndpointInventory,
            selector: None,
            result,
        })
        .to_vec();
        let report = Inspection {
            total: 3,
            observations,
        };
        assert_eq!(
            inspection(&report).unwrap(),
            "音频盒 1：播放 0，麦克风 1；音频盒 2：未能确认播放与麦克风数量；音频盒 3：设备已断开。此结果不代表声音或麦克风正常。"
        );
    }

    #[test]
    fn communication_errors_explain_what_to_do_without_internal_terms() {
        assert_eq!(
            error(Error::CleanupPending),
            "设备通信未正常结束，请重启 RigPanel 后再试"
        );
        assert_eq!(error(Error::WorkerExited), "与设备通信中断，请重试");
        assert_eq!(error(Error::WorkerIo), error(Error::WorkerExited));
        assert_eq!(error(Error::InvalidResponse), "设备返回了无法识别的数据");
        assert_eq!(
            error(Error::ResponseTooLarge),
            error(Error::InvalidResponse)
        );
        assert_ne!(error(Error::TargetInvalid), error(Error::ExternalChange));
        assert_ne!(
            error(Error::PermissionDenied),
            error(Error::UnsupportedFirmware)
        );
    }

    #[test]
    fn custom_half_decibel_setting_formats_signed_physical_db() {
        assert_eq!(half_decibel(0), "0 dB");
        assert_eq!(half_decibel(-3), "-1.5 dB");
        assert_eq!(half_decibel(3), "+1.5 dB");
        assert_eq!(half_decibel(6), "+3 dB");
    }

    #[test]
    fn connections_use_identifiable_names() {
        assert_eq!(connection_label(Connection::UsbTypeC), "USB-C");
        assert_eq!(connection_label(Connection::UsbTypeCAudioBox), "USB 音频盒");
        assert_eq!(connection_label(Connection::Usb), "USB");
    }

    #[test]
    fn trigger_binding_input_uses_localized_labels() {
        let format_input = |id: &str| {
            let value = rigpanel_platform::Setting::Canonical {
                capability: CapabilityId::MouseRemap,
                value: rigpanel_platform::Value::TriggerBinding(
                    rigpanel_platform::TriggerBindingValue::Input {
                        input: rigpanel_platform::CanonicalInputId::parse(id).unwrap(),
                    },
                ),
            };
            setting(&value)
        };
        assert_eq!(format_input("mouse_back"), "后退");
        assert_eq!(format_input("mouse_aux:1"), "辅助键 1");
        assert_eq!(format_input("LeftCtrl"), "左 Ctrl");
        assert_eq!(format_input("KeyA"), "A");
        assert_eq!(format_input("encoder_cw:2"), "编码器 2 顺时针");
    }

    #[test]
    fn shared_mouse_profile_selector_and_match_targets_format_cleanly() {
        assert_eq!(mouse_profile(&MouseProfile::Number(2)), "配置 2");
        assert_eq!(mouse_profile(&MouseProfile::Label("FPS".into())), "FPS");
        assert_eq!(selector_label(&PatchSelector::Stage { index: 1 }), "档 2");
        assert_eq!(
            selector_label(&PatchSelector::MacroSlot {
                slot: 0,
                profile: None,
            }),
            "槽位 1"
        );
        assert_eq!(
            selector_label(&PatchSelector::MacroSlot {
                slot: 0,
                profile: Some(0),
            }),
            "配置 1 · 槽位 1"
        );
        assert_eq!(
            selector_label(&PatchSelector::Trigger {
                input: rigpanel_platform::CanonicalInputId::parse("mouse_back").unwrap(),
                profile: None,
                layer: None,
            }),
            "后退"
        );
        assert_eq!(
            selector_label(&PatchSelector::Trigger {
                input: rigpanel_platform::CanonicalInputId::parse("mouse_back").unwrap(),
                profile: Some(1),
                layer: None,
            }),
            "配置 2 · 后退"
        );
        assert_eq!(
            selector_label(&PatchSelector::Trigger {
                input: rigpanel_platform::CanonicalInputId::parse("mouse_back").unwrap(),
                profile: None,
                layer: Some(2),
            }),
            "层 3 · 后退"
        );
        assert_eq!(
            selector_label(&PatchSelector::Trigger {
                input: rigpanel_platform::CanonicalInputId::parse("mouse_back").unwrap(),
                profile: Some(0),
                layer: Some(1),
            }),
            "配置 1 · 层 2 · 后退"
        );
        assert_eq!(
            setting(&Setting::Canonical {
                capability: CapabilityId::MouseRemap,
                value: rigpanel_platform::Value::TriggerBinding(
                    rigpanel_platform::TriggerBindingValue::MacroSlot { slot: 0 },
                ),
            }),
            "板载宏槽位 1"
        );
        assert_eq!(
            setting(&Setting::Canonical {
                capability: CapabilityId::KeyboardRemap,
                value: rigpanel_platform::Value::TriggerBinding(
                    rigpanel_platform::TriggerBindingValue::LayerMomentary { layer: 1 },
                ),
            }),
            "瞬时层 2"
        );
        assert_eq!(
            setting(&Setting::Canonical {
                capability: CapabilityId::KeyboardRemap,
                value: rigpanel_platform::Value::TriggerBinding(
                    rigpanel_platform::TriggerBindingValue::LayerToggle { layer: 2 },
                ),
            }),
            "切换层 3"
        );
        let mut dpi = std::collections::BTreeMap::new();
        dpi.insert("x".into(), rigpanel_platform::Value::Integer(800));
        dpi.insert("y".into(), rigpanel_platform::Value::Integer(800));
        assert_eq!(
            setting(&Setting::Canonical {
                capability: CapabilityId::MouseDpiStage,
                value: rigpanel_platform::Value::Record(dpi.clone()),
            }),
            "800 DPI"
        );
        dpi.insert("y".into(), rigpanel_platform::Value::Integer(1600));
        assert_eq!(
            setting(&Setting::Canonical {
                capability: CapabilityId::MouseDpiStage,
                value: rigpanel_platform::Value::Record(dpi.clone()),
            }),
            "800 / 1600 DPI"
        );
        dpi.insert("extra".into(), rigpanel_platform::Value::Integer(1));
        assert_eq!(
            setting(&Setting::Canonical {
                capability: CapabilityId::MouseDpiStage,
                value: rigpanel_platform::Value::Record(dpi),
            }),
            "结构化设置"
        );
        let matches = [
            ExternalMatch::new(0x373B, 0x11D8, Connection::Wireless24g),
            ExternalMatch::new(0x373B, 0x11E3, Connection::Usb),
        ];
        assert_eq!(
            external_match_targets(&matches, 0x373B, 0x11E3, Connection::Usb),
            "373B:11D8 · 2.4G 无线 / 373B:11E3 · USB"
        );
        assert_eq!(
            external_match_targets(&[], 0xF102, 0xAA77, Connection::UsbTypeC),
            "F102:AA77 · USB-C"
        );
    }
}
