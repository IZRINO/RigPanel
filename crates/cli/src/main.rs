mod direct;
mod hid;
mod plugin;

use rigpanel_platform::{
    CapabilityError, CapabilityId, CustomValue, PatchSelector, PlatformContext, Setting,
};
use rigpanel_presentation as text;
use std::{
    ffi::OsString,
    io::{self, Write},
    process::ExitCode,
};

const HELP: &str = "RigPanel · Windows 10 / 11 外设诊断\n\
    scan                列出已导入插件与匹配状态\n\
    grant-direct <插件 ID> --sha256 <完整指纹> --allow <类别,类别>  交互确认外部插件社区直通授权\n\
    inspect|settings <插件 ID> --direct-hid --sha256 <完整指纹>  显式使用已授权社区直通\n\
    remove <插件 ID>     撤销授权，无须连接设备\n\
    plugin check <路径> [--log-level <级别>]  离线检查 Luau 插件\n\
    plugin test <路径> --fixture <JSON 路径> [--trace] [--log-level <级别>]  离线验证插件编解码\n\
    plugin watch <路径> [--fixture <JSON 路径>] [--no-trace] [--log-level <级别>]  监听并重跑离线校验\n\
    plugin source --help  离线制品描述、目录签名和快照校验\n\
    hid list [--toml]   枚举 HID 集合元数据";

fn run(args: &[OsString], ctx: Option<&PlatformContext>) -> Result<(), String> {
    match args {
        [] => println!("{HELP}"),
        [cmd] if cmd == "--help" || cmd == "-h" => println!("{HELP}"),
        [cmd] if cmd == "scan" => {
            let ctx = ctx.ok_or_else(|| {
                text::platform_error(rigpanel_platform::PlatformError::MissingLocalData)
            })?;
            let panel = rigpanel_platform::refresh_with(ctx).map_err(text::platform_error)?;
            if panel.devices.is_empty() {
                println!("未发现已导入的设备插件。");
            }
            for row in panel.devices {
                println!(
                    "{} | {} | {} | {} | {}",
                    row.plugin_id,
                    row.name,
                    text::connection(&row),
                    if row.connected { "在线" } else { "离线" },
                    if text::plugin_permissions(row.direct_permissions).is_empty() {
                        "未授权"
                    } else {
                        "已授权直通"
                    }
                );
                if let Some(hash) = &row.content_sha256 {
                    let capabilities = row
                        .declared_capabilities
                        .iter()
                        .map(|id| id.as_str())
                        .collect::<Vec<_>>()
                        .join(", ");
                    let available = text::plugin_permissions(row.direct_available).join("、");
                    let granted = text::plugin_permissions(row.direct_permissions).join("、");
                    println!(
                        "  content_sha256: {hash} | 声明能力：{capabilities} | 直通可授权：{} | 已允许：{}",
                        if available.is_empty() {
                            "无".into()
                        } else {
                            available
                        },
                        if granted.is_empty() {
                            "无".into()
                        } else {
                            granted
                        }
                    );
                }
            }
        }
        [cmd, _id] if cmd == "install" => {
            return Err(
                "随附插件已退役；外部插件请导入后运行 grant-direct <插件 ID> --sha256 <完整指纹> --allow <类别,类别>"
                    .into(),
            );
        }
        [cmd, _id, flag, _sha] if cmd == "install" && flag == "--sha256" => {
            return Err(
                "外部插件不再支持 install --sha256，请改用 grant-direct <插件 ID> --sha256 <完整指纹> --allow <类别,类别>"
                    .into(),
            );
        }
        [cmd, id] if cmd == "remove" => {
            let id = id.to_str().ok_or(HELP)?;
            let ctx = ctx.ok_or_else(|| {
                text::platform_error(rigpanel_platform::PlatformError::MissingLocalData)
            })?;
            rigpanel_platform::set_installed_with(ctx, id, false).map_err(text::platform_error)?;
            println!("已撤销插件授权");
        }
        [cmd, _id] if cmd == "inspect" => {
            return Err(
                "随附插件已退役；请改用 inspect <插件 ID> --direct-hid --sha256 <完整指纹>".into(),
            );
        }
        [cmd, _id] if cmd == "grant-read" => {
            return Err(
                "随附插件已退役；请改用 grant-direct <插件 ID> --sha256 <完整指纹> --allow <类别,类别>"
                    .into(),
            );
        }
        [cmd, _id] if cmd == "settings" => {
            return Err(
                "随附插件已退役；请改用 settings <插件 ID> --direct-hid --sha256 <完整指纹>".into(),
            );
        }
        [cmd, id, hash_flag, sha, allow_flag, allow]
            if cmd == "grant-direct" && hash_flag == "--sha256" && allow_flag == "--allow" =>
        {
            let ctx = ctx.ok_or_else(|| {
                text::platform_error(rigpanel_platform::PlatformError::MissingLocalData)
            })?;
            direct::grant(
                ctx,
                id.to_str().ok_or(HELP)?,
                sha.to_str().ok_or(HELP)?,
                allow.to_str().ok_or(HELP)?,
            )?;
        }
        [cmd, id, direct_flag, hash_flag, sha]
            if (cmd == "inspect" || cmd == "settings")
                && direct_flag == "--direct-hid"
                && hash_flag == "--sha256" =>
        {
            let ctx = ctx.ok_or_else(|| {
                text::platform_error(rigpanel_platform::PlatformError::MissingLocalData)
            })?;
            let (id, sha) = (id.to_str().ok_or(HELP)?, sha.to_str().ok_or(HELP)?);
            if cmd == "inspect" {
                let result = rigpanel_platform::inspect_direct_with_context(ctx, id, sha)
                    .and_then(|report| text::inspection(&report));
                println!("{}", result.map_err(text::error)?);
            } else {
                show_settings(
                    rigpanel_platform::controls_direct_with(ctx, id, sha).map_err(text::error)?,
                )?;
            }
        }
        [cmd, args @ ..] if cmd == "plugin" => plugin::run(args, ctx)?,
        [cmd, args @ ..] if cmd == "hid" => hid::run(args)?,
        _ => return Err(HELP.into()),
    }
    Ok(())
}

