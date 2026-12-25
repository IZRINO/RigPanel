#!/usr/bin/env python3
"""Collect sanitized, model-level hardware acceptance evidence (Issue #50 Stage 0 / H6-A).

Safety guarantees:
- Python 3.9+ standard library only.
- Uses an isolated temporary LOCALAPPDATA directory removed in `finally`,
  clearing Windows read-only attributes before deletion.
- Strict allowlist Markdown serializer rejects unexpected keys or invalid types.
- Fail-closed leak detector blocks user paths, PnP/HID instance strings,
  serial-number patterns, and raw HID hex frame dumps (>= 8 bytes) before
  creating or modifying any output file.
- Never uninstalls drivers, stops services, switches default audio devices,
  changes volume, bypasses interactive DIRECT grants, or opens a microphone.
"""

from __future__ import annotations

import argparse
from contextlib import contextmanager
from dataclasses import dataclass
import math
import os
from pathlib import Path
import platform
import re
import stat
import subprocess
import sys
import tempfile
import time
from typing import Any, Iterator, Mapping, Sequence
import zipfile


REPORT_SCHEMA = "rigpanel.hardware-evidence.v1"
PROTOCOL_CLASSES = (
    "single_frame_scalar",
    "dual_frame_20ms_scalar",
    "peq_14_frame_260ms",
)
PROTOCOL_META: Mapping[str, Mapping[str, Any]] = {
    "single_frame_scalar": {
        "planned_pacing_ms": 0.0,
        "target_ms": 10.0,
    },
    "dual_frame_20ms_scalar": {
        "planned_pacing_ms": 20.0,
        "target_ms": 30.0,
    },
    "peq_14_frame_260ms": {
        "planned_pacing_ms": 260.0,
        "target_ms": None,
    },
}
BASELINE_SLOTS: tuple[tuple[str, str], ...] = (
    ("volume", "single_frame_scalar"),
    ("output_gain", "single_frame_scalar"),
    ("amp_mode", "single_frame_scalar"),
    ("digital_filter", "single_frame_scalar"),
    ("mic_gain", "dual_frame_20ms_scalar"),
    ("channel_balance", "dual_frame_20ms_scalar"),
    ("peq_10_band", "peq_14_frame_260ms"),
    ("peq_preset_index", "single_frame_scalar"),
)

RUN_KINDS = frozenset({"synthetic_dry_run", "readonly_preflight", "controlled_preflight"})
MODES = frozenset({"readonly", "controlled"})
BASELINE_STATUSES = frozenset(
    {
        "synthetic_dry_run",
        "readonly_no_writes",
        "pending_authorization",
        "captured",
        "restored",
        "restore_failed",
    }
)

TOP_LEVEL_KEYS = frozenset(
    {
        "report_schema",
        "run_kind",
        "mode",
        "hardware_verified",
        "synthetic",
        "environment",
        "device",
        "hid_collection",
        "baseline",
        "checks",
        "timing_entries",
        "aggregates",
    }
)
ENVIRONMENT_KEYS = frozenset({"os_name", "os_build", "arch", "python_version"})
DEVICE_KEYS = frozenset({"model_name", "firmware_version"})
HID_COLLECTION_KEYS = frozenset(
    {
        "usage_page",
        "usage",
        "input_bytes",
        "output_bytes",
        "input_report_id",
        "output_report_id",
        "collection_count",
    }
)
BASELINE_KEYS = frozenset(
    {"captured", "restored", "restore_verified", "status", "field_count", "fields"}
)
BASELINE_FIELD_KEYS = frozenset(
    {"field_name", "protocol_class", "has_baseline_value", "restore_required", "restored"}
)
CHECK_KEYS = frozenset({"check_name", "passed", "detail_count"})
TIMING_ENTRY_KEYS = frozenset(
    {
        "protocol_class",
        "operation",
        "t_software_ms",
        "t_wire_and_pacing_ms",
        "planned_pacing_ms",
        "frame_count",
        "passed",
    }
)
AGGREGATE_KEYS = frozenset(
    {
        "total_checks",
        "passed_checks",
        "failed_checks",
        "total_timing_samples",
        "total_frames",
        "collection_count",
    }
)

SAFE_IDENT_RE = re.compile(r"^[a-z][a-z0-9_]{0,63}$")
SAFE_VERSION_RE = re.compile(r"^[A-Za-z0-9._+\- ]{1,64}$")
SAFE_MODEL_RE = re.compile(r"^[A-Za-z0-9._+\-/() \u4e00-\u9fff]{1,80}$")

