//! Standalone minimal Luau & DirectHid worker process (`rigpanel-worker.exe`).
//!
//! Zero GPUI, D3D11, DComp, DirectWrite, DXGI, GDI+, UIAutomation, TLS, or
//! image decoder dependencies.

use rigpanel_plugin_api::CapabilityError;
use rigpanel_plugin_host as host;
use rigpanel_plugin_luau::BytecodeCache;
use std::{path::PathBuf, process::ExitCode};

mod discovery;
mod macro_compile;
mod offline;
mod scoped;
mod v4_runtime;

fn data_dirs() -> Option<(PathBuf, PathBuf)> {
    let base = std::env::var_os("LOCALAPPDATA")?;
    let root = PathBuf::from(base).join("RigPanel");
    Some((root.join("grants"), root.join("plugins")))
}

fn main() -> ExitCode {
    let cache = std::cell::RefCell::new(BytecodeCache::new());
    let v4_state = std::cell::RefCell::new(v4_runtime::WorkerV4State::default());
    let dirs = data_dirs();
    // Persistent RGP3 named-pipe mode (single plugin pinned per process).
    if let Some(code) = host::worker_entry_rgp3_v4(
        |_| scoped::reject_inspect_wire(),
        |target, body| {
            let Some((grants, plugins)) = dirs.as_ref() else {
                return serde_json::to_string(&Err::<(), _>(CapabilityError::PermissionDenied))
                    .map_err(|_| String::new());
            };
            scoped::worker_external(grants, plugins, target, body, &mut cache.borrow_mut())
                .map_err(|_| String::new())
        },
        |target, body, _| {
            let Some((grants, plugins)) = dirs.as_ref() else {
                return Err(host::HostError::OperationFailed);
            };
            v4_state.borrow_mut().handle_probe_sub_devices(
                grants,
                plugins,
                target,
                body,
                &mut cache.borrow_mut(),
            )
        },
        |target, body, sender| {
            let Some((grants, plugins)) = dirs.as_ref() else {
                return Err(host::HostError::OperationFailed);
            };
            v4_state.borrow_mut().handle_subscribe(
                grants,
                plugins,
                target,
                body,
                &mut cache.borrow_mut(),
                sender,
            )
        },
        |_, body| v4_state.borrow_mut().handle_unsubscribe(body),
        || v4_state.borrow_mut().shutdown_all(),
    ) {
        return code;
    }
    // Short-lived RGP0/RGP1/RGP2 mode.
    if let Some(code) = host::worker_entry_dedicated_with_macro(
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
            scoped::worker_external(grants, plugins, target, body, &mut cache.borrow_mut())
                .map_err(|_| String::new())
        },
        offline::offline_worker,
        offline::offline_fault_inject_worker,
        macro_compile::compile_macro_worker,
    ) {
        return code;
    }
    ExitCode::FAILURE
}
