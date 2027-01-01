//! Shared fixture worker resolution for `rigpanel-platform` integration tests.
#![cfg(all(windows, feature = "test-fixtures"))]

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;

pub fn resolve_fixture_worker() -> PathBuf {
    static FIXTURE_WORKER: OnceLock<PathBuf> = OnceLock::new();
    FIXTURE_WORKER
        .get_or_init(|| {
            if let Some(explicit) = std::env::var_os("RIGPANEL_TEST_WORKER_FIXTURE") {
                let path = PathBuf::from(explicit);
                assert!(
                    path.is_file(),
                    "RIGPANEL_TEST_WORKER_FIXTURE does not point to a file: {}",
                    path.display()
                );
                return path;
            }
            let workspace = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
            let status = Command::new("cargo")
                .current_dir(&workspace)
                .args([
                    "build",
                    "--locked",
                    "-p",
                    "rigpanel-worker",
                    "--features",
                    "test-fixtures",
                    "--bin",
                    "rigpanel-worker-fixture",
                ])
                .status()
                .expect("failed to invoke cargo build for rigpanel-worker-fixture");
            assert!(status.success(), "building rigpanel-worker-fixture failed");
            let target_dir = std::env::var_os("CARGO_TARGET_DIR")
                .map(PathBuf::from)
                .map(|dir| {
                    if dir.is_absolute() {
                        dir
                    } else {
                        workspace.join(dir)
                    }
                })
                .unwrap_or_else(|| workspace.join("target"));
            let built = target_dir.join("debug").join("rigpanel-worker-fixture.exe");
            assert!(
                built.is_file(),
                "expected built fixture binary at {}",
                built.display()
            );
            built
        })
        .clone()
}