# Fail-closed leak patterns. Findings report rule names only, never matched text.
LEAK_RULES: tuple[tuple[str, re.Pattern[str]], ...] = (
    (
        "windows_user_path",
        re.compile(
            r"(?i)(?:[A-Za-z]:\\{1,2}(?:Users|Documents and Settings)\\{1,2}[^\s\"'`|;)]+"
            r"|[A-Za-z]:/(?:Users|Documents and Settings)/[^\s\"'`|;)]+"
            r"|AppData[\\/]{1,2}(?:Local|Roaming|LocalLow)[\\/]{1,2}[^\s\"'`|;)]+)"
        ),
    ),
    (
        "posix_user_path",
        re.compile(r"(?:^|[\s\"'`(,=;])/(?:Users|home)/[^\s\"'`|;),]+"),
    ),
    (
        "pnp_hid_instance",
        re.compile(
            r"(?i)(?:\\{1,2}\?\\{1,2}(?:hid|usb)#"
            r"|//\?/(?:hid|usb)#"
            r"|\b(?:HID|USB|SWD|BTHENUM|BTHLE|USBSTOR|ACPI|PCI)\\{1,2}"
            r"|\b(?:HID|USB)/VID_[0-9A-Fa-f]{4}"
            r"|\bVID_[0-9A-Fa-f]{4}&PID_[0-9A-Fa-f]{4})"
        ),
    ),
    (
        "serial_number",
        re.compile(
            r"(?i)(?:\bSN-[A-Za-z0-9_-]{3,}\b"
            r"|\bserial[_\s-]*number\s*[:=]\s*[\"']?[^\s\"'`,;|)]+"
            r"|\bserial\s*[:=]\s*[\"']?[^\s\"'`,;|)]+)"
        ),
    ),
    (
        "raw_hex_frame_continuous",
        re.compile(r"\b(?:0[xX])?[0-9A-Fa-f]{16,}\b"),
    ),
    (
        "raw_hex_frame_tokens",
        re.compile(
            r"(?<![0-9A-Za-z_])"
            r"(?:"
            r"(?:0[xX])?[0-9A-Fa-f]{2}(?:[\s,:\-;]+(?:0[xX])?[0-9A-Fa-f]{2}){7,}"
            r"|(?:0[xX])?[0-9A-Fa-f]{4}(?:[\s,:\-;]+(?:0[xX])?[0-9A-Fa-f]{4}){3,}"
            r")"
            r"(?![0-9A-Za-z_])"
        ),
    ),
)

HID_LINE_RE = re.compile(
    r"UsagePage=0x([0-9A-Fa-f]{4})\s+Usage=0x([0-9A-Fa-f]{4})"
    r"\s*\|\s*Input=(\d+)\s*字节(?:，ID=\[0x([0-9A-Fa-f]{2})\])?"
    r"\s*\|\s*Output=(\d+)\s*字节(?:，ID=\[0x([0-9A-Fa-f]{2})\])?"
    r"\s*\|\s*集合数量=(\d+)"
)

MANIFEST_MAX_BYTES = 128 * 1024
CLI_TIMEOUT_SECONDS = 30
EXIT_LEAK_DETECTED = 2
EXIT_ALLOWLIST_ERROR = 3


class EvidenceError(ValueError):
    """Base error for evidence collection and validation failures."""


class AllowlistError(EvidenceError):
    """Raised when report data contains unexpected keys or invalid field types/values."""


class LeakDetectedError(EvidenceError):
    """Raised when serialized or supplied text triggers a fail-closed leak rule."""

    def __init__(self, findings: Sequence[LeakFinding]) -> None:
        self.findings = tuple(findings)
        rules = ", ".join(sorted({f.rule for f in self.findings}))
        super().__init__(f"leak detector blocked output (rules: {rules})")


@dataclass(frozen=True)
class LeakFinding:
    rule: str
    location: str


def _is_reparse_point(path: Path) -> bool:
    try:
        st = os.lstat(path)
    except OSError:
        return False
    if stat.S_ISLNK(st.st_mode):
        return True
    file_attrs = getattr(st, "st_file_attributes", 0)
    reparse_flag = getattr(stat, "FILE_ATTRIBUTE_REPARSE_POINT", 0x0400)
    return bool(file_attrs & reparse_flag)


def _clear_readonly(path: Path) -> None:
    try:
        st = os.lstat(path)
        if stat.S_ISLNK(st.st_mode):
            return
        os.chmod(path, st.st_mode | stat.S_IWRITE | stat.S_IREAD)
    except OSError:
        pass


def remove_tree_force(root: Path) -> None:
    """Remove directory tree including Windows read-only files without following links."""
    if not os.path.lexists(root):
        return
    if _is_reparse_point(root):
        try:
            os.unlink(root)
        except IsADirectoryError:
            os.rmdir(root)
        return
    for current, dirnames, filenames in os.walk(root, topdown=False, followlinks=False):
        current_path = Path(current)
        for name in filenames:
            target = current_path / name
            if not _is_reparse_point(target):
                _clear_readonly(target)
            os.unlink(target)
        for name in dirnames:
            target = current_path / name
            if _is_reparse_point(target):
                try:
                    os.unlink(target)
                except IsADirectoryError:
                    os.rmdir(target)
            else:
                _clear_readonly(target)
                os.rmdir(target)
    _clear_readonly(root)
    os.rmdir(root)


@contextmanager
def isolated_localappdata(prefix: str = "rigpanel-h6a-") -> Iterator[Path]:
    """Create and guarantee cleanup of an isolated temporary LOCALAPPDATA directory."""
    temp_dir = Path(tempfile.mkdtemp(prefix=prefix))
    try:
        yield temp_dir
    finally:
        remove_tree_force(temp_dir)


def isolated_env(localappdata: Path) -> dict[str, str]:
    """Build subprocess environment pointing LOCALAPPDATA to an isolated directory."""
    env = dict(os.environ)
    env["LOCALAPPDATA"] = str(localappdata)
    return env


def scan_for_leaks(text: str, location: str = "report") -> list[LeakFinding]:
    """Scan text against all fail-closed leak rules without echoing matched secrets."""
    findings: list[LeakFinding] = []
    for rule_name, pattern in LEAK_RULES:
        if pattern.search(text):
            findings.append(LeakFinding(rule=rule_name, location=location))
    return findings


def assert_no_leaks(text: str, location: str = "report") -> None:
    findings = scan_for_leaks(text, location=location)
    if findings:
        raise LeakDetectedError(findings)


def _check_exact_keys(
    obj: Any, expected: frozenset[str], context: str
) -> Mapping[str, Any]:
    if not isinstance(obj, Mapping):
        raise AllowlistError(f"{context} must be a mapping")
    keys = set(obj.keys())
    extra = sorted(str(k) for k in keys - expected)
    if extra:
        raise AllowlistError(f"{context} contains non-allowlisted keys: {', '.join(extra)}")
    missing = sorted(expected - keys)
    if missing:
        raise AllowlistError(f"{context} missing required keys: {', '.join(missing)}")
    return obj


