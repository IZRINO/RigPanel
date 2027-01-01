#!/usr/bin/env python3
"""Unit tests for scripts/test-affected.ps1 routing decisions."""

from __future__ import annotations

import json
from pathlib import Path
import subprocess
import unittest


ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts" / "test-affected.ps1"


def run_router(*files: str, force_full: bool = False) -> dict:
    ps_script = str(SCRIPT).replace("'", "''")
    cmd_parts = [f"& '{ps_script}' -DryRun"]
    if files:
        quoted = ", ".join("'" + f.replace("'", "''") + "'" for f in files)
        cmd_parts.append(f"-Files @({quoted})")
    if force_full:
        cmd_parts.append("-ForceFull")
    command = " ".join(cmd_parts)
    proc = subprocess.run(
        ["powershell.exe", "-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", command],
        cwd=ROOT,
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
    )
    if proc.returncode != 0:
        raise AssertionError(
            f"test-affected.ps1 failed ({proc.returncode}):\nSTDOUT:\n{proc.stdout}\nSTDERR:\n{proc.stderr}"
        )
    return json.loads(proc.stdout)


class TestAffectedRouter(unittest.TestCase):
    def test_docs_only(self) -> None:
        plan = run_router("docs/architecture.md", "README.md", "crates/cli/README.md")
        self.assertEqual(plan["mode"], "docs-only")
        self.assertTrue(plan["docs_only"])
        self.assertTrue(plan["run_diff_check"])
        self.assertFalse(plan["run_fmt"])
        self.assertFalse(plan["run_clippy"])
        self.assertFalse(plan["run_workspace_test"])
        self.assertFalse(plan["run_scoped_worker"])
        self.assertFalse(plan["run_notices_check"])
        self.assertEqual(plan["cargo_test_packages"], [])
        self.assertEqual(plan["cargo_test_filters"], [])
        self.assertEqual(plan["python_suites"], [])
        self.assertEqual(plan["smoke_suites"], [])

    def test_viewport3d_only_runs_viewport_unit_tests(self) -> None:
        plan = run_router(
            "crates/desktop/src/viewport3d/camera.rs",
            "crates/desktop/src/panel/controls/viewport.rs",
        )
        self.assertEqual(plan["mode"], "targeted")
        self.assertFalse(plan["docs_only"])
        self.assertFalse(plan["run_workspace_test"])
        self.assertFalse(plan["run_scoped_worker"])
        self.assertFalse(plan["run_notices_check"])
        self.assertEqual(plan["cargo_test_packages"], [])
        self.assertEqual(
            plan["cargo_test_filters"],
            [{"package": "rigpanel-desktop", "bin": "rigpanel-desktop", "filter": "viewport3d"}],
        )
        self.assertEqual(plan["smoke_suites"], [])
        self.assertEqual(plan["python_suites"], [])

    def test_devices_hid_metadata_includes_cli(self) -> None:
        plan = run_router("crates/devices/src/hid_metadata.rs")
        self.assertEqual(plan["mode"], "targeted")
        self.assertEqual(plan["cargo_test_packages"], ["rigpanel-cli", "rigpanel-devices"])
        self.assertFalse(plan["run_transports_optional_features"])
        self.assertEqual(plan["smoke_suites"], [])
        self.assertEqual(plan["python_suites"], [])
        self.assertFalse(plan["run_scoped_worker"])

    def test_devices_leaf_runs_only_devices(self) -> None:
        plan = run_router("crates/devices/src/events.rs")
        self.assertEqual(plan["mode"], "targeted")
        self.assertEqual(plan["cargo_test_packages"], ["rigpanel-devices"])
        self.assertFalse(plan["run_transports_optional_features"])
        self.assertEqual(plan["smoke_suites"], [])

    def test_devices_public_topology_also_checks_transports_optional_features(self) -> None:
        lib_plan = run_router("crates/devices/src/lib.rs")
        self.assertEqual(lib_plan["mode"], "targeted")
        self.assertEqual(lib_plan["cargo_test_packages"], ["rigpanel-cli", "rigpanel-devices"])
        self.assertTrue(lib_plan["run_transports_optional_features"])
        self.assertFalse(lib_plan["run_notices_check"])

        toml_plan = run_router("crates/devices/Cargo.toml")
        self.assertEqual(toml_plan["mode"], "targeted")
        self.assertEqual(toml_plan["cargo_test_packages"], ["rigpanel-cli", "rigpanel-devices"])
        self.assertTrue(toml_plan["run_transports_optional_features"])
        self.assertTrue(toml_plan["run_notices_check"])

    def test_transports_core_audio_and_ble_gatt_enable_optional_features(self) -> None:
        plan = run_router(
            "crates/transports/src/core_audio.rs",
            "crates/transports/src/ble_gatt.rs",
        )
        self.assertEqual(plan["mode"], "targeted")
        self.assertEqual(plan["matched_rules"], ["crate-transports"])
        self.assertEqual(plan["cargo_test_packages"], [])
        self.assertEqual(plan["cargo_clippy_packages"], [])
        self.assertTrue(plan["run_transports_optional_features"])
        self.assertFalse(plan["run_p6c_macro_e2e"])
        self.assertFalse(plan["run_notices_check"])
        self.assertEqual(plan["smoke_suites"], [])

        toml_plan = run_router("crates/transports/Cargo.toml")
        self.assertEqual(toml_plan["mode"], "targeted")
        self.assertEqual(toml_plan["matched_rules"], ["crate-transports"])
        self.assertTrue(toml_plan["run_transports_optional_features"])
        self.assertTrue(toml_plan["run_notices_check"])

    def test_router_script_targets_transports_crate_for_optional_features(self) -> None:
        script_text = SCRIPT.read_text(encoding="utf-8")
        self.assertNotIn("rigpanel-devices --features core-audio,ble-gatt", script_text)
        self.assertNotIn("run_devices_optional_features", script_text)
        self.assertIn(
            "cargo clippy --locked -p rigpanel-transports --features core-audio,ble-gatt",
            script_text,
        )
        self.assertIn(
            "cargo test --locked -p rigpanel-transports --features core-audio,ble-gatt",
            script_text,
        )

    def test_cli_source_runs_plugin_source_suite_and_build(self) -> None:
        plan = run_router("crates/cli/src/plugin/source.rs")
        self.assertEqual(plan["mode"], "targeted")
        self.assertEqual(plan["cargo_test_packages"], ["rigpanel-cli"])
        self.assertIn("rigpanel-cli", plan["cargo_build_packages"])
        self.assertEqual(plan["python_suites"], ["scripts/test-plugin-source.py"])
        self.assertEqual(plan["smoke_suites"], [])

    def test_smoke_sources_script_only_parses_and_selects_suite(self) -> None:
        plan = run_router("scripts/smoke/sources.ps1")
        self.assertEqual(plan["mode"], "targeted")
        self.assertEqual(plan["ps_parse_files"], ["scripts/smoke/sources.ps1"])
        self.assertEqual(plan["smoke_suites"], ["plugin-sources"])
        self.assertFalse(plan["run_fmt"])
        self.assertFalse(plan["run_clippy"])
        self.assertEqual(plan["cargo_test_packages"], [])
        self.assertEqual(plan["python_suites"], [])

    def test_smoke_automation_and_workbench_scripts_route_directly(self) -> None:
        auto_plan = run_router("scripts/smoke/automation.ps1")
        self.assertEqual(auto_plan["mode"], "targeted")
        self.assertEqual(auto_plan["ps_parse_files"], ["scripts/smoke/automation.ps1"])
        self.assertEqual(auto_plan["smoke_suites"], ["automation"])
        self.assertFalse(auto_plan["run_fmt"])
        self.assertEqual(auto_plan["cargo_test_packages"], [])

        wb_plan = run_router("scripts/smoke/workbench.ps1")
        self.assertEqual(wb_plan["mode"], "targeted")
        self.assertEqual(wb_plan["ps_parse_files"], ["scripts/smoke/workbench.ps1"])
        self.assertEqual(wb_plan["smoke_suites"], ["workbench"])
        self.assertFalse(wb_plan["run_fmt"])
        self.assertEqual(wb_plan["cargo_test_packages"], [])

    def test_pureaural_candidate_package_only(self) -> None:
        plan = run_router("plugins/nicehck-pureaural/candidate/plugin.luau")
        self.assertEqual(plan["mode"], "targeted")
        self.assertEqual(
            plan["python_suites"],
            ["plugins/nicehck-pureaural/candidate/test-package.py"],
        )
        self.assertFalse(plan["run_fmt"])
        self.assertFalse(plan["run_clippy"])
        self.assertEqual(plan["smoke_suites"], [])
        self.assertEqual(plan["cargo_test_packages"], [])

    def test_installer_iss_only_runs_installer_gate(self) -> None:
        plan = run_router("installer/rigpanel.iss")
        self.assertEqual(plan["mode"], "targeted")
        self.assertEqual(plan["python_suites"], ["scripts/test-verify-installer-snapshot.py"])
        self.assertFalse(plan["run_fmt"])
        self.assertEqual(plan["cargo_test_packages"], [])
        self.assertEqual(plan["smoke_suites"], [])

    def test_cargo_lock_runs_notices_and_full_rust_workspace(self) -> None:
        plan = run_router("Cargo.lock")
        self.assertEqual(plan["mode"], "full")
        self.assertTrue(plan["run_notices_check"])
        self.assertTrue(plan["run_fmt"])
        self.assertTrue(plan["run_clippy"])
        self.assertTrue(plan["clippy_workspace"])
        self.assertTrue(plan["run_workspace_test"])
        self.assertTrue(plan["run_scoped_worker"])
        self.assertTrue(plan["run_worker_fixture_build"])
        self.assertTrue(plan["run_transports_optional_features"])
        self.assertTrue(plan["run_p6c_macro_e2e"])
        self.assertTrue(plan["run_macro_compile_isolation"])
        self.assertEqual(plan["python_suites"], [])

    def test_third_party_notices_is_not_treated_as_docs(self) -> None:
        plan = run_router("THIRD_PARTY_NOTICES.md")
        self.assertEqual(plan["mode"], "full")
        self.assertFalse(plan["docs_only"])
        self.assertTrue(plan["run_notices_check"])
        self.assertTrue(plan["run_workspace_test"])

    def test_mixed_docs_and_viewport3d(self) -> None:
        plan = run_router("docs/architecture-v2-blueprint.md", "crates/desktop/src/viewport3d/scene.rs")
        self.assertEqual(plan["mode"], "targeted")
        self.assertFalse(plan["docs_only"])
        self.assertTrue(plan["run_diff_check"])
        self.assertEqual(
            plan["cargo_test_filters"],
            [{"package": "rigpanel-desktop", "bin": "rigpanel-desktop", "filter": "viewport3d"}],
        )
        self.assertEqual(plan["cargo_test_packages"], [])
        self.assertEqual(plan["smoke_suites"], [])
        self.assertEqual(plan["python_suites"], [])

    def test_panel_controls_runs_desktop_and_matching_smoke(self) -> None:
        plan = run_router("crates/desktop/src/panel/controls/scalars.rs")
        self.assertEqual(plan["mode"], "targeted")
        self.assertEqual(plan["cargo_test_packages"], ["rigpanel-desktop"])
        self.assertEqual(plan["smoke_suites"], ["controls", "microphone-gain", "preset-groups"])
        self.assertEqual(plan["python_suites"], [])

    def test_panel_profiles_and_macros_route_to_automation_smoke(self) -> None:
        plan = run_router(
            "crates/desktop/src/panel/profiles/state.rs",
            "crates/desktop/src/panel/macros/view.rs",
        )
        self.assertEqual(plan["mode"], "targeted")
        self.assertEqual(plan["matched_rules"], ["desktop-automation"])
        self.assertEqual(plan["cargo_test_packages"], ["rigpanel-desktop"])
        self.assertEqual(plan["smoke_suites"], ["automation"])
        self.assertEqual(plan["python_suites"], [])

    def test_worker_runs_worker_and_scoped_worker_without_smoke(self) -> None:
        plan = run_router("crates/worker/src/main.rs")
        self.assertEqual(plan["mode"], "targeted")
        self.assertEqual(plan["cargo_test_packages"], ["rigpanel-worker"])
        self.assertIn("rigpanel-worker", plan["cargo_build_packages"])
        self.assertTrue(plan["run_scoped_worker"])
        self.assertTrue(plan["run_worker_fixture_build"])
        self.assertEqual(plan["smoke_suites"], [])

    def test_p6c_macro_e2e_and_macro_compile_isolation_route_targeted(self) -> None:
        e2e_plan = run_router("crates/platform/tests/p6c_macro_e2e.rs")
        self.assertEqual(e2e_plan["mode"], "targeted")
        self.assertEqual(e2e_plan["matched_rules"], ["p6c-macro-e2e"])
        self.assertEqual(e2e_plan["cargo_test_packages"], [])
        self.assertEqual(e2e_plan["cargo_clippy_packages"], ["rigpanel-platform"])
        self.assertIn("rigpanel-worker", e2e_plan["cargo_build_packages"])
        self.assertTrue(e2e_plan["run_p6c_macro_e2e"])
        self.assertTrue(e2e_plan["run_worker_fixture_build"])
        self.assertFalse(e2e_plan["run_scoped_worker"])
        self.assertEqual(e2e_plan["smoke_suites"], [])

        iso_plan = run_router("crates/worker/tests/macro_compile_isolation.rs")
        self.assertEqual(iso_plan["mode"], "targeted")
        self.assertEqual(iso_plan["matched_rules"], ["macro-compile-isolation"])
        self.assertEqual(iso_plan["cargo_test_packages"], [])
        self.assertEqual(iso_plan["cargo_clippy_packages"], ["rigpanel-worker"])
        self.assertIn("rigpanel-worker", iso_plan["cargo_build_packages"])
        self.assertTrue(iso_plan["run_macro_compile_isolation"])
        self.assertTrue(iso_plan["run_p6c_macro_e2e"])
        self.assertTrue(iso_plan["run_worker_fixture_build"])
        self.assertFalse(iso_plan["run_scoped_worker"])
        self.assertEqual(iso_plan["smoke_suites"], [])

        compiler_plan = run_router("crates/plugin-luau/src/macro_compiler.rs")
        self.assertEqual(compiler_plan["mode"], "targeted")
        self.assertEqual(compiler_plan["cargo_test_packages"], ["rigpanel-plugin-luau"])
        self.assertTrue(compiler_plan["run_macro_compile_isolation"])
        self.assertTrue(compiler_plan["run_p6c_macro_e2e"])

    def test_export_device_model_only(self) -> None:
        plan = run_router("scripts/export-device-model.py")
        self.assertEqual(plan["mode"], "targeted")
        self.assertEqual(plan["python_suites"], ["scripts/test-export-device-model.py"])
        self.assertFalse(plan["run_fmt"])
        self.assertEqual(plan["cargo_test_packages"], [])
        self.assertEqual(plan["smoke_suites"], [])

    def test_collect_hardware_evidence_only(self) -> None:
        plan = run_router("scripts/collect-hardware-evidence.py")
        self.assertEqual(plan["mode"], "targeted")
        self.assertEqual(plan["python_suites"], ["scripts/test-collect-hardware-evidence.py"])
        self.assertFalse(plan["run_fmt"])
        self.assertEqual(plan["smoke_suites"], [])

    def test_plugin_api_runs_full_workspace_rust(self) -> None:
        plan = run_router("crates/plugin-api/src/lib.rs")
        self.assertEqual(plan["mode"], "full")
        self.assertTrue(plan["run_workspace_test"])
        self.assertTrue(plan["clippy_workspace"])
        self.assertFalse(plan["run_notices_check"])
        self.assertEqual(plan["smoke_suites"], [])

    def test_unknown_file_falls_back_safely_to_full(self) -> None:
        plan = run_router("scripts/new-unknown-tool.ps1")
        self.assertEqual(plan["mode"], "full")
        self.assertFalse(plan["docs_only"])
        self.assertEqual(plan["unknown_files"], ["scripts/new-unknown-tool.ps1"])
        self.assertTrue(plan["run_notices_check"])
        self.assertTrue(plan["run_workspace_test"])
        self.assertTrue(plan["run_scoped_worker"])
        self.assertIn("scripts/test-plugin-source.py", plan["python_suites"])
        self.assertIn("scripts/test-verify-installer-snapshot.py", plan["python_suites"])
        self.assertIn("scripts/test-export-device-model.py", plan["python_suites"])
        self.assertIn("scripts/test-collect-hardware-evidence.py", plan["python_suites"])
        self.assertIn("plugins/nicehck-pureaural/candidate/test-package.py", plan["python_suites"])
        self.assertIn("scripts/test-affected-router.py", plan["python_suites"])

    def test_force_full_enables_full_smoke(self) -> None:
        plan = run_router("docs/architecture.md", force_full=True)
        self.assertEqual(plan["mode"], "full")
        self.assertFalse(plan["docs_only"])
        self.assertTrue(plan["run_full_smoke"])
        self.assertTrue(plan["run_workspace_test"])
        self.assertTrue(plan["run_notices_check"])
        self.assertIn("shared-ui", plan["smoke_suites"])
        self.assertIn("controls", plan["smoke_suites"])
        self.assertIn("plugin-sources", plan["smoke_suites"])
        self.assertIn("workbench", plan["smoke_suites"])
        self.assertIn("automation", plan["smoke_suites"])
        self.assertTrue(plan["run_transports_optional_features"])
        self.assertTrue(plan["run_p6c_macro_e2e"])
        self.assertTrue(plan["run_macro_compile_isolation"])


if __name__ == "__main__":
    unittest.main()
