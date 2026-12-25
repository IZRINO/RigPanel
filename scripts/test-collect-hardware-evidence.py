#!/usr/bin/env python3
"""Unit tests for scripts/collect-hardware-evidence.py (Issue #50 Stage 0 / H6-A)."""

from __future__ import annotations

import copy
import importlib.util
import os
from pathlib import Path
import stat
import subprocess
import sys
import tempfile
import unittest
from unittest import mock


ROOT = Path(__file__).resolve().parents[1]
SCRIPT = ROOT / "scripts" / "collect-hardware-evidence.py"


def _load_module():
    spec = importlib.util.spec_from_file_location("collect_hardware_evidence", SCRIPT)
    assert spec is not None and spec.loader is not None
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    spec.loader.exec_module(module)
    return module


MOD = _load_module()


def _sample_report():
    args = MOD.build_parser().parse_args(
        ["--dry-run", "--mode", "controlled", "--model", "Synthetic DAC", "--firmware", "0.5"]
    )
    return MOD.build_dry_run_report(args)


class IsolatedLocalAppDataTests(unittest.TestCase):
    def test_creates_isolated_dir_and_cleans_readonly_files_on_exception(self):
        captured_path: Path | None = None
        with self.assertRaisesRegex(RuntimeError, "simulated failure"):
            with MOD.isolated_localappdata(prefix="rigpanel-h6a-test-") as localappdata:
                captured_path = localappdata
                self.assertTrue(localappdata.is_dir())
                env = MOD.isolated_env(localappdata)
                self.assertEqual(env["LOCALAPPDATA"], str(localappdata))

                nested_dir = localappdata / "nested" / "sub"
                nested_dir.mkdir(parents=True)
                ro_file = nested_dir / "locked.txt"
                ro_file.write_text("synthetic", encoding="utf-8")
                os.chmod(ro_file, stat.S_IREAD)
                os.chmod(nested_dir, stat.S_IREAD | stat.S_IEXEC)
                raise RuntimeError("simulated failure")

        assert captured_path is not None
        self.assertFalse(captured_path.exists(), f"temp dir leaked: {captured_path}")


class CliEndToEndTests(unittest.TestCase):
    def test_help_exits_zero(self):
        proc = subprocess.run(
            [sys.executable, str(SCRIPT), "--help"],
            check=False,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
        )
        self.assertEqual(proc.returncode, 0, proc.stderr)
        for flag in ("--dry-run", "--cli", "--plugin", "--out", "--mode", "--model", "--firmware", "--os-build"):
            self.assertIn(flag, proc.stdout)

    def test_dry_run_writes_synthetic_unverified_report(self):
        with tempfile.TemporaryDirectory() as td:
            out_path = Path(td) / "dry-run.md"
            proc = subprocess.run(
                [
                    sys.executable,
                    str(SCRIPT),
                    "--dry-run",
                    "--mode",
                    "readonly",
                    "--model",
                    "Synthetic Model X",
                    "--firmware",
                    "1.0-syn",
                    "--os-build",
                    "10.0.26100",
                    "--out",
                    str(out_path),
                ],
                check=False,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                encoding="utf-8",
            )
            self.assertEqual(proc.returncode, 0, proc.stderr)
            self.assertTrue(out_path.is_file())
            content = out_path.read_text(encoding="utf-8")
            self.assertIn("SYNTHETIC / DRY-RUN REPORT", content)
            self.assertIn("NOT HARDWARE VERIFIED", content)
            self.assertIn("| Hardware Verified | `false` |", content)
            self.assertIn("| Synthetic | `true` |", content)
            self.assertIn("Synthetic Model X", content)
            self.assertIn("1.0-syn", content)
            self.assertIn("10.0.26100", content)

    def test_non_dry_run_requires_cli(self):
        proc = subprocess.run(
            [sys.executable, str(SCRIPT), "--mode", "readonly"],
            check=False,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
            encoding="utf-8",
        )
        self.assertNotEqual(proc.returncode, 0)
        self.assertIn("--cli", proc.stderr)


