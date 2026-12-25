//! Standalone minimal Luau & DirectHid worker process (`rigpanel-worker.exe`).
//!
//! Zero GPUI, D3D11, DComp, DirectWrite, DXGI, GDI+, UIAutomation, TLS, or
//! image decoder dependencies.

use rigpanel_plugin_api::CapabilityError;
use rigpanel_plugin_host as host;
use rigpanel_plugin_luau::BytecodeCache;
use std::{path::PathBuf, process::ExitCode};

mod discovery;
mod offline;
mod scoped;

fn data_dirs() -> Option<(PathBuf, PathBuf)> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    let root = PathBuf::from(base).join("RigPanel");
    Some((root.join("grants"), root.join("plugins")))
}

fn main() -> ExitCode {
    let mut cache = BytecodeCache::new();
    let dirs = data_dirs();
    // Persistent RGP3 named-pipe mode (single plugin pinned per process).
    if let Some(code) = host::worker_entry_rgp3(
        |_| scoped::reject_inspect_wire(),
        |target, body| {
            let Some((grants, plugins)) = dirs.as_ref() else {
                return serde_json::to_string(&Err::<(), _>(CapabilityError::PermissionDenied))
                    .map_err(|_| String::new());
            };
            scoped::worker_external(grants, plugins, target, body, &mut cache)
                .map_err(|_| String::new())
        },
    ) {
        return code;
    }
    // Short-lived RGP0/RGP1/RGP2 mode.
    if let Some(code) = host::worker_entry_dedicated(
        || {
            let Some((_, plugins)) = dirs.as_ref() else {
                return discovery::discover(std::path::Path::new(""));
            };
            discovery::discover(plugins)
        },
        |_| scoped::reject_inspect_wire(),
        |target, body| {
            let Some((grants, plugins)) = dirs.as_ref() else {
                return serde_json::to_string(&Err::<(), _>(CapabilityError::PermissionDenied))
                    .map_err(|_| String::new());
            };
            scoped::worker_external(grants, plugins, target, body, &mut cache)
                .map_err(|_| String::new())
        },
        offline::offline_worker,
        offline::offline_fault_inject_worker,
    ) {
        return code;
    }
    ExitCode::FAILURE
}
