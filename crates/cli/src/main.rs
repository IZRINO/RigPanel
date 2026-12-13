mod direct;
mod hid;
mod plugin;

use rigpanel_platform::{CapabilityError, CapabilityId, CustomValue, GrantClass, Setting};
use rigpanel_presentation as text;
use std::{
    ffi::OsString,
    io::{self, Write},
    process::ExitCode,
};

const HELP: &str = "RigPanel · Windows 11 外设诊断\n\
    scan                列出设备和本地插件（不安装）\n\
    install <插件 ID>    选装已连接设备的随附插件\n\
    inspect <插件 ID>    运行已选装随附插件的只读检查\n\
    grant-read <插件 ID> 授权读取随附设备设置\n\
    grant-direct <插件 ID> --sha256 <完整指纹> --allow <类别,类别>  交互确认外部插件社区直通授权\n\
    settings <插件 ID>   读取当前随附设备设置\n\
    inspect|settings <插件 ID> --direct-hid --sha256 <完整指纹>  显式使用已授权社区直通\n\
    remove <插件 ID>     撤销授权，无须连接设备\n\
    plugin check <路径> [--log-level <级别>]  离线检查 Luau 插件\n\
    plugin test <路径> --fixture <JSON 路径> [--trace] [--log-level <级别>]  离线验证插件编解码\n\
    plugin watch <路径> [--fixture <JSON 路径>] [--no-trace] [--log-level <级别>]  监听并重跑离线校验\n\
    plugin source --help  离线制品描述、目录签名和快照校验\n\
    hid list [--toml]   枚举 HID 集合元数据";

fn run(args: &[OsString]) -> Result<(), String> {
    match args {
        [] => println!("{HELP}"),
        [cmd] if cmd == "--help" || cmd == "-h" => println!("{HELP}"),
        [cmd] if cmd == "scan" => {
            let panel = rigpanel_platform::refresh().map_err(text::platform_error)?;
            if panel.devices.is_empty() {
                println!("未发现匹配的设备或已选装的插件。");
            }
            for row in panel.devices {
                println!(
                    "{} | {} | {} | {} | {}",
                    row.plugin_id,
                    row.name,
                    text::connection(&row),
                    if row.connected { "在线" } else { "离线" },
                    if row.content_sha256.is_some() {
                        if text::plugin_permissions(row.direct_permissions).is_empty() {
                            "未授权"
                        } else {
                            "已授权直通"
                        }
                    } else if row.installed {
                        "已安装"
                    } else {
                        "未安装"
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
        [cmd, id] if cmd == "install" => {
            let id = id.to_str().ok_or(HELP)?;
            if !rigpanel_platform::is_bundled_plugin(id) {
                return Err(
                    "外部插件使用社区直通授权：请从 scan 复制完整指纹并运行 grant-direct <插件 ID> --sha256 <完整指纹> --allow <类别,类别>"
                        .into(),
                );
            }
            rigpanel_platform::set_installed(id, true).map_err(text::platform_error)?;
            println!("插件已安装");
        }
        [cmd, id, flag, _sha] if cmd == "install" && flag == "--sha256" => {
            let id = id.to_str().ok_or(HELP)?;
            if rigpanel_platform::is_bundled_plugin(id) {
                return Err("随附插件使用 install <插件 ID>".into());
            }
            return Err(
                "外部插件不再支持 install --sha256，请改用 grant-direct <插件 ID> --sha256 <完整指纹> --allow <类别,类别>"
                    .into(),
            );
        }
        [cmd, id] if cmd == "remove" => {
            let id = id.to_str().ok_or(HELP)?;
            rigpanel_platform::set_installed(id, false).map_err(text::platform_error)?;
            println!("已撤销插件授权");
        }
        [cmd, id] if cmd == "inspect" => {
            let id = id.to_str().ok_or(HELP)?;
            let result =
                rigpanel_platform::inspect(id).and_then(|report| text::inspection(&report));
            println!("{}", result.map_err(text::error)?);
        }
        [cmd, id] if cmd == "grant-read" => {
            let id = id.to_str().ok_or(HELP)?;
            rigpanel_platform::set_control_permission(id, GrantClass::Inspect, true)
                .map_err(text::error)?;
            println!("已授权读取设备设置");
        }
        [cmd, id] if cmd == "settings" => {
            let id = id.to_str().ok_or(HELP)?;
            show_settings(rigpanel_platform::controls(id).map_err(text::error)?)?;
        }
        [cmd, id, hash_flag, sha, allow_flag, allow]
            if cmd == "grant-direct" && hash_flag == "--sha256" && allow_flag == "--allow" =>
        {
            direct::grant(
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
            let (id, sha) = (id.to_str().ok_or(HELP)?, sha.to_str().ok_or(HELP)?);
            if cmd == "inspect" {
                let result = rigpanel_platform::inspect_direct(id, sha)
                    .and_then(|report| text::inspection(&report));
                println!("{}", result.map_err(text::error)?);
            } else {
                show_settings(rigpanel_platform::controls_direct(id, sha).map_err(text::error)?)?;
            }
        }
        [cmd, args @ ..] if cmd == "plugin" => plugin::run(args)?,
        [cmd, args @ ..] if cmd == "hid" => hid::run(args)?,
        _ => return Err(HELP.into()),
    }
    Ok(())
}

fn show_settings(controls: rigpanel_platform::Controls) -> Result<(), String> {
    let mut incomplete = write_standard_settings(&controls.readings, &mut io::stdout().lock())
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
    if let Some(status) = rigpanel_platform::worker_entry() {
        return status;
    }
    let args = std::env::args_os().skip(1).collect::<Vec<_>>();
    match run(&args) {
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
}