def _check_bool(value: Any, context: str) -> bool:
    if not isinstance(value, bool):
        raise AllowlistError(f"{context} must be a boolean")
    return value


def _check_nonneg_int(value: Any, context: str, *, max_value: int | None = None) -> int:
    if not isinstance(value, int) or isinstance(value, bool):
        raise AllowlistError(f"{context} must be an integer")
    if value < 0 or (max_value is not None and value > max_value):
        raise AllowlistError(f"{context} out of allowed range")
    return value


def _check_nonneg_ms(value: Any, context: str) -> float:
    if not isinstance(value, (int, float)) or isinstance(value, bool):
        raise AllowlistError(f"{context} must be a number")
    result = float(value)
    if not math.isfinite(result) or result < 0.0:
        raise AllowlistError(f"{context} must be finite and non-negative")
    return result


def _check_optional_hex_int(value: Any, context: str, max_value: int) -> int | None:
    if value is None:
        return None
    return _check_nonneg_int(value, context, max_value=max_value)


def _check_string(
    value: Any, pattern: re.Pattern[str], context: str, *, allow_none: bool = False
) -> str | None:
    if value is None:
        if allow_none:
            return None
        raise AllowlistError(f"{context} must not be null")
    if not isinstance(value, str):
        raise AllowlistError(f"{context} must be a string")
    assert_no_leaks(value, location=context)
    stripped = value.strip()
    if not pattern.fullmatch(stripped):
        raise AllowlistError(f"{context} contains disallowed characters or length")
    return stripped


def _check_enum(value: Any, allowed: frozenset[str], context: str) -> str:
    if not isinstance(value, str) or value not in allowed:
        raise AllowlistError(f"{context} must be one of {sorted(allowed)}")
    return value


def create_baseline_snapshot(
    mode: str,
    *,
    synthetic: bool = False,
    captured: bool = False,
    restored: bool = False,
    restore_verified: bool = False,
    status: str | None = None,
) -> dict[str, Any]:
    """Create a model-level restorable baseline snapshot structure before any write step."""
    if mode not in MODES:
        raise AllowlistError(f"unsupported mode: {mode}")
    if status is None:
        if synthetic:
            status = "synthetic_dry_run"
        elif mode == "readonly":
            status = "readonly_no_writes"
        elif captured:
            status = "restored" if restored else "captured"
        else:
            status = "pending_authorization"
    fields = [
        {
            "field_name": name,
            "protocol_class": protocol_class,
            "has_baseline_value": bool(captured),
            "restore_required": mode == "controlled" and name != "peq_preset_index",
            "restored": bool(restored) if mode == "controlled" else False,
        }
        for name, protocol_class in BASELINE_SLOTS
    ]
    return {
        "captured": bool(captured),
        "restored": bool(restored),
        "restore_verified": bool(restore_verified),
        "status": status,
        "field_count": len(fields),
        "fields": fields,
    }


def assert_baseline_before_write(baseline: Mapping[str, Any]) -> None:
    """Guard ensuring controlled write steps never run before baseline capture."""
    _check_exact_keys(baseline, BASELINE_KEYS, "baseline")
    if not _check_bool(baseline["captured"], "baseline.captured"):
        raise EvidenceError("controlled write blocked: baseline snapshot not captured")


def _median(values: Sequence[float]) -> float:
    ordered = sorted(values)
    mid = len(ordered) // 2
    if len(ordered) % 2 == 1:
        return ordered[mid]
    return (ordered[mid - 1] + ordered[mid]) / 2.0


def summarize_timings(entries: Sequence[Mapping[str, Any]]) -> list[dict[str, Any]]:
    """Group timing entries by protocol class, keeping T_software and T_wire_and_pacing separate."""
    grouped: dict[str, list[Mapping[str, Any]]] = {cls: [] for cls in PROTOCOL_CLASSES}
    for idx, entry in enumerate(entries):
        _check_exact_keys(entry, TIMING_ENTRY_KEYS, f"timing_entries[{idx}]")
        pclass = _check_enum(
            entry["protocol_class"], frozenset(PROTOCOL_CLASSES), f"timing_entries[{idx}].protocol_class"
        )
        grouped[pclass].append(entry)

    summaries: list[dict[str, Any]] = []
    for pclass in PROTOCOL_CLASSES:
        rows = grouped[pclass]
        meta = PROTOCOL_META[pclass]
        if not rows:
            summaries.append(
                {
                    "protocol_class": pclass,
                    "sample_count": 0,
                    "pass_count": 0,
                    "fail_count": 0,
                    "t_software_median_ms": None,
                    "t_software_max_ms": None,
                    "t_wire_and_pacing_median_ms": None,
                    "t_wire_and_pacing_max_ms": None,
                    "planned_pacing_ms": float(meta["planned_pacing_ms"]),
                    "target_ms": meta["target_ms"],
                }
            )
            continue
        t_sw = [_check_nonneg_ms(r["t_software_ms"], "t_software_ms") for r in rows]
        t_wire = [
            _check_nonneg_ms(r["t_wire_and_pacing_ms"], "t_wire_and_pacing_ms")
            for r in rows
        ]
        passed_count = sum(1 for r in rows if _check_bool(r["passed"], "passed"))
        summaries.append(
            {
                "protocol_class": pclass,
                "sample_count": len(rows),
                "pass_count": passed_count,
                "fail_count": len(rows) - passed_count,
                "t_software_median_ms": _median(t_sw),
                "t_software_max_ms": max(t_sw),
                "t_wire_and_pacing_median_ms": _median(t_wire),
                "t_wire_and_pacing_max_ms": max(t_wire),
                "planned_pacing_ms": float(meta["planned_pacing_ms"]),
                "target_ms": meta["target_ms"],
            }
        )
    return summaries