class BaselineAndTimingFormatTests(unittest.TestCase):
    def test_baseline_and_protocol_stratified_timing_tables(self):
        report = _sample_report()
        md = MOD.serialize_report(report)

        self.assertIn("## Restorable Baseline Snapshot", md)
        self.assertIn("`synthetic_dry_run`", md)
        for field_name, _ in MOD.BASELINE_SLOTS:
            self.assertIn(f"`{field_name}`", md)

        self.assertIn("T_software Median (ms)", md)
        self.assertIn("T_wire_and_pacing Median (ms)", md)
        self.assertIn("T_software (ms)", md)
        self.assertIn("T_wire_and_pacing (ms)", md)
        for pclass in ("single_frame_scalar", "dual_frame_20ms_scalar", "peq_14_frame_260ms"):
            self.assertIn(f"`{pclass}`", md)

        # Verify planned pacing values appear separately from software time.
        self.assertIn("| 0.420 | 0.000 | 0.000 | 1 | `true` |", md)
        self.assertIn("| 0.510 | 20.000 | 20.000 | 2 | `true` |", md)
        self.assertIn("| 1.250 | 260.000 | 260.000 | 14 | `true` |", md)

    def test_assert_baseline_before_write_blocks_uncaptured(self):
        baseline = MOD.create_baseline_snapshot("controlled", synthetic=False, captured=False)
        with self.assertRaises(MOD.EvidenceError):
            MOD.assert_baseline_before_write(baseline)
        captured = MOD.create_baseline_snapshot("controlled", synthetic=False, captured=True)
        MOD.assert_baseline_before_write(captured)

    def test_synthetic_report_cannot_claim_hardware_verified(self):
        report = _sample_report()
        report["hardware_verified"] = True
        with self.assertRaises(MOD.AllowlistError):
            MOD.serialize_report(report)

    def test_hid_list_parser_extracts_only_model_level_fields(self):
        sample = (
            "VID=0x3302 PID=0x4322 | connection=usb | interface=0 | "
            "UsagePage=0x000C Usage=0x0001 | Input=64 字节，ID=[0x4B] | "
            "Output=64 字节，ID=[0x4B] | 集合数量=2\n"
        )
        parsed = MOD._parse_hid_list_summary(sample)
        self.assertEqual(parsed["usage_page"], 0x000C)
        self.assertEqual(parsed["usage"], 0x0001)
        self.assertEqual(parsed["input_bytes"], 64)
        self.assertEqual(parsed["output_bytes"], 64)
        self.assertEqual(parsed["input_report_id"], 0x4B)
        self.assertEqual(parsed["output_report_id"], 0x4B)
        self.assertEqual(parsed["collection_count"], 2)


