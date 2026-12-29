"""Build the synthetic dual-mode ASUS TX75 Analog Keyboard demo .rgp and RGP0 fixture.

Strictly synthetic model-level data derived from docs/research/asus-tx75-analog.md:
no instance strings, serial numbers, vendor binaries, or personal keyboard settings.
"""

import json
from pathlib import Path
import struct
from zipfile import ZIP_STORED, ZipFile, ZipInfo
import zlib


SOURCE = Path(__file__).resolve().parent
OUT = SOURCE.parent
NAME = SOURCE.name

REPORT_ID = 0x02
INPUT_BYTES = 64
OUTPUT_BYTES = 65

CMD_INFO = 0x12
CMD_GET = 0x25
CMD_PROFILE = 0x50
CMD_SET = 0x51

KEY_BASIC_INFO = 0x00
KEY_CURRENT_POWER = 0x01
KEY_POLLING_RATE_GET = 0x15

KEY_RT_SOCD_STATE = 0x01
KEY_KEY_BINDING = 0x0D
KEY_ACTUATION_GLOBAL_V2 = 0xA5
KEY_RT_PER_KEY_V2 = 0xA6
KEY_DEAD_ZONE_GLOBAL_V2 = 0xAA

KEY_PROFILE_SWITCH = 0x00
KEY_PROFILE_SAVE = 0x55
KEY_KEY_BINDING_SET = 0x20
KEY_POLLING_RATE_SET = 0x31
KEY_ACTUATION_GLOBAL_SET = 0x50
KEY_RT_PER_KEY_SET = 0x54
KEY_SOCD_SET = 0x57
KEY_DEAD_ZONE_GLOBAL_SET = 0x58

KEYCODES = {
    "KeyW": 0x1001,
    "KeyA": 0x1002,
    "KeyS": 0x1003,
    "KeyD": 0x1004,
    "Space": 0x1005,
    "encoder_press:0": 0x1006,
}
RATE_CODE = {"1000": 3, "8000": 6}


def u16_le(val):
    return bytes([val & 0xFF, (val >> 8) & 0xFF])


def out65(cmd, key, index=0, payload=b""):
    assert len(payload) <= OUTPUT_BYTES - 5
    head = bytes([REPORT_ID, cmd, key, index & 0xFF, (index >> 8) & 0xFF])
    return (head + payload).ljust(OUTPUT_BYTES, b"\0")


def in64(cmd, key, index=0, payload=b""):
    assert len(payload) <= INPUT_BYTES - 5
    head = bytes([REPORT_ID, cmd, key, index & 0xFF, (index >> 8) & 0xFF])
    return (head + payload).ljust(INPUT_BYTES, b"\0")


def query(cmd, key, index=0, req_payload=b"", reply_index=None, reply_payload=b""):
    r_idx = index if reply_index is None else reply_index
    return {
        "query": {
            "request": out65(cmd, key, index, req_payload).hex(),
            "replies": [in64(cmd, key, r_idx, reply_payload).hex()],
        }
    }


def send(cmd, key, index=0, payload=b"", after_ms=0):
    return {
        "send": {
            "request": out65(cmd, key, index, payload).hex(),
            "after_ms": after_ms,
        }
    }


def basic_info_payload(profile_count=6, active_idx=0):
    # b[4..7] wired FW 1.00.00.20, b[8] profileCount, b[9] effect, b[10] activeIdx,
    # b[11..14] wireless FW 1.00.00.20, b[15] sideLight.
    return bytes([1, 0, 0, 20, profile_count, 0, active_idx, 1, 0, 0, 20, 0])


def q_write_support(profile_count=6, active_idx=0):
    return [query(CMD_INFO, KEY_BASIC_INFO, 0, b"", 0, basic_info_payload(profile_count, active_idx))]


def save_send():
    return send(CMD_PROFILE, KEY_PROFILE_SAVE, 0, b"")


def _encode_png_rgba(width, height, pixel_fn):
    rows = []
    for y in range(height):
        row = bytearray([0])
        ny = (y + 0.5) / height
        for x in range(width):
            nx = (x + 0.5) / width
            row.extend(pixel_fn(nx, ny))
        rows.append(bytes(row))
    raw = zlib.compress(b"".join(rows), 9)

    def chunk(tag, body):
        return struct.pack(">I", len(body)) + tag + body + struct.pack(">I", zlib.crc32(tag + body) & 0xFFFFFFFF)

    ihdr = struct.pack(">IIBBBBB", width, height, 8, 6, 0, 0, 0)
    return b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", ihdr) + chunk(b"IDAT", raw) + chunk(b"IEND", b"")