def _format_hex(value: int | None, width: int) -> str:
    if value is None:
        return "unknown"
    return f"0x{value:0{width}X}"


def _format_ms(value: float | None) -> str:
    if value is None:
        return "n/a"
    return f"{value:.3f}"


def _validate_report(report: Mapping[str, Any]) -> dict[str, Any]:
    root = _check_exact_keys(report, TOP_LEVEL_KEYS, "report")
    schema = root["report_schema"]
    if schema != REPORT_SCHEMA:
        raise AllowlistError(f"report.report_schema must equal {REPORT_SCHEMA}")
    run_kind = _check_enum(root["run_kind"], RUN_KINDS, "report.run_kind")
    mode = _check_enum(root["mode"], MODES, "report.mode")
    hardware_verified = _check_bool(root["hardware_verified"], "report.hardware_verified")
    synthetic = _check_bool(root["synthetic"], "report.synthetic")
    if synthetic and hardware_verified:
        raise AllowlistError("synthetic reports must never claim hardware_verified=true")

    env_raw = _check_exact_keys(root["environment"], ENVIRONMENT_KEYS, "environment")
    environment = {
        "os_name": _check_string(env_raw["os_name"], SAFE_VERSION_RE, "environment.os_name"),
        "os_build": _check_string(env_raw["os_build"], SAFE_VERSION_RE, "environment.os_build"),
        "arch": _check_string(env_raw["arch"], SAFE_VERSION_RE, "environment.arch"),
        "python_version": _check_string(
            env_raw["python_version"], SAFE_VERSION_RE, "environment.python_version"
        ),
    }

    dev_raw = _check_exact_keys(root["device"], DEVICE_KEYS, "device")
    device = {
        "model_name": _check_string(dev_raw["model_name"], SAFE_MODEL_RE, "device.model_name"),
        "firmware_version": _check_string(
            dev_raw["firmware_version"],
            SAFE_VERSION_RE,
            "device.firmware_version",
            allow_none=True,
        ),
    }

    hid_raw = _check_exact_keys(root["hid_collection"], HID_COLLECTION_KEYS, "hid_collection")
    hid_collection = {
        "usage_page": _check_optional_hex_int(hid_raw["usage_page"], "hid_collection.usage_page", 0xFFFF),
        "usage": _check_optional_hex_int(hid_raw["usage"], "hid_collection.usage", 0xFFFF),
        "input_bytes": _check_optional_hex_int(hid_raw["input_bytes"], "hid_collection.input_bytes", 65535),
        "output_bytes": _check_optional_hex_int(hid_raw["output_bytes"], "hid_collection.output_bytes", 65535),
        "input_report_id": _check_optional_hex_int(
            hid_raw["input_report_id"], "hid_collection.input_report_id", 0xFF
        ),
        "output_report_id": _check_optional_hex_int(
            hid_raw["output_report_id"], "hid_collection.output_report_id", 0xFF
        ),
        "collection_count": _check_nonneg_int(hid_raw["collection_count"], "hid_collection.collection_count"),
    }

    base_raw = _check_exact_keys(root["baseline"], BASELINE_KEYS, "baseline")
    fields_raw = base_raw["fields"]
    if not isinstance(fields_raw, list):
        raise AllowlistError("baseline.fields must be a list")
    fields = []
    for idx, field_obj in enumerate(fields_raw):
        f = _check_exact_keys(field_obj, BASELINE_FIELD_KEYS, f"baseline.fields[{idx}]")
        fields.append(
            {
                "field_name": _check_string(
                    f["field_name"], SAFE_IDENT_RE, f"baseline.fields[{idx}].field_name"
                ),
                "protocol_class": _check_enum(
                    f["protocol_class"],
                    frozenset(PROTOCOL_CLASSES),
                    f"baseline.fields[{idx}].protocol_class",
                ),
                "has_baseline_value": _check_bool(
                    f["has_baseline_value"], f"baseline.fields[{idx}].has_baseline_value"
                ),
                "restore_required": _check_bool(
                    f["restore_required"], f"baseline.fields[{idx}].restore_required"
                ),
                "restored": _check_bool(f["restored"], f"baseline.fields[{idx}].restored"),
            }
        )
    field_count = _check_nonneg_int(base_raw["field_count"], "baseline.field_count")
    if field_count != len(fields):
        raise AllowlistError("baseline.field_count does not match len(baseline.fields)")
    baseline = {
        "captured": _check_bool(base_raw["captured"], "baseline.captured"),
        "restored": _check_bool(base_raw["restored"], "baseline.restored"),
        "restore_verified": _check_bool(base_raw["restore_verified"], "baseline.restore_verified"),
        "status": _check_enum(base_raw["status"], BASELINE_STATUSES, "baseline.status"),
        "field_count": field_count,
        "fields": fields,
    }

    checks_raw = root["checks"]
    if not isinstance(checks_raw, list):
        raise AllowlistError("checks must be a list")
    checks = []
    for idx, chk_obj in enumerate(checks_raw):
        chk = _check_exact_keys(chk_obj, CHECK_KEYS, f"checks[{idx}]")
        checks.append(
            {
                "check_name": _check_string(
                    chk["check_name"], SAFE_IDENT_RE, f"checks[{idx}].check_name"
                ),
                "passed": _check_bool(chk["passed"], f"checks[{idx}].passed"),
                "detail_count": _check_nonneg_int(chk["detail_count"], f"checks[{idx}].detail_count"),
            }
        )

    timings_raw = root["timing_entries"]
    if not isinstance(timings_raw, list):
        raise AllowlistError("timing_entries must be a list")
    timings = []
    for idx, t_obj in enumerate(timings_raw):
        t = _check_exact_keys(t_obj, TIMING_ENTRY_KEYS, f"timing_entries[{idx}]")
        timings.append(
            {
                "protocol_class": _check_enum(
                    t["protocol_class"],
                    frozenset(PROTOCOL_CLASSES),
                    f"timing_entries[{idx}].protocol_class",
                ),
                "operation": _check_string(
                    t["operation"], SAFE_IDENT_RE, f"timing_entries[{idx}].operation"
                ),
                "t_software_ms": _check_nonneg_ms(
                    t["t_software_ms"], f"timing_entries[{idx}].t_software_ms"
                ),
                "t_wire_and_pacing_ms": _check_nonneg_ms(
                    t["t_wire_and_pacing_ms"], f"timing_entries[{idx}].t_wire_and_pacing_ms"
                ),
                "planned_pacing_ms": _check_nonneg_ms(
                    t["planned_pacing_ms"], f"timing_entries[{idx}].planned_pacing_ms"
                ),
                "frame_count": _check_nonneg_int(
                    t["frame_count"], f"timing_entries[{idx}].frame_count"
                ),
                "passed": _check_bool(t["passed"], f"timing_entries[{idx}].passed"),
            }
        )

    agg_raw = _check_exact_keys(root["aggregates"], AGGREGATE_KEYS, "aggregates")
    aggregates = {
        key: _check_nonneg_int(agg_raw[key], f"aggregates.{key}")
        for key in sorted(AGGREGATE_KEYS)
    }

    return {
        "report_schema": schema,
        "run_kind": run_kind,
        "mode": mode,
        "hardware_verified": hardware_verified,
        "synthetic": synthetic,
        "environment": environment,
        "device": device,
        "hid_collection": hid_collection,
        "baseline": baseline,
        "checks": checks,
        "timing_entries": timings,
        "aggregates": aggregates,
    }