fn show_settings(controls: rigpanel_platform::Controls) -> Result<(), String> {
    let mut incomplete = write_standard_settings(&controls.readings, &mut io::stdout().lock())
        .expect("failed printing to stdout");
    incomplete |= write_indexed_settings(&controls.indexed_readings, &mut io::stdout().lock())
        .expect("failed printing to stdout");
    if !controls.custom_readings.is_empty() {
        println!("插件专属设置");
        for (key, reading) in &controls.custom_readings {
            let descriptor = controls
                .custom_descriptor(key)
                .ok_or("缺少插件专属设置声明")?;
            let label = &descriptor.label;
            let id = &key.id;
            match reading {
                Ok(value) => {
                    let display = text::custom_setting(descriptor, value);
                    if let CustomValue::Choice(choice) = value {
                        println!("{label} (setting.{id})：{display} ({choice})");
                    } else {
                        println!("{label} (setting.{id})：{display}");
                    }
                }
                Err(error) => {
                    incomplete = true;
                    println!("{label} (setting.{id})：{}", text::error(*error));
                }
            }
        }
    }
    if incomplete {
        return Err("部分设备设置未能读取".into());
    }
    Ok(())
}

fn selector_label(selector: &PatchSelector) -> String {
    match selector {
        PatchSelector::Stage { index } => format!("档 {}", index + 1),
        PatchSelector::Profile { index } => format!("配置 {}", index + 1),
        PatchSelector::Band { index } => format!("频段 {}", index + 1),
        PatchSelector::Layer { index } => format!("层 {}", index + 1),
        PatchSelector::MacroSlot { slot, .. } => format!("槽位 {}", slot + 1),
        PatchSelector::Trigger { input, .. } => text::input_label(input),
    }
}

