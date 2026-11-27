//! Shared display text for the two clients. This module performs no I/O.
use rigpanel_platform::{
    CapabilityError as Error, CapabilityId, Connection, EndpointCounts, Inspection, ModelRow,
    Observation,
};

pub fn connection(row: &ModelRow) -> String {
    let label = match row.connection {
        Connection::UsbTypeCAudioBox => "USB Type-C 音频盒",
    };
    if row.connected_count > 1 {
        format!("{label} × {}", row.connected_count)
    } else {
        label.into()
    }
}

pub fn plugin_name(row: &ModelRow) -> String {
    let label = match row.inspect_capability {
        CapabilityId::AudioEndpointInventory => "音频端点检查",
        CapabilityId::AudioOutputVolume => "播放音量",
        CapabilityId::AudioMicTest => "麦克风测试",
    };
    format!("{} · {label}", row.short_name)
}

pub fn inspection(report: &Inspection) -> Result<String, Error> {
    let mut rows = Vec::with_capacity(report.observations.len());
    for (i, state) in report.observations.iter().enumerate() {
        if state.capability != CapabilityId::AudioEndpointInventory {
            return Err(Error::UnsupportedCapability);
        }
        let value = match &state.result {
            Observation::Known(value) => {
                let counts = EndpointCounts::try_from(value)?;
                format!("播放 {}，录音 {}", counts.playback, counts.capture)
            }
            Observation::Unknown(_) => "端点状态未知".into(),
            Observation::Unavailable(_) => "端点不可用".into(),
        };
        rows.push(format!("音频盒 {}：{value}", i + 1));
    }
    let limit = if report.total > rows.len() {
        format!("（仅列前 {} 个）", rows.len())
    } else {
        String::new()
    };
    Ok(format!(
        "{}{limit}。端点已枚举不等于能够出声。",
        rows.join("；")
    ))
}

pub fn error(error: Error) -> &'static str {
    match error {
        Error::InvalidDescriptor => "能力声明无效",
        Error::ConstraintViolation => "设备返回值不符合能力约束",
        Error::PermissionDenied => "没有本次操作的授权；请先安装匹配的插件",
        Error::GrantUnavailable => "本地插件授权记录无效或无法读取；未运行插件",
        Error::TargetInvalid => "目标设备已断开或失效",
        Error::TargetAmbiguous => "无法确认目标设备",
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
    use rigpanel_platform::{ObservedState, Reason};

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
