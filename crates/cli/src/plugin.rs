//! Developer commands over the shared offline worker route.
use rigpanel_platform::plugin_management::{self, OfflineCaseResult};
use std::{ffi::OsString, path::Path};

pub(super) fn run(args: &[OsString]) -> Result<(), String> {
    match args {
        [cmd, package] if cmd == "check" => {
            let result = plugin_management::check_path(Path::new(package))
                .map_err(|error| error.to_string())?;
            println!(
                "plugin_id: {}\ncontent_sha256: {}\n能力：",
                result.plugin_id, result.content_sha256
            );
            for id in result.capabilities {
                println!("  {}", id.as_str());
            }
            Ok(())
        }
        [cmd, package, flag, fixture] if cmd == "test" && flag == "--fixture" => {
            let result = plugin_management::test_path(Path::new(package), Path::new(fixture))
                .map_err(|error| error.to_string())?;
            println!("plugin_id: {}", result.plugin_id);
            let mut all_passed = true;
            for OfflineCaseResult {
                capability,
                outcome,
            } in result.cases
            {
                let id = capability.as_str();
                match outcome {
                    Ok(()) => println!("{id}：通过"),
                    Err(failure) => {
                        all_passed = false;
                        println!("{id}：失败（{}，{}）", failure.phase.label(), failure.error);
                    }
                }
            }
            all_passed.then_some(()).ok_or("插件夹具未通过".into())
        }
        _ => Err("用法：plugin check <路径> 或 plugin test <路径> --fixture <JSON 路径>".into()),
    }
}
