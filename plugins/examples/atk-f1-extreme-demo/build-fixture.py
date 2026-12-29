"""Build the synthetic dual-mode ATK F1 EXTREME 2.0 demo .rgp and RGP0 fixture.

Strictly synthetic values only: no instance strings, serial numbers, vendor
screenshots, or personal mouse settings.
"""

import json
from pathlib import Path
import struct
from zipfile import ZIP_STORED, ZipFile, ZipInfo
import zlib


SOURCE = Path(__file__).resolve().parent
OUT = SOURCE.parent
NAME = SOURCE.name

REPORT_ID = 0x08
CMD_ONLINE = 0x03
CMD_BATTERY = 0x04
CMD_SET_EEPROM = 0x07
CMD_GET_EEPROM = 0x08
CMD_GET_CID_MID = 0x10
CMD_GET_MOUSE_VERSION = 0x12

ADDR_POLLING_RATE = 0
ADDR_ACTIVE_DPI = 4
ADDR_LOD = 10
ADDR_DPI_STAGE_BASE = 12
ADDR_DPI_STAGE_STRIDE = 4
ADDR_DEBOUNCE = 169
ADDR_MOTION_SYNC = 171
ADDR_SENSOR_ANGLE = 189
ADDR_MACRO_BASE = 0x0300
MACRO_SLOT_STRIDE = 384
MACRO_HEADER_LEN = 31
MACRO_PAYLOAD_LEN = 383
MACRO_CHUNK_LEN = 10
MACRO_HEADER = bytes([8] + [2] * 8 + [255] * 22)
assert len(MACRO_HEADER) == MACRO_HEADER_LEN

KEY_ADDRS = {
    "mouse_left": 96,
    "mouse_right": 100,
    "mouse_middle": 104,
    "mouse_back": 108,
    "mouse_forward": 112,
}
MOUSE_MASK = {
    "mouse_left": 1,
    "mouse_right": 2,
    "mouse_middle": 4,
    "mouse_back": 8,
    "mouse_forward": 16,
}
KEY_USAGE = {
    "KeyA": 0x04,
    "KeyB": 0x05,
    "KeyC": 0x06,
}
RATE_CODE = {"125": 8, "250": 4, "500": 2, "1000": 1, "2000": 16, "4000": 32, "8000": 64}
LOD_CODE = {"0.7mm": 3, "1mm": 1, "2mm": 2}


def checksum85(data):
    return (0x55 - sum(data)) & 0xFF


def frame17(cmd, addr=0, data=b""):
    assert len(data) <= 10
    head = bytes([REPORT_ID, cmd, 0, (addr >> 8) & 0xFF, addr & 0xFF, len(data)])
    body = (head + data).ljust(16, b"\0")
    return body + bytes([checksum85(body)])


def with_record_crc(data):
    return data + bytes([checksum85(data)])


def query(cmd, addr=0, req_data=b"", reply_data=b""):
    return {
        "query": {
            "request": frame17(cmd, addr, req_data).hex(),
            "replies": [frame17(cmd, addr, reply_data).hex()],
        }
    }


def send(cmd, addr=0, data=b"", after_ms=0):
    return {
        "send": {
            "request": frame17(cmd, addr, data).hex(),
            "after_ms": after_ms,
        }
    }


def q_get_eeprom(addr, length, reply_data):
    assert len(reply_data) == length
    return query(CMD_GET_EEPROM, addr, bytes([length]), reply_data)


def q_online_and_target():
    return [
        query(CMD_ONLINE, 0, b"", bytes([1, 0, 0, 0])),
        query(CMD_GET_CID_MID, 0, b"", bytes([1, 7])),
    ]


def q_write_support():
    # ensure_online_and_target already ran during the Read phase of the same transaction.
    return [
        query(CMD_GET_MOUSE_VERSION, 0, b"", bytes([3, 0])),
    ]


def sensor_angle_record(angle):
    angle_u8 = angle + 256 if angle < 0 else angle
    angle_switch = 1 if angle != 0 else 0
    return with_record_crc(bytes([angle_u8])) + with_record_crc(bytes([angle_switch]))


