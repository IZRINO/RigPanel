use rigpanel_platform::GrantClass;
use rigpanel_presentation as text;
use std::process::ExitCode;

const HELP: &str = "RigPanel · Windows 11 外设诊断\n\
    scan                列出设备和本地插件（不安装）\n\
    install <插件 ID>    选装已连接设备的随附插件\n\
    inspect <插件 ID>    运行已选装插件的只读检查\n\
    grant-read <插件 ID> 授权读取设备设置\n\
    settings <插件 ID>   读取当前设备设置\n\
    remove <插件 ID>     撤销授权，无须连接设备";

fn run(args: &[String]) -> Result<(), String> {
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
                    if row.installed {
                        "已安装"
                    } else {
                        "未安装"
                    }
                );
            }
        }
        [cmd, id] if cmd == "install" || cmd == "remove" => {
            let install = cmd == "install";
            rigpanel_platform::set_installed(id, install).map_err(text::platform_error)?;
            println!(
                "{}",
                if install {
                    "插件已安装"
                } else {
                    "已撤销插件授权"
                }
            );
        }
        [cmd, id] if cmd == "inspect" => {
            let result =
                rigpanel_platform::inspect(id).and_then(|report| text::inspection(&report));
            println!("{}", result.map_err(text::error)?);
        }
        [cmd, id] if cmd == "grant-read" => {
            rigpanel_platform::set_control_permission(id, GrantClass::Inspect, true)
                .map_err(text::error)?;
            println!("已授权读取设备设置");
        }
        [cmd, id] if cmd == "settings" => {
            let controls = rigpanel_platform::controls(id).map_err(text::error)?;
            let mut incomplete = false;
            for (id, reading) in controls.readings {
                let label = text::capability(id);
                match reading {
                    Ok(value) => println!("{label}：{}", text::setting(&value)),
                    Err(err) => {
                        incomplete = true;
                        println!("{label}：{}", text::error(err));
                    }
                }
            }
            if incomplete {
                return Err("部分设备设置未能读取".into());
            }
        }
        _ => return Err(HELP.into()),
    }
    Ok(())
}

fn main() -> ExitCode {
    if let Some(status) = rigpanel_platform::worker_entry() {
        return status;
    }
    match run(&std::env::args().skip(1).collect::<Vec<_>>()) {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("{err}");
            ExitCode::FAILURE
        }
    }
}
