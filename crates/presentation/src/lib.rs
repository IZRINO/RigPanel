//! Shared display text for the two clients. This module performs no I/O.
use rigpanel_platform::{
    AmplifierMode, CapabilityError as Error, CapabilityId, Connection, DigitalFilter,
    EndpointCounts, FirmwareVersion, Inspection, ModelRow, Observation, OutputGain, Reason,
    Setting,
};

pub fn connection(row: &ModelRow) -> String {
    let label = match row.connection {
        Connection::UsbTypeCAudioBox => "USB Type-C 音频盒",
        Connection::Usb => "USB",
    };
    if row.connected_count > 1 {
        format!("{label} × {}", row.connected_count)
    } else {
        label.into()
    }
}

pub fn plugin_name(row: &ModelRow) -> String {
    format!(
        "{} · {}",
        row.short_name,
        capability(row.inspect_capability)
    )
}

pub fn capability(id: CapabilityId) -> &'static str {
    match id {
        CapabilityId::AudioEndpointInventory => "音频端点检查",
        CapabilityId::DeviceFirmwareVersion => "固件版本检查",
        CapabilityId::AudioDeviceVolume => "设备音量",
        CapabilityId::AudioOutputGain => "输出增益",
        CapabilityId::AudioAmplifierMode => "功放工作模式",
        CapabilityId::AudioDigitalFilter => "数字滤波器",
        CapabilityId::AudioMicGain => "麦克风增益",
        CapabilityId::AudioChannelBalance => "左右声道平衡",
        CapabilityId::AudioPeq => "参数均衡器",
        CapabilityId::AudioOutputVolume => "播放音量",
        CapabilityId::AudioMicTest => "麦克风测试",
    }
}

pub fn setting(value: &Setting) -> String {
    match value {
        Setting::DeviceVolume(percent) => format!("{percent}%"),
        Setting::OutputGain(gain) => match gain {
            OutputGain::Low => "低",
            OutputGain::Medium => "中",
            OutputGain::High => "高",
        }
        .into(),
        Setting::AmplifierMode(mode) => match mode {
            AmplifierMode::ClassH => "CLASS-H",
            AmplifierMode::ClassAb => "CLASS-AB",
        }
        .into(),
        Setting::DigitalFilter(filter) => match filter {
            DigitalFilter::FastLl => "FAST-LL",
            DigitalFilter::FastPc => "FAST-PC",
            DigitalFilter::SlowLl => "SLOW-LL",
            DigitalFilter::SlowPc => "SLOW-PC",
            DigitalFilter::NonOversampling => "NON-OS",
        }
        .into(),
        Setting::MicGain(db) => format!("{db} dB"),
        Setting::ChannelBalance(0) => "居中".into(),
        Setting::ChannelBalance(position) => {
            let side = if *position < 0 { "左" } else { "右" };
            format!("{side} {}", position.unsigned_abs())
        }
        Setting::Peq(curve) => format!("{} 段，全局增益 {} dB", curve.bands.len(), curve.preamp_db),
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
        AudioEndpointInventory => ("音频盒", "端点已枚举不等于能够出声。"),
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
                format!("播放 {}，录音 {}", counts.playback, counts.capture)
            }
            (AudioEndpointInventory, Observation::Unknown(Reason::IncompleteInventory)) => {
                "端点状态未知".into()
            }
            (AudioEndpointInventory, Observation::Unavailable(Reason::Disconnected)) => {
                "端点不可用".into()
            }
            (DeviceFirmwareVersion, Observation::Known(value)) => {
                let version = FirmwareVersion::try_from(value)?;
                format!("固件版本 {}", version.as_str())
            }
            (DeviceFirmwareVersion, Observation::Unknown(reason)) => {
                let detail = match reason {
                    Reason::ControlCollectionUnverified => "控制接口未核实",
                    Reason::ControlCollectionAmbiguous => "控制接口不唯一",
                    Reason::InvalidReadback => "设备回复无效",
                    Reason::NoResponse => "设备未回复",
                    Reason::ReadFailed => "设备读取失败",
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
        Error::InvalidDescriptor => "能力声明无效",
        Error::ConstraintViolation => "设备返回值不符合能力约束",
        Error::PermissionDenied => "没有本次操作的授权；请先安装匹配的插件",
        Error::GrantUnavailable => "本地插件授权记录无效或无法读取；未运行插件",
        Error::TargetInvalid => "目标设备已断开或失效",
        Error::TargetAmbiguous => "无法确认目标设备",
        Error::UnsupportedFirmware => "当前固件未通过写入兼容性检查",
        Error::UnsafeWrite => "无法核实设置的编码或恢复条件",
        Error::Busy => "该设备正在处理另一项操作",
        Error::ExternalChange => "设备设置已变化，请重新读取",
        Error::UnsupportedCapability => "未声明此能力或不在随附插件目录中",
        Error::UnsupportedOperation => "此能力不支持该操作",
        Error::ReadbackMismatch => "设备读回值不一致",
        Error::CleanupPending => "未能确认工作进程已退出；请关闭 RigPanel 后重试",
        Error::EnumerationFailed => "Windows 设备枚举失败",
        Error::InvalidResponse | Error::ResponseTooLarge => "工作进程返回了无效数据",
        Error::UnsupportedPlatform => "设备操作仅支持 Windows",
        Error::WorkerFailed => "设备已断开、授权已移除，或 Windows 无法读取设备；请刷新后重试",
        Error::WorkerIo => "无法启动工作进程或与它通信",
        Error::WorkerExited => "工作进程已异常退出；可以手动重试",
        Error::TimedOut => "操作超时。可以重新连接设备并重试",
        Error::SettingsStorage => "无法读取或保存本地预设",
        Error::InvalidPreset => "预设名称、说明或曲线参数无效",
        Error::DuplicatePreset => "已有同名的自定义预设",
        Error::PresetNotFound => "该自定义预设已不存在",
        Error::PresetSource => "无法获取或验证官方预设",
    }
}

pub fn platform_error(err: rigpanel_platform::PlatformError) -> &'static str {
    use rigpanel_platform::PlatformError::*;
    match err {
        Worker(cause) => error(cause),
        DiscoveryFormat => "无法识别设备发现结果",
        CatalogMismatch => "设备目录与发现结果不匹配",
        UnknownPlugin => "不在随附插件目录中",
        NoConnectedMatch => "这项插件没有匹配的已连接设备；请刷新",
        MissingLocalData => "缺少当前用户的本地数据目录",
        InvalidGrant => "本地插件授权记录无效；未运行插件",
        ReadGrant => "无法读取本地插件授权",
        RemoveGrant => "无法移除本地插件授权",
        CreateGrantDir => "无法创建用户插件目录",
        SaveGrant => "无法保存本地插件授权",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rigpanel_platform::ObservedState;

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
                "设备 1：固件版本 0.10；设备 2：固件版本未知（控制接口未核实）；",
                "设备 3：固件版本未知（控制接口不唯一）；设备 4：固件版本未知（设备回复无效）；",
                "设备 5：固件版本未知（设备未回复）；设备 6：固件版本未知（设备读取失败）；",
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
            "音频盒 1：播放 0，录音 1；音频盒 2：端点状态未知；音频盒 3：端点不可用。端点已枚举不等于能够出声。"
        );
    }
}