def encode_paw3950_axis(val):
    if 10 <= val <= 10000 and val % 10 == 0:
        return val // 10 - 1, 0
    if 10050 <= val <= 30000 and (val - 10050) % 50 == 0:
        return (val - 10050) // 50, 2
    if 30100 <= val <= 42000 and val % 100 == 0:
        return (val // 2 - 10050) // 50, 3
    raise ValueError(f"invalid DPI {val}")


def dpi_record(x, y):
    cx, fx = encode_paw3950_axis(x)
    cy, fy = encode_paw3950_axis(y)
    ex = (((cy >> 8) & 3) << 6) | (((cx >> 8) & 3) << 2) | fx | (fy << 4)
    return with_record_crc(bytes([cx & 0xFF, cy & 0xFF, ex]))


def macro_payload(steps):
    buf = bytearray(MACRO_PAYLOAD_LEN)
    buf[:MACRO_HEADER_LEN] = MACRO_HEADER
    buf[MACRO_HEADER_LEN] = len(steps)
    checksum_data = bytearray([len(steps)])
    for idx, (kind, code, delay_ms) in enumerate(steps):
        pos = MACRO_HEADER_LEN + 1 + idx * 5
        entry = bytes([kind, code, 0, (delay_ms >> 8) & 0xFF, delay_ms & 0xFF])
        buf[pos : pos + 5] = entry
        checksum_data.extend(entry)
    buf[MACRO_HEADER_LEN + 1 + len(steps) * 5] = checksum85(checksum_data)
    return bytes(buf)


def macro_read_exchanges(slot, steps):
    base = ADDR_MACRO_BASE + slot * MACRO_SLOT_STRIDE
    raw = macro_payload(steps)
    out = []
    hdr_total = MACRO_HEADER_LEN + 1
    offset = 0
    while offset < hdr_total:
        chunk = min(MACRO_CHUNK_LEN, hdr_total - offset)
        out.append(q_get_eeprom(base + offset, chunk, raw[offset : offset + chunk]))
        offset += chunk
    tail_total = len(steps) * 5 + 1
    offset = 0
    while offset < tail_total:
        chunk = min(MACRO_CHUNK_LEN, tail_total - offset)
        out.append(
            q_get_eeprom(
                base + hdr_total + offset,
                chunk,
                raw[hdr_total + offset : hdr_total + offset + chunk],
            )
        )
        offset += chunk
    return out


def macro_write_exchanges(slot, steps):
    base = ADDR_MACRO_BASE + slot * MACRO_SLOT_STRIDE
    raw = macro_payload(steps)
    frames = []
    offset = 0
    while offset < MACRO_PAYLOAD_LEN:
        chunk = min(MACRO_CHUNK_LEN, MACRO_PAYLOAD_LEN - offset)
        frames.append(send(CMD_SET_EEPROM, base + offset, raw[offset : offset + chunk], 0))
        offset += chunk
    assert len(frames) == 39
    return frames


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
    """Create a deterministic top-view mouse silhouette RGBA PNG with stdlib."""
    def pixel(nx, ny):
        dx = (nx - 0.5) / 0.30
        dy = (ny - 0.5) / 0.42
        if dx * dx + dy * dy <= 1.0:
            if 0.08 <= ny <= 0.36 and (0.20 <= nx <= 0.47 or 0.53 <= nx <= 0.80):
                return (62, 72, 86, 255)
            if 0.14 <= ny <= 0.30 and 0.47 <= nx <= 0.53:
                return (96, 112, 132, 255)
            return (42, 48, 56, 255)
        return (18, 20, 24, 255)

    return _encode_png_rgba(width, height, pixel)


def make_side_png(width=64, height=64):
    """Create a deterministic side-view mouse silhouette RGBA PNG with stdlib."""
    def pixel(nx, ny):
        dx = (nx - 0.5) / 0.42
        dy = (ny - 0.62) / 0.24
        if ny <= 0.66 and dx * dx + dy * dy <= 1.0:
            if 0.34 <= ny <= 0.48 and (0.30 <= nx <= 0.48 or 0.52 <= nx <= 0.70):
                return (88, 106, 128, 255)
            return (42, 48, 56, 255)
        return (18, 20, 24, 255)

    return _encode_png_rgba(width, height, pixel)


def dpi_stage_case(stage_index, before_xy, write_xy, reject_xy):
    addr = ADDR_DPI_STAGE_BASE + stage_index * ADDR_DPI_STAGE_STRIDE
    assert 12 <= addr <= 40 and addr + 4 <= 44
    return {
        "target": {"standard": "mouse.dpi.stage"},
        "selector": {"kind": "stage", "index": stage_index},
        "before": {"record": {"x": {"integer": before_xy[0]}, "y": {"integer": before_xy[1]}}},
        "write": {"record": {"x": {"integer": write_xy[0]}, "y": {"integer": write_xy[1]}}},
        "reject": [{"record": {"x": {"integer": reject_xy[0]}, "y": {"integer": reject_xy[1]}}}],
        "exchanges": [
            *q_online_and_target(),
            q_get_eeprom(addr, 4, dpi_record(*before_xy)),
            *q_write_support(),
            send(CMD_SET_EEPROM, addr, dpi_record(*write_xy)),
            q_get_eeprom(addr, 4, dpi_record(*write_xy)),
        ],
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

    macro_before_steps = [(0x81, KEY_USAGE["KeyA"], 12), (0x41, KEY_USAGE["KeyA"], 0)]
    macro_after_steps = [
        (0x81, KEY_USAGE["KeyA"], 20),
        (0x41, KEY_USAGE["KeyA"], 10),
        (0x81, KEY_USAGE["KeyB"], 15),
        (0x41, KEY_USAGE["KeyB"], 0),
    ]
    macro_before = {
        "ir_version": 1,
        "trigger_mode": "once_on_press",
        "events": [
            {"op": "key_down", "input": "KeyA"},
            {"op": "delay", "ms": 12},
            {"op": "key_up", "input": "KeyA"},
        ],
    }
    # Write uses compact key_tap actions; normalized readback returns explicit down/delay/up.
    macro_write = {
        "ir_version": 1,
        "trigger_mode": "once_on_press",
        "events": [
            {"op": "key_tap", "input": "KeyA", "hold_ms": 20},
            {"op": "delay", "ms": 10},
            {"op": "key_tap", "input": "KeyB", "hold_ms": 15},
        ],
    }
    macro_reject = {
        "ir_version": 1,
        "trigger_mode": "once_on_press",
        "events": [{"op": "key_down", "input": "KeyA"}],
    }
    macro_leading_delay_reject = {
        "ir_version": 1,
        "trigger_mode": "once_on_press",
        "events": [
            {"op": "delay", "ms": 10},
            {"op": "key_tap", "input": "KeyA", "hold_ms": 10},
        ],
    }

    cases = [
        {
            "target": {"standard": "device.firmware_version"},
            "before": {"firmware_version": "3.00"},
            "exchanges": [query(CMD_GET_MOUSE_VERSION, 0, b"", bytes([3, 0]))],
        },
        {
            "target": {"standard": "power.battery"},
            "before": {
                "record": {
                    "percent": {"integer": 76},
                    "charging": {"bool": False},
                }
            },
            "exchanges": [
                *q_online_and_target(),
                query(CMD_BATTERY, 0, b"", bytes([76, 0, 0x0F, 0xA0])),
            ],
        },
        {
            "target": {"standard": "mouse.dpi.active"},
            "before": {"integer": 2},
            "write": {"integer": 3},
            "reject": [{"integer": 9}],
            "exchanges": [
                *q_online_and_target(),
                q_get_eeprom(ADDR_ACTIVE_DPI, 2, with_record_crc(bytes([1]))),
                *q_write_support(),
                send(CMD_SET_EEPROM, ADDR_ACTIVE_DPI, with_record_crc(bytes([2]))),
                q_get_eeprom(ADDR_ACTIVE_DPI, 2, with_record_crc(bytes([2]))),
            ],
        },
        dpi_stage_case(0, (400, 400), (800, 1600), (805, 800)),
        dpi_stage_case(4, (1600, 1600), (3200, 3200), (10025, 1000)),
        dpi_stage_case(7, (6400, 6400), (12050, 24000), (42100, 800)),
        {
            "target": {"standard": "mouse.polling_rate"},
            "before": {"choice": "1000"},
            "write": {"choice": "2000"},
            "reject": [{"choice": "3000"}],
            "exchanges": [
                *q_online_and_target(),
                q_get_eeprom(ADDR_POLLING_RATE, 2, with_record_crc(bytes([RATE_CODE["1000"]]))),
                *q_write_support(),
                send(CMD_SET_EEPROM, ADDR_POLLING_RATE, with_record_crc(bytes([RATE_CODE["2000"]]))),
                q_get_eeprom(ADDR_POLLING_RATE, 2, with_record_crc(bytes([RATE_CODE["2000"]]))),
            ],
        },
        {
            "target": {"standard": "mouse.lod"},
            "before": {"choice": "1mm"},
            "write": {"choice": "2mm"},
            "reject": [{"choice": "3mm"}],
            "exchanges": [
                *q_online_and_target(),
                q_get_eeprom(ADDR_LOD, 2, with_record_crc(bytes([LOD_CODE["1mm"]]))),
                *q_write_support(),
                send(CMD_SET_EEPROM, ADDR_LOD, with_record_crc(bytes([LOD_CODE["2mm"]]))),
                q_get_eeprom(ADDR_LOD, 2, with_record_crc(bytes([LOD_CODE["2mm"]]))),
            ],
        },
        {
            "target": {"standard": "mouse.debounce"},
            "before": {"choice": "2ms"},
            "write": {"choice": "4ms"},
            "reject": [{"choice": "3ms"}],
            "exchanges": [
                *q_online_and_target(),
                q_get_eeprom(ADDR_DEBOUNCE, 2, with_record_crc(bytes([2]))),
                *q_write_support(),
                send(CMD_SET_EEPROM, ADDR_DEBOUNCE, with_record_crc(bytes([4]))),
                q_get_eeprom(ADDR_DEBOUNCE, 2, with_record_crc(bytes([4]))),
            ],
        },
        {
            "target": {"standard": "mouse.sensor_angle"},
            "before": {"integer": 0},
            "write": {"integer": -3},
            "reject": [{"integer": 31}],
            "exchanges": [
                *q_online_and_target(),
                q_get_eeprom(ADDR_SENSOR_ANGLE, 4, sensor_angle_record(0)),
                *q_write_support(),
                send(CMD_SET_EEPROM, ADDR_SENSOR_ANGLE, sensor_angle_record(-3)),
                q_get_eeprom(ADDR_SENSOR_ANGLE, 4, sensor_angle_record(-3)),
            ],
        },
        {
            "target": {"standard": "mouse.motion_sync"},
            "before": {"bool": False},
            "write": {"bool": True},
            "reject": [{"integer": 1}],
            "exchanges": [
                *q_online_and_target(),
                q_get_eeprom(ADDR_MOTION_SYNC, 2, with_record_crc(bytes([0]))),
                *q_write_support(),
                send(CMD_SET_EEPROM, ADDR_MOTION_SYNC, with_record_crc(bytes([1]))),
                q_get_eeprom(ADDR_MOTION_SYNC, 2, with_record_crc(bytes([1]))),
            ],
        },
        {
            "target": {"standard": "mouse.remap"},
            "selector": {"kind": "trigger", "input": "mouse_back"},
            "before": {"trigger_binding": {"kind": "passthrough"}},
            "write": {"trigger_binding": {"kind": "macro_slot", "slot": 1}},
            "reject": [
                {"trigger_binding": {"kind": "macro_slot", "slot": 12}},
                {"trigger_binding": {"kind": "input", "input": "mouse_back"}},
            ],
            "exchanges": [
                *q_online_and_target(),
                q_get_eeprom(KEY_ADDRS["mouse_back"], 4, with_record_crc(bytes([1, MOUSE_MASK["mouse_back"], 0]))),
                *q_write_support(),
                send(CMD_SET_EEPROM, KEY_ADDRS["mouse_back"], with_record_crc(bytes([6, 1, 254]))),
                q_get_eeprom(KEY_ADDRS["mouse_back"], 4, with_record_crc(bytes([6, 1, 254]))),
            ],
        },
        {
            "target": {"standard": "macro.onboard"},
            "selector": {"kind": "macro_slot", "slot": 0},
            "before": {"onboard_macro": macro_before},
            "write": {"onboard_macro": macro_write},
            "reject": [
                {"onboard_macro": macro_reject},
                {"onboard_macro": macro_leading_delay_reject},
            ],
            "exchanges": [
                *q_online_and_target(),
                *macro_read_exchanges(0, macro_before_steps),
                *q_write_support(),
                *macro_write_exchanges(0, macro_after_steps),
                *macro_read_exchanges(0, macro_after_steps),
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
