use rigpanel_presentation as text;
use std::process::ExitCode;

const HELP: &str = "RigPanel · Windows 11 外设诊断\n\
    scan                列出设备和本地插件（不安装）\n\
    install <插件 ID>    选装已连接设备的随附插件\n\
    inspect <插件 ID>    运行已选装插件的只读检查\n\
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
