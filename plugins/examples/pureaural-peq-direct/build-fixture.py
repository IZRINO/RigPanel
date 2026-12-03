"""Build the example ZIP and synthetic RGP0 fixture from model-level evidence."""

import json
import math
from pathlib import Path
import struct
from zipfile import ZIP_STORED, ZipFile, ZipInfo


SOURCE = Path(__file__).resolve().parent
OUT = SOURCE.parent
NAME = SOURCE.name
REPORT_ID = 0x4B
PRESET = 7  # Synthetic active index, preserved on both sides of the transaction.


def payload(reply):
    return reply.ljust(64, b"\0").hex()


def query(request, reply):
    return {"query": {"request": request.hex(), "replies": [payload(reply)]}}


def timeout(request):
    return {"clean_input_timeout": {"request": request.hex()}}


def send(request, after_ms=20):
    return {"send": {"request": request.hex(), "after_ms": after_ms}}


def band_output(band, index, gain):
    # Design formula for a peaking biquad. The Luau adapter instead calls the
    # host's fixed-point helper and must match these synthetic expected words.
    frequency, boost, quality = (
        band["frequency_hz"], band["gain_cdb"], band["q_centi"],
    )
    omega = math.tau * frequency / 96000
    amplitude = 10 ** (boost / 4000)
    alpha = math.sin(omega) * 50 / quality
    a0 = 1 + alpha / amplitude
    b0 = (1 + alpha * amplitude) / a0
    b1 = -2 * math.cos(omega) / a0
    b2 = (1 - alpha * amplitude) / a0
    words = (b0, b1, b2, -b1, -(1 - alpha / amplitude) / a0)
    return bytes((REPORT_ID, 1, 9, 33, 0, index, 0, 0)) + struct.pack(
        "<5iHhhBbB",
        *(math.floor(word * 2**30 + 0.5) for word in words),
        frequency, (quality * 256 + 50) // 100, (boost * 256 + 50) // 100,
        2, gain, PRESET,
    )


def gain_reply(gain):
    return b"\x4b\x80\x03\x02" + struct.pack("<h", gain * 256)


def band_queries(curve):
    gain = curve["preamp_db"]
    for index, band in enumerate(curve["bands"]):
        report = band_output(band, index, gain)
        yield query(bytes((REPORT_ID, 0x80, 9, 0, 0, index)), b"\x4b\x80\x09\x00" + report[4:])


def curve_queries(curve):
    yield from band_queries(curve)
    yield query(b"\x4b\x80\x03", gain_reply(curve["preamp_db"]))


def build():
    files = ["manifest.toml", "plugin.luau", "presets/synthetic.json"]
    with ZipFile(OUT / f"{NAME}.rgp", "w") as package:
        for relative in files:
            item = ZipInfo(relative, date_time=(1980, 1, 1, 0, 0, 0))
            item.create_system = 3
            item.external_attr = 0o100644 << 16
            package.writestr(item, (SOURCE / relative).read_text(encoding="utf-8"), ZIP_STORED)

    desired = json.loads((SOURCE / files[-1]).read_text(encoding="utf-8"))["presets"][0]["curve"]
    before = {
        "preamp_db": 0,
        "bands": [dict(band, gain_cdb=0) for band in desired["bands"]],
    }
    bad = dict(desired, preamp_db=-13)
    firmware = query(b"\x4b\x80\x0c", b"\x4b\x80\x0c\x00" + b"0.5\0")
    dac = b"\x4b\x80\x03"
    # Exercise one recovery in each permitted phase. Separate tests consume
    # the same fixture with those optional timeouts removed for the happy path.
    peq = [
        timeout(b"\x4b\x80\x09\x00\x00\x00"),
        *curve_queries(before), *curve_queries(before),
        firmware,
        *(send(band_output(band, index, desired["preamp_db"])) for index, band in enumerate(desired["bands"])),
        send(b"\x4b\x01\x0a\x04\x00\x00\xff\xff"),
        send(b"\x4b\x01\x01"),
        timeout(dac), query(dac, gain_reply(0)), query(dac, gain_reply(0)),
        send(b"\x4b\x01\x03\x02" + struct.pack("<h", desired["preamp_db"] * 256)),
        send(b"\x4b\x01\x04", 0),
        timeout(b"\x4b\x80\x09\x00\x00\x00"),
        *curve_queries(desired), *curve_queries(desired),
    ]
    cases = [
        {
            "target": {"standard": "audio.eq.peq"},
            "before": {"peq": before},
            "write": {"peq": desired},
            "reject": [{"peq": bad}],
            "exchanges": peq,
        },
        {
            "target": {"standard": "device.firmware_version"},
            "before": {"firmware_version": "0.5"},
            "exchanges": [firmware],
        },
        {
            "target": {"custom": "peq_preset_index"},
            "before": {"integer": PRESET},
            "exchanges": list(band_queries(before)),
        },
    ]
    fixture = json.dumps({"version": 2, "cases": cases}, indent=2, ensure_ascii=False) + "\n"
    (OUT / f"{NAME}.fixture.json").write_text(fixture, encoding="utf-8", newline="\n")
    print(f"{NAME}.rgp: {len(files)} entries, {len(peq)} PEQ exchanges, "
          f"{len(cases[-1]['exchanges'])} preset-index queries")


if __name__ == "__main__":
    build()