class FailClosedLeakDetectionTests(unittest.TestCase):
    def _hex_64_bytes_continuous(self) -> str:
        return "".join(f"{i:02x}" for i in range(64))

    def _hex_64_bytes_spaced(self) -> str:
        return " ".join(f"{i:02X}" for i in range(64))

    def test_direct_leak_detector_blocks_all_required_patterns(self):
        payloads = {
            "windows_user_path": r"C:\Users\alice\AppData\Local\RigPanel\state.json",
            "posix_user_path": "/home/alice/.config/rigpanel",
            "macos_user_path": "/Users/alice/Library/Application Support",
            "pnp_hid_instance": r"HID\VID_3302&PID_4322&MI_00\7&1234abcd",
            "pnp_device_interface": r"\\?\hid#vid_3302&pid_4322",
            "pnp_usb_interface": r"\\?\usb#vid_3302&pid_4322",
            "pnp_swd": r"SWD\MMDEVAPI\{0.0.0.00000000}",
            "pnp_bthenum": r"BTHENUM\DEV_001122334455",
            "serial_sn_prefix": "SN-99887766",
            "serial_kv": "serial_number=99887766",
            "serial_short_kv": "serial=ABC12345",
            "hex_64_continuous": self._hex_64_bytes_continuous(),
            "hex_64_spaced": self._hex_64_bytes_spaced(),
            "hex_8_bytes_continuous": "4b10010002030405",
            "hex_8_bytes_tokens": "4b 10 01 00 02 03 04 05",
        }
        for label, payload in payloads.items():
            with self.subTest(label=label):
                findings = MOD.scan_for_leaks(payload, location=label)
                self.assertTrue(findings, f"leak detector missed {label}")
                with self.assertRaises(MOD.LeakDetectedError) as ctx:
                    MOD.assert_no_leaks(payload, location=label)
                # Ensure error message never echoes the leaked payload itself.
                self.assertNotIn(payload, str(ctx.exception))

    def test_cli_blocks_leaks_with_nonzero_exit_and_zero_file_written(self):
        cases = [
            ("win_user_path", "--model", r"C:\Users\alice\AppData\Local\RigPanel"),
            ("hid_instance", "--model", r"HID\VID_3302&PID_4322&MI_00\7&1234abcd"),
            ("hid_interface_path", "--model", r"\\?\hid#vid_3302&pid_4322"),
            ("serial_number", "--firmware", "SN-99887766"),
            ("hex_64_continuous", "--firmware", self._hex_64_bytes_continuous()),
            ("hex_64_spaced", "--model", self._hex_64_bytes_spaced()),
        ]
        with tempfile.TemporaryDirectory() as td:
            for label, flag, value in cases:
                with self.subTest(label=label):
                    out_path = Path(td) / f"blocked-{label}.md"
                    proc = subprocess.run(
                        [
                            sys.executable,
                            str(SCRIPT),
                            "--dry-run",
                            flag,
                            value,
                            "--out",
                            str(out_path),
                        ],
                        check=False,
                        stdout=subprocess.PIPE,
                        stderr=subprocess.PIPE,
                        text=True,
                        encoding="utf-8",
                    )
                    self.assertNotEqual(proc.returncode, 0, f"{label} should fail closed")
                    self.assertEqual(proc.returncode, MOD.EXIT_LEAK_DETECTED, proc.stderr)
                    self.assertFalse(out_path.exists(), f"{label} wrote output file despite leak")
                    self.assertNotIn(value, proc.stderr)

    def test_write_report_safely_refuses_to_write_leaked_markdown(self):
        with tempfile.TemporaryDirectory() as td:
            out_path = Path(td) / "must-not-exist.md"
            with self.assertRaises(MOD.LeakDetectedError):
                MOD.write_report_safely(out_path, f"report {self._hex_64_bytes_spaced()}\n")
            self.assertFalse(out_path.exists())

    def test_allowlist_rejects_unexpected_keys_at_every_level(self):
        base = _sample_report()

        top_bad = copy.deepcopy(base)
        top_bad["instance_id"] = "unexpected"
        with self.assertRaises(MOD.AllowlistError):
            MOD.serialize_report(top_bad)

        dev_bad = copy.deepcopy(base)
        dev_bad["device"]["serial_number"] = "hidden"
        with self.assertRaises(MOD.AllowlistError):
            MOD.serialize_report(dev_bad)

        hid_bad = copy.deepcopy(base)
        hid_bad["hid_collection"]["raw_descriptor"] = "00 01"
        with self.assertRaises(MOD.AllowlistError):
            MOD.serialize_report(hid_bad)

        timing_bad = copy.deepcopy(base)
        timing_bad["timing_entries"][0]["raw_frame"] = "4b01"
        with self.assertRaises(MOD.AllowlistError):
            MOD.serialize_report(timing_bad)

        base_bad = copy.deepcopy(base)
        base_bad["baseline"]["fields"][0]["raw_value"] = 42
        with self.assertRaises(MOD.AllowlistError):
            MOD.serialize_report(base_bad)

    def test_allowlist_rejects_bool_as_int(self):
        report = _sample_report()
        report["hid_collection"]["collection_count"] = True
        with self.assertRaises(MOD.AllowlistError):
            MOD.serialize_report(report)

    def test_hex_threshold_allows_7_bytes_and_blocks_8_bytes(self):
        self.assertEqual(MOD.scan_for_leaks("4b 01 02 03 04 05 06"), [])
        self.assertTrue(MOD.scan_for_leaks("4b 01 02 03 04 05 06 07"))
        self.assertEqual(MOD.scan_for_leaks("4b010203040506"), [])
        self.assertTrue(MOD.scan_for_leaks("4b01020304050607"))

    def test_preflight_discards_sensitive_cli_stdout(self):
        noisy_stdout = (
            r"C:\Users\alice\AppData\Local\RigPanel\secret.log" "\n"
            r"HID\VID_3302&PID_4322&MI_00\7&1234abcd" "\n"
            "SN-99887766\n"
            f"{self._hex_64_bytes_spaced()}\n"
            "VID=0x3302 PID=0x4322 | connection=usb | interface=0 | "
            "UsagePage=0x000C Usage=0x0001 | Input=64 字节，ID=[0x4B] | "
            "Output=64 字节，ID=[0x4B] | 集合数量=1\n"
        ).encode("utf-8")
        fake_proc = subprocess.CompletedProcess(
            args=["fake-cli", "hid", "list"],
            returncode=0,
            stdout=noisy_stdout,
            stderr=b"",
        )
        with tempfile.TemporaryDirectory() as td:
            fake_cli = Path(td) / "rigpanel-cli.exe"
            fake_cli.write_bytes(b"")
            args = MOD.build_parser().parse_args(
                ["--cli", str(fake_cli), "--mode", "controlled", "--model", "Synthetic DAC"]
            )
            with MOD.isolated_localappdata(prefix="rigpanel-h6a-test-") as localappdata:
                with mock.patch.object(MOD.subprocess, "run", return_value=fake_proc) as mocked:
                    report = MOD.collect_preflight_report(args, localappdata)
                    self.assertEqual(
                        mocked.call_args.kwargs["env"]["LOCALAPPDATA"],
                        str(localappdata),
                    )
            self.assertFalse(report["hardware_verified"])
            self.assertEqual(report["baseline"]["status"], "pending_authorization")
            md = MOD.serialize_report(report)
            self.assertIn("0x000C", md)
            self.assertIn("0x4B", md)
            self.assertNotIn("alice", md)
            self.assertNotIn("SN-99887766", md)
            self.assertNotIn("1234abcd", md)


if __name__ == "__main__":
    unittest.main()