def serialize_report(report: Mapping[str, Any]) -> str:
    """Serialize strictly allowlisted model-level data to Markdown and run leak scan."""
    data = _validate_report(report)
    env = data["environment"]
    dev = data["device"]
    hid = data["hid_collection"]
    base = data["baseline"]
    agg = data["aggregates"]
    summaries = summarize_timings(data["timing_entries"])

    lines: list[str] = [
        "# RigPanel Hardware Evidence Report (H6-A)",
        "",
    ]
    if data["synthetic"]:
        lines.extend(
            [
                "> **SYNTHETIC / DRY-RUN REPORT — NOT HARDWARE VERIFIED.**",
                "> Generated without connected hardware or CLI execution for pipeline verification only.",
                "",
            ]
        )
    else:
        lines.extend(
            [
                "> **PRE-FLIGHT EVIDENCE REPORT — NOT FULL HARDWARE VERIFICATION.**",
                "> Physical write persistence, audio playback, and microphone capture require separate sign-off.",
                "",
            ]
        )

    lines.extend(
        [
            "## Summary",
            "",
            "| Field | Value |",
            "| --- | --- |",
            f"| Report Schema | `{data['report_schema']}` |",
            f"| Run Kind | `{data['run_kind']}` |",
            f"| Mode | `{data['mode']}` |",
            f"| Synthetic | `{str(data['synthetic']).lower()}` |",
            f"| Hardware Verified | `{str(data['hardware_verified']).lower()}` |",
            f"| OS | {env['os_name']} |",
            f"| OS Build | {env['os_build']} |",
            f"| Arch | {env['arch']} |",
            f"| Python | {env['python_version']} |",
            f"| Model | {dev['model_name']} |",
            f"| Firmware | {dev['firmware_version'] or 'unknown'} |",
            f"| Total Checks | {agg['total_checks']} |",
            f"| Passed Checks | {agg['passed_checks']} |",
            f"| Failed Checks | {agg['failed_checks']} |",
            f"| Timing Samples | {agg['total_timing_samples']} |",
            f"| Total Frames | {agg['total_frames']} |",
            f"| HID Collection Count | {agg['collection_count']} |",
            "",
            "## HID Collection (Model-Level)",
            "",
            "| Usage Page | Usage | Input Bytes | Output Bytes | Input Report ID | Output Report ID | Collections |",
            "| --- | --- | --- | --- | --- | --- | --- |",
            (
                f"| {_format_hex(hid['usage_page'], 4)} "
                f"| {_format_hex(hid['usage'], 4)} "
                f"| {hid['input_bytes'] if hid['input_bytes'] is not None else 'unknown'} "
                f"| {hid['output_bytes'] if hid['output_bytes'] is not None else 'unknown'} "
                f"| {_format_hex(hid['input_report_id'], 2)} "
                f"| {_format_hex(hid['output_report_id'], 2)} "
                f"| {hid['collection_count']} |"
            ),
            "",
            "## Restorable Baseline Snapshot",
            "",
            "| Captured | Restored | Restore Verified | Status | Tracked Fields |",
            "| --- | --- | --- | --- | --- |",
            (
                f"| `{str(base['captured']).lower()}` "
                f"| `{str(base['restored']).lower()}` "
                f"| `{str(base['restore_verified']).lower()}` "
                f"| `{base['status']}` "
                f"| {base['field_count']} |"
            ),
            "",
            "| Field | Protocol Class | Has Baseline Value | Restore Required | Restored |",
            "| --- | --- | --- | --- | --- |",
        ]
    )
    for field in base["fields"]:
        lines.append(
            f"| `{field['field_name']}` "
            f"| `{field['protocol_class']}` "
            f"| `{str(field['has_baseline_value']).lower()}` "
            f"| `{str(field['restore_required']).lower()}` "
            f"| `{str(field['restored']).lower()}` |"
        )

    lines.extend(
        [
            "",
            "## Checks",
            "",
            "| Check | Passed | Detail Count |",
            "| --- | --- | --- |",
        ]
    )
    if data["checks"]:
        for chk in data["checks"]:
            lines.append(
                f"| `{chk['check_name']}` | `{str(chk['passed']).lower()}` | {chk['detail_count']} |"
            )
    else:
        lines.append("| none | `false` | 0 |")

    lines.extend(
        [
            "",
            "## Latency Summary by Protocol Class",
            "",
            "| Protocol Class | Samples | Pass | Fail | T_software Median (ms) | T_software Max (ms) | T_wire_and_pacing Median (ms) | T_wire_and_pacing Max (ms) | Planned Pacing (ms) | Target (ms) |",
            "| --- | --- | --- | --- | --- | --- | --- | --- | --- | --- |",
        ]
    )
    for s in summaries:
        target = _format_ms(s["target_ms"]) if s["target_ms"] is not None else "separate"
        lines.append(
            f"| `{s['protocol_class']}` "
            f"| {s['sample_count']} "
            f"| {s['pass_count']} "
            f"| {s['fail_count']} "
            f"| {_format_ms(s['t_software_median_ms'])} "
            f"| {_format_ms(s['t_software_max_ms'])} "
            f"| {_format_ms(s['t_wire_and_pacing_median_ms'])} "
            f"| {_format_ms(s['t_wire_and_pacing_max_ms'])} "
            f"| {_format_ms(s['planned_pacing_ms'])} "
            f"| {target} |"
        )

    lines.extend(
        [
            "",
            "## Timing Samples",
            "",
            "| Protocol Class | Operation | T_software (ms) | T_wire_and_pacing (ms) | Planned Pacing (ms) | Frames | Passed |",
            "| --- | --- | --- | --- | --- | --- | --- |",
        ]
    )
    if data["timing_entries"]:
        for entry in data["timing_entries"]:
            lines.append(
                f"| `{entry['protocol_class']}` "
                f"| `{entry['operation']}` "
                f"| {_format_ms(entry['t_software_ms'])} "
                f"| {_format_ms(entry['t_wire_and_pacing_ms'])} "
                f"| {_format_ms(entry['planned_pacing_ms'])} "
                f"| {entry['frame_count']} "
                f"| `{str(entry['passed']).lower()}` |"
            )
    else:
        lines.append("| none | none | n/a | n/a | n/a | 0 | `false` |")

    markdown = "\n".join(lines) + "\n"
    assert_no_leaks(markdown, location="serialized_markdown")
    return markdown