fn write_indexed_settings(
    readings: &[(
        CapabilityId,
        PatchSelector,
        Result<Setting, CapabilityError>,
    )],
    out: &mut impl Write,
) -> io::Result<bool> {
    let mut incomplete = false;
    for (id, selector, reading) in readings {
        let label = text::capability(*id);
        let scope = selector_label(selector);
        let value = match reading {
            Ok(value) => text::setting(value),
            Err(error) => {
                incomplete = true;
                text::error(*error).into()
            }
        };
        writeln!(out, "{label} ({scope})：{value}")?;
    }
    Ok(incomplete)
}

fn write_standard_settings(
    readings: &[(CapabilityId, Result<Setting, CapabilityError>)],
    out: &mut impl Write,
) -> io::Result<bool> {
    let mut incomplete = false;
    for (id, reading) in readings {
        let label = text::capability(*id);
        let value = match reading {
            Ok(value) => text::setting(value),
            Err(error) => {
                incomplete = true;
                text::error(*error).into()
            }
        };
        writeln!(out, "{label}：{value}")?;
    }
    Ok(incomplete)
}

fn main() -> ExitCode {
    let local_app_data = std::env::var_os("LOCALAPPDATA");
    let platform_ctx = local_app_data
        .as_deref()
        .and_then(|base| PlatformContext::from_local_app_data(base).ok());
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    match run(&args, platform_ctx.as_ref()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            match args.as_slice() {
                [cmd, action, ..] if cmd == "plugin" && action == "watch" => {
                    plugin::report_watch_error(err);
                }
                _ => {
                    let _ = writeln!(io::stderr().lock(), "{err}");
                }
            }
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn settings_stdout_preserves_microphone_gain_readbacks() {
        for (reading, expected) in [
            (Ok(Setting::MicGainHalfDb(0)), "0 dB"),
            (Ok(Setting::MicGainHalfDb(-3)), "-1.5 dB"),
            (Ok(Setting::MicGainHalfDb(0)), "0 dB"),
            (Ok(Setting::MicGainHalfDb(-1)), "-0.5 dB"),
            (Ok(Setting::MicGainHalfDb(3)), "+1.5 dB"),
            (
                Err(CapabilityError::InvalidResponse),
                "设备返回了无法识别的数据",
            ),
        ] {
            let mut stdout = Vec::new();
            let incomplete = reading.is_err();
            assert_eq!(
                write_standard_settings(&[(CapabilityId::AudioMicGain, reading)], &mut stdout)
                    .unwrap(),
                incomplete
            );
            assert_eq!(
                String::from_utf8(stdout).unwrap(),
                format!("麦克风增益：{expected}\n")
            );
        }
    }

    #[test]
    fn indexed_settings_stdout_formats_stage_and_asymmetric_dpi() {
        use rigpanel_platform::Value;
        use std::collections::BTreeMap;

        let dpi = |x: i64, y: i64| {
            let mut map = BTreeMap::new();
            map.insert("x".into(), Value::Integer(x));
            map.insert("y".into(), Value::Integer(y));
            Setting::from_value(CapabilityId::MouseDpiStage, &Value::Record(map)).unwrap()
        };
        let mut stdout = Vec::new();
        let incomplete = write_indexed_settings(
            &[
                (
                    CapabilityId::MouseDpiStage,
                    PatchSelector::Stage { index: 0 },
                    Ok(dpi(1600, 1600)),
                ),
                (
                    CapabilityId::MouseDpiStage,
                    PatchSelector::Stage { index: 1 },
                    Ok(dpi(1600, 1800)),
                ),
                (
                    CapabilityId::MouseDpiStage,
                    PatchSelector::Stage { index: 2 },
                    Err(CapabilityError::UnsupportedCapability),
                ),
            ],
            &mut stdout,
        )
        .unwrap();
        assert!(incomplete);
        assert_eq!(
            String::from_utf8(stdout).unwrap(),
            "DPI 档位 (档 1)：1600 DPI\nDPI 档位 (档 2)：1600 / 1800 DPI\nDPI 档位 (档 3)：这台设备不支持此功能\n"
        );
    }
}