def make_top_png(width=64, height=64):
    """Create a deterministic top-view 75% keyboard silhouette RGBA PNG."""
    hot = [
        (0.22, 0.24, 0.32, 0.42),
        (0.14, 0.46, 0.24, 0.64),
        (0.26, 0.46, 0.36, 0.64),
        (0.38, 0.46, 0.48, 0.64),
        (0.28, 0.68, 0.72, 0.84),
    ]

    def pixel(nx, ny):
        if 0.06 <= nx <= 0.94 and 0.14 <= ny <= 0.88:
            for x0, y0, x1, y1 in hot:
                if x0 <= nx <= x1 and y0 <= ny <= y1:
                    return (78, 102, 128, 255)
            return (42, 48, 56, 255)
        return (18, 20, 24, 255)

    return _encode_png_rgba(width, height, pixel)


def make_side_png(width=64, height=64):
    """Create a deterministic side-view keyboard profile RGBA PNG."""
    def pixel(nx, ny):
        if 0.08 <= nx <= 0.92 and 0.42 <= ny <= 0.72:
            if 0.72 <= nx <= 0.88 and 0.34 <= ny <= 0.56:
                return (96, 118, 140, 255)
            return (42, 48, 56, 255)
        return (18, 20, 24, 255)

    return _encode_png_rgba(width, height, pixel)