def write_report_safely(out_path: Path, markdown: str) -> None:
    """Re-run fail-closed leak detection and write output only if completely clean."""
    assert_no_leaks(markdown, location="output_markdown")
    out_path.parent.mkdir(parents=True, exist_ok=True)
    out_path.write_text(markdown, encoding="utf-8", newline="\n")


def _parse_int_arg(raw: str) -> int:
    value = int(raw, 0)
    if value < 0:
        raise argparse.ArgumentTypeError("value must be non-negative")
    return value


def _extract_manifest_metadata(plugin_path: Path) -> dict[str, Any]:
    """Read strictly allowlisted model-level fields from a `.rgp` archive manifest."""
    if not plugin_path.is_file() or _is_reparse_point(plugin_path):
        raise EvidenceError("plugin path must be a regular non-symlink file")
    if plugin_path.suffix.lower() != ".rgp":
        return {}
    try:
        with zipfile.ZipFile(plugin_path, "r") as zf:
            info = zf.getinfo("manifest.toml")
            if info.file_size > MANIFEST_MAX_BYTES:
                raise EvidenceError("plugin manifest exceeds size limit")
            text = zf.read(info).decode("utf-8")
    except (KeyError, zipfile.BadZipFile, UnicodeDecodeError) as exc:
        raise EvidenceError(f"failed reading plugin manifest: {exc.__class__.__name__}") from exc

    section = ""
    parsed: dict[str, Any] = {}
    for raw_line in text.splitlines():
        line = raw_line.split("#", 1)[0].strip()
        if not line:
            continue
        if line.startswith("[") and line.endswith("]"):
            section = line[1:-1].strip()
            continue
        if "=" not in line:
            continue
        key, val = (part.strip() for part in line.split("=", 1))
        if section == "" and key == "device":
            if len(val) >= 2 and val[0] == val[-1] and val[0] in ('"', "'"):
                parsed["model_name"] = val[1:-1]
        elif section == "hid" and key in {
            "usage_page",
            "usage",
            "input_bytes",
            "output_bytes",
            "input_report_id",
            "output_report_id",
        }:
            try:
                parsed[key] = int(val.replace("_", ""), 0)
            except ValueError:
                continue
    return parsed


def _build_environment(os_build_override: str | None) -> dict[str, str]:
    os_name = platform.system() or "unknown"
    os_build = os_build_override if os_build_override is not None else (platform.version() or "unknown")
    arch = platform.machine() or "unknown"
    py_ver = platform.python_version()
    return {
        "os_name": os_name,
        "os_build": os_build,
        "arch": arch,
        "python_version": py_ver,
    }


def _compute_aggregates(
    checks: Sequence[Mapping[str, Any]],
    timings: Sequence[Mapping[str, Any]],
    collection_count: int,
) -> dict[str, int]:
    passed_checks = sum(1 for c in checks if bool(c["passed"]))
    total_frames = sum(int(t["frame_count"]) for t in timings)
    return {
        "total_checks": len(checks),
        "passed_checks": passed_checks,
        "failed_checks": len(checks) - passed_checks,
        "total_timing_samples": len(timings),
        "total_frames": total_frames,
        "collection_count": collection_count,
    }


def build_dry_run_report(args: argparse.Namespace) -> dict[str, Any]:
    """Construct a clearly marked synthetic report requiring zero hardware or CLI binary."""
    model_name = args.model or "Synthetic Model (Dry-Run)"
    firmware_version = args.firmware or "0.0-synthetic"
    hid_collection = {
        "usage_page": args.usage_page if args.usage_page is not None else 0x000C,
        "usage": args.usage if args.usage is not None else 0x0001,
        "input_bytes": args.input_bytes if args.input_bytes is not None else 64,
        "output_bytes": args.output_bytes if args.output_bytes is not None else 64,
        "input_report_id": args.input_report_id if args.input_report_id is not None else 0x4B,
        "output_report_id": args.output_report_id if args.output_report_id is not None else 0x4B,
        "collection_count": 1,
    }
    baseline = create_baseline_snapshot(args.mode, synthetic=True)
    checks = [
        {"check_name": "isolated_localappdata", "passed": True, "detail_count": 1},
        {"check_name": "baseline_schema_ready", "passed": True, "detail_count": baseline["field_count"]},
        {"check_name": "hardware_accessed", "passed": False, "detail_count": 0},
    ]
    timings = [
        {
            "protocol_class": "single_frame_scalar",
            "operation": "volume_set_synthetic",
            "t_software_ms": 0.420,
            "t_wire_and_pacing_ms": 0.000,
            "planned_pacing_ms": 0.0,
            "frame_count": 1,
            "passed": True,
        },
        {
            "protocol_class": "dual_frame_20ms_scalar",
            "operation": "mic_gain_set_synthetic",
            "t_software_ms": 0.510,
            "t_wire_and_pacing_ms": 20.000,
            "planned_pacing_ms": 20.0,
            "frame_count": 2,
            "passed": True,
        },
        {
            "protocol_class": "peq_14_frame_260ms",
            "operation": "peq_apply_synthetic",
            "t_software_ms": 1.250,
            "t_wire_and_pacing_ms": 260.000,
            "planned_pacing_ms": 260.0,
            "frame_count": 14,
            "passed": True,
        },
    ]
    return {
        "report_schema": REPORT_SCHEMA,
        "run_kind": "synthetic_dry_run",
        "mode": args.mode,
        "hardware_verified": False,
        "synthetic": True,
        "environment": _build_environment(args.os_build),
        "device": {
            "model_name": model_name,
            "firmware_version": firmware_version,
        },
        "hid_collection": hid_collection,
        "baseline": baseline,
        "checks": checks,
        "timing_entries": timings,
        "aggregates": _compute_aggregates(checks, timings, hid_collection["collection_count"]),
    }


def _run_cli_readonly(cli_path: Path, cmd_args: Sequence[str], localappdata: Path) -> tuple[bool, float, str]:
    start_ns = time.perf_counter_ns()
    proc = subprocess.run(
        [str(cli_path), *cmd_args],
        check=False,
        stdin=subprocess.DEVNULL,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        env=isolated_env(localappdata),
        timeout=CLI_TIMEOUT_SECONDS,
    )
    elapsed_ms = (time.perf_counter_ns() - start_ns) / 1_000_000.0
    stdout_text = proc.stdout.decode("utf-8", errors="replace")
    return proc.returncode == 0, elapsed_ms, stdout_text


def _parse_hid_list_summary(stdout_text: str) -> dict[str, Any]:
    """Extract only model-level HID collection metadata matching strict descriptor regex."""
    matches = list(HID_LINE_RE.finditer(stdout_text))
    if not matches:
        return {
            "usage_page": None,
            "usage": None,
            "input_bytes": None,
            "output_bytes": None,
            "input_report_id": None,
            "output_report_id": None,
            "collection_count": 0,
        }
    total_collections = sum(int(m.group(7)) for m in matches)
    first = matches[0]
    return {
        "usage_page": int(first.group(1), 16),
        "usage": int(first.group(2), 16),
        "input_bytes": int(first.group(3)),
        "output_bytes": int(first.group(5)),
        "input_report_id": int(first.group(4), 16) if first.group(4) else None,
        "output_report_id": int(first.group(6), 16) if first.group(6) else None,
        "collection_count": total_collections,
    }