def rt_reply(code, enabled, continuous, press_um, release_um):
    indep = 1 if press_um != release_um else 0
    payload = (
        u16_le(code)
        + u16_le(press_um // 10)
        + u16_le(release_um // 10)
        + bytes([1 if continuous else 0, 1 if enabled else 0])
    )
    return indep, payload


def rt_record(enabled, continuous, press_um, release_um):
    return {
        "record": {
            "enabled": {"bool": enabled},
            "continuous": {"bool": continuous},
            "press_um": {"integer": press_um},
            "release_um": {"integer": release_um},
        }
    }


def build():
    assets_dir = SOURCE / "assets"
    assets_dir.mkdir(parents=True, exist_ok=True)
    top_png_bytes = make_top_png()
    side_png_bytes = make_side_png()
    (assets_dir / "preview-top.png").write_bytes(top_png_bytes)
    (assets_dir / "preview-side.png").write_bytes(side_png_bytes)

    files = sorted(["manifest.toml", "plugin.luau", "assets/preview-top.png", "assets/preview-side.png"])
    with ZipFile(OUT / f"{NAME}.rgp", "w") as package:
        for relative in files:
            item = ZipInfo(relative, date_time=(1980, 1, 1, 0, 0, 0))
            item.create_system = 3
            item.external_attr = 0o100644 << 16
            data = (SOURCE / relative).read_bytes()
            package.writestr(item, data, ZIP_STORED)

    key_w = KEYCODES["KeyW"]
    key_a = KEYCODES["KeyA"]
    key_d = KEYCODES["KeyD"]
    knob = KEYCODES["encoder_press:0"]

    rt_before_indep, rt_before_payload = rt_reply(key_w, False, False, 200, 200)
    rt_after_indep, rt_after_payload = rt_reply(key_w, True, True, 150, 300)
    rt_knob_before_indep, rt_knob_before_payload = rt_reply(knob, False, False, 200, 200)
    rt_knob_after_indep, rt_knob_after_payload = rt_reply(knob, True, False, 250, 250)

    cases = [
        {
            "target": {"standard": "device.firmware_version"},
            "before": {"firmware_version": "1.00.00.20"},
            "exchanges": [
                query(CMD_INFO, KEY_BASIC_INFO, 0, b"", 0, basic_info_payload(6, 0)),
            ],
        },
        {
            "target": {"standard": "power.battery"},
            "before": {
                "record": {
                    "percent": {"integer": 82},
                    "charging": {"bool": False},
                }
            },
            "exchanges": [
                # b[5]=percent, b[6]=sleep(255), b[7]=powerSaving(0), b[8]=charging(0), b[9]=lowThr(20), b[10]=sub(0)
                query(CMD_INFO, KEY_CURRENT_POWER, 0, b"", 0, bytes([0, 82, 255, 0, 0, 20, 0])),
            ],
        },
        {
            "target": {"standard": "keyboard.actuation"},
            "before": {"integer": 2000},
            "write": {"integer": 1250},
            "reject": [{"integer": 3450}, {"integer": 1255}],
            "exchanges": [
                query(CMD_GET, KEY_ACTUATION_GLOBAL_V2, 0, b"", 0, u16_le(0) + u16_le(200)),
                *q_write_support(),
                send(CMD_SET, KEY_ACTUATION_GLOBAL_SET, 0, u16_le(0) + u16_le(125)),
                save_send(),
                query(CMD_GET, KEY_ACTUATION_GLOBAL_V2, 0, b"", 0, u16_le(0) + u16_le(125)),
            ],
        },
        {
            "target": {"standard": "keyboard.dead_zone"},
            "before": {"integer": 200},
            "write": {"integer": 350},
            "reject": [{"integer": 1010}, {"integer": 155}],
            "exchanges": [
                query(CMD_GET, KEY_DEAD_ZONE_GLOBAL_V2, 0, b"", 0, u16_le(0) + bytes([20, 20])),
                *q_write_support(),
                send(CMD_SET, KEY_DEAD_ZONE_GLOBAL_SET, 0, u16_le(0) + bytes([35, 35])),
                save_send(),
                query(CMD_GET, KEY_DEAD_ZONE_GLOBAL_V2, 0, b"", 0, u16_le(0) + bytes([35, 35])),
            ],
        },
        {
            "target": {"standard": "keyboard.rapid_trigger"},
            "selector": {"kind": "trigger", "input": "KeyW"},
            "before": rt_record(False, False, 200, 200),
            "write": rt_record(True, True, 150, 300),
            "reject": [
                rt_record(True, False, 2010, 200),
                rt_record(True, False, 155, 200),
            ],
            "exchanges": [
                query(CMD_GET, KEY_RT_PER_KEY_V2, 0, u16_le(key_w), rt_before_indep, rt_before_payload),
                *q_write_support(),
                send(CMD_SET, KEY_RT_PER_KEY_SET, rt_after_indep, rt_after_payload),
                save_send(),
                query(CMD_GET, KEY_RT_PER_KEY_V2, 0, u16_le(key_w), rt_after_indep, rt_after_payload),
            ],
        },
        {
            "target": {"standard": "keyboard.rapid_trigger"},
            "selector": {"kind": "trigger", "input": "encoder_press:0"},
            "before": rt_record(False, False, 200, 200),
            "write": rt_record(True, False, 250, 250),
            "reject": [
                rt_record(True, False, 0, 200),
            ],
            "exchanges": [
                query(CMD_GET, KEY_RT_PER_KEY_V2, 0, u16_le(knob), rt_knob_before_indep, rt_knob_before_payload),
                *q_write_support(),
                send(CMD_SET, KEY_RT_PER_KEY_SET, rt_knob_after_indep, rt_knob_after_payload),
                save_send(),
                query(CMD_GET, KEY_RT_PER_KEY_V2, 0, u16_le(knob), rt_knob_after_indep, rt_knob_after_payload),
            ],
        },
        {
            "target": {"standard": "keyboard.socd"},
            "before": {"bool": False},
            "write": {"bool": True},
            "reject": [{"integer": 1}],
            "exchanges": [
                query(CMD_GET, KEY_RT_SOCD_STATE, 0, b"", 0, bytes([0])),
                *q_write_support(),
                send(CMD_SET, KEY_SOCD_SET, 0, bytes([1])),
                save_send(),
                query(CMD_GET, KEY_RT_SOCD_STATE, 0, b"", 0, bytes([1])),
            ],
        },
        {
            "target": {"standard": "keyboard.polling_rate"},
            "before": {"choice": "1000"},
            "write": {"choice": "8000"},
            "reject": [{"choice": "4000"}],
            "exchanges": [
                query(CMD_INFO, KEY_POLLING_RATE_GET, 0, b"", 0, bytes([RATE_CODE["1000"]])),
                *q_write_support(),
                send(CMD_SET, KEY_POLLING_RATE_SET, 0, bytes([RATE_CODE["8000"]])),
                query(CMD_INFO, KEY_POLLING_RATE_GET, 0, b"", 0, bytes([RATE_CODE["8000"]])),
            ],
        },
        {
            "target": {"standard": "device.active_profile"},
            "before": {"integer": 1},
            "write": {"integer": 3},
            "reject": [{"integer": 7}, {"integer": 0}],
            "exchanges": [
                query(CMD_INFO, KEY_BASIC_INFO, 0, b"", 0, basic_info_payload(6, 0)),
                *q_write_support(6, 0),
                send(CMD_SET, KEY_PROFILE_SWITCH, 2, b""),
                query(CMD_INFO, KEY_BASIC_INFO, 0, b"", 0, basic_info_payload(6, 2)),
            ],
        },
        {
            "target": {"standard": "keyboard.remap"},
            "selector": {"kind": "trigger", "input": "KeyA"},
            "before": {"trigger_binding": {"kind": "passthrough"}},
            "write": {"trigger_binding": {"kind": "input", "input": "KeyD"}},
            "reject": [
                {"trigger_binding": {"kind": "input", "input": "KeyA"}},
                {"trigger_binding": {"kind": "macro_slot", "slot": 0}},
            ],
            "exchanges": [
                query(CMD_GET, KEY_KEY_BINDING, 0, u16_le(key_a), 0, u16_le(key_a) + u16_le(key_a)),
                *q_write_support(),
                send(CMD_SET, KEY_KEY_BINDING_SET, 0, u16_le(key_a) + u16_le(key_d)),
                save_send(),
                query(CMD_GET, KEY_KEY_BINDING, 0, u16_le(key_a), 0, u16_le(key_a) + u16_le(key_d)),
            ],
        },
    ]

    fixture = json.dumps({"version": 2, "cases": cases}, indent=2, ensure_ascii=False) + "\n"
    (OUT / f"{NAME}.fixture.json").write_text(fixture, encoding="utf-8", newline="\n")
    print(
        f"{NAME}.rgp: {len(files)} entries, {len(cases)} cases, "
        f"top_png={len(top_png_bytes)}B, side_png={len(side_png_bytes)}B"
    )


if __name__ == "__main__":
    build()