def collect_preflight_report(args: argparse.Namespace, localappdata: Path) -> dict[str, Any]:
    """Run read-only CLI pre-flight inside an isolated temporary LOCALAPPDATA directory."""
    if not args.cli:
        raise EvidenceError("--cli <path> is required unless --dry-run is set")
    cli_path = Path(args.cli)
    if not cli_path.is_file() or _is_reparse_point(cli_path):
        raise EvidenceError("--cli path must be an existing regular file")

    manifest_meta: dict[str, Any] = {}
    plugin_path: Path | None = None
    if args.plugin:
        plugin_path = Path(args.plugin)
        manifest_meta = _extract_manifest_metadata(plugin_path)

    hid_ok, hid_ms, hid_stdout = _run_cli_readonly(cli_path, ["hid", "list"], localappdata)
    parsed_hid = _parse_hid_list_summary(hid_stdout)

    checks = [
        {"check_name": "isolated_localappdata", "passed": True, "detail_count": 1},
        {
            "check_name": "hid_list_readonly",
            "passed": hid_ok,
            "detail_count": parsed_hid["collection_count"],
        },
    ]
    timings = [
        {
            "protocol_class": "single_frame_scalar",
            "operation": "cli_hid_list_readonly",
            "t_software_ms": hid_ms,
            "t_wire_and_pacing_ms": 0.0,
            "planned_pacing_ms": 0.0,
            "frame_count": 0,
            "passed": hid_ok,
        }
    ]

    if plugin_path is not None:
        check_ok, check_ms, _ = _run_cli_readonly(
            cli_path, ["plugin", "check", str(plugin_path)], localappdata
        )
        checks.append(
            {
                "check_name": "plugin_check_offline",
                "passed": check_ok,
                "detail_count": 1 if check_ok else 0,
            }
        )
        timings.append(
            {
                "protocol_class": "single_frame_scalar",
                "operation": "cli_plugin_check_offline",
                "t_software_ms": check_ms,
                "t_wire_and_pacing_ms": 0.0,
                "planned_pacing_ms": 0.0,
                "frame_count": 0,
                "passed": check_ok,
            }
        )

    if args.mode == "controlled":
        # Never bypass interactive DIRECT authorization or execute blind writes.
        checks.append(
            {
                "check_name": "operator_direct_auth_required",
                "passed": False,
                "detail_count": 0,
            }
        )

    hid_collection = {
        "usage_page": args.usage_page if args.usage_page is not None else manifest_meta.get("usage_page", parsed_hid["usage_page"]),
        "usage": args.usage if args.usage is not None else manifest_meta.get("usage", parsed_hid["usage"]),
        "input_bytes": args.input_bytes if args.input_bytes is not None else manifest_meta.get("input_bytes", parsed_hid["input_bytes"]),
        "output_bytes": args.output_bytes if args.output_bytes is not None else manifest_meta.get("output_bytes", parsed_hid["output_bytes"]),
        "input_report_id": args.input_report_id if args.input_report_id is not None else manifest_meta.get("input_report_id", parsed_hid["input_report_id"]),
        "output_report_id": args.output_report_id if args.output_report_id is not None else manifest_meta.get("output_report_id", parsed_hid["output_report_id"]),
        "collection_count": parsed_hid["collection_count"],
    }
    baseline = create_baseline_snapshot(args.mode, synthetic=False)
    model_name = args.model or manifest_meta.get("model_name") or "Unknown Model"
    return {
        "report_schema": REPORT_SCHEMA,
        "run_kind": "controlled_preflight" if args.mode == "controlled" else "readonly_preflight",
        "mode": args.mode,
        "hardware_verified": False,
        "synthetic": False,
        "environment": _build_environment(args.os_build),
        "device": {
            "model_name": model_name,
            "firmware_version": args.firmware,
        },
        "hid_collection": hid_collection,
        "baseline": baseline,
        "checks": checks,
        "timing_entries": timings,
        "aggregates": _compute_aggregates(checks, timings, hid_collection["collection_count"]),
    }


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        prog="collect-hardware-evidence.py",
        description=(
            "Collect sanitized, model-level RigPanel hardware acceptance evidence "
            "(Issue #50 Stage 0 / H6-A) using an isolated temporary LOCALAPPDATA."
        ),
    )
    parser.add_argument(
        "--dry-run",
        action="store_true",
        help="Run without hardware or rigpanel-cli.exe and emit a clearly marked synthetic report.",
    )
    parser.add_argument(
        "--cli",
        help="Path to rigpanel-cli.exe (required unless --dry-run is set).",
    )
    parser.add_argument(
        "--plugin",
        help="Optional path to a .rgp or .rgp.luau plugin package for offline check/metadata.",
    )
    parser.add_argument(
        "--out",
        help="Optional Markdown output path. Written only after allowlist and leak checks pass.",
    )
    parser.add_argument(
        "--mode",
        choices=("readonly", "controlled"),
        default="readonly",
        help="Evidence collection mode (default: readonly). Controlled mode never bypasses DIRECT auth.",
    )
    parser.add_argument("--model", help="Optional model-level device name.")
    parser.add_argument("--firmware", help="Optional firmware version string.")
    parser.add_argument("--os-build", dest="os_build", help="Optional OS build string.")
    parser.add_argument("--usage-page", dest="usage_page", type=_parse_int_arg, help="Optional HID Usage Page (e.g. 0x000C).")
    parser.add_argument("--usage", type=_parse_int_arg, help="Optional HID Usage (e.g. 0x0001).")
    parser.add_argument("--input-bytes", dest="input_bytes", type=_parse_int_arg, help="Optional HID input report size in bytes.")
    parser.add_argument("--output-bytes", dest="output_bytes", type=_parse_int_arg, help="Optional HID output report size in bytes.")
    parser.add_argument("--input-report-id", dest="input_report_id", type=_parse_int_arg, help="Optional HID input report ID (e.g. 0x4B).")
    parser.add_argument("--output-report-id", dest="output_report_id", type=_parse_int_arg, help="Optional HID output report ID (e.g. 0x4B).")
    return parser


def main(argv: Sequence[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    try:
        with isolated_localappdata() as localappdata:
            if args.dry_run:
                report = build_dry_run_report(args)
            else:
                report = collect_preflight_report(args, localappdata)
            markdown = serialize_report(report)
            if args.out:
                write_report_safely(Path(args.out), markdown)
            else:
                sys.stdout.write(markdown)
    except LeakDetectedError as exc:
        sys.stderr.write(f"ERROR: {exc}\n")
        return EXIT_LEAK_DETECTED
    except AllowlistError as exc:
        sys.stderr.write(f"ERROR: allowlist validation failed: {exc}\n")
        return EXIT_ALLOWLIST_ERROR
    except (EvidenceError, OSError, subprocess.SubprocessError) as exc:
        sys.stderr.write(f"ERROR: {exc}\n")
        return 1
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
