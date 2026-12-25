"""Reproduce the isolated PureAural v3 candidate; never import or publish it."""

import argparse
import hashlib
import io
import os
from pathlib import Path
import re
import stat
import tempfile
from zipfile import ZIP_STORED, ZipFile, ZipInfo


PREVIEW_ENTRY = "assets/preview.webp"
MAX_IMAGE_SIDE = 2048
MAX_IMAGE_PIXELS = 2 * 1024 * 1024
MAX_PACKAGE_BYTES = 4 * 1024 * 1024
MAX_ZIP_ENTRIES = 128
TABLE_HEADER_RE = re.compile(r"^\s*\[")
SCHEMA_V3_RE = re.compile(r"^schema_version\s*=\s*3\s*(?:#.*)?$")
DEVICE_IMAGE_RE = re.compile(r"^device_image\s*=\s*(.+?)\s*(?:#.*)?$")


def input_mode(path):
    info = path.lstat()
    if (stat.S_ISLNK(info.st_mode)
            or getattr(info, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT):
        raise ValueError(f"Package inputs cannot be links: {path}")
    return info.st_mode


def validate_preview_webp(data):
    """Verify static transparent WebP header matching RigPanel's resource gate."""
    if not data or len(data) < 12 or data[:4] != b"RIFF" or data[8:12] != b"WEBP":
        raise ValueError("Preview image must be a valid RIFF/WEBP file")
    if int.from_bytes(data[4:8], "little") + 8 != len(data):
        raise ValueError("Preview WebP has corrupted RIFF length")
    pos = 12
    first = True
    canvas = None
    frame = None
    vp8x_alpha = False
    has_alph = False
    vp8l_alpha = False
    bitstream = None
    while pos < len(data):
        if pos + 8 > len(data):
            raise ValueError("Preview WebP has truncated chunk header")
        kind = data[pos:pos + 4]
        length = int.from_bytes(data[pos + 4:pos + 8], "little")
        end = pos + 8 + length
        padded = end + (length % 2)
        if padded > len(data):
            raise ValueError("Preview WebP has truncated chunk payload")
        payload = data[pos + 8:end]
        pos = padded
        if kind == b"VP8X" and first:
            if len(payload) != 10 or (payload[0] & 0xC3) != 0 or payload[1:4] != b"\x00\x00\x00":
                raise ValueError("Preview WebP must be static with valid VP8X header")
            vp8x_alpha = bool(payload[0] & 0x10)
            w = int.from_bytes(payload[4:7] + b"\x00", "little") + 1
            h = int.from_bytes(payload[7:10] + b"\x00", "little") + 1
            if not (1 <= w <= MAX_IMAGE_SIDE and 1 <= h <= MAX_IMAGE_SIDE and w * h <= MAX_IMAGE_PIXELS):
                raise ValueError("Preview WebP dimensions exceed RigPanel limits")
            canvas = (w, h)
        elif kind == b"ALPH":
            if first or canvas is None or not payload:
                raise ValueError("Preview WebP has invalid ALPH chunk")
            has_alph = True
        elif kind == b"VP8 ":
            if frame is not None or len(payload) < 10 or (payload[0] & 1) != 0 or payload[3:6] != b"\x9d\x01\x2a":
                raise ValueError("Preview WebP has invalid VP8 frame")
            w = int.from_bytes(payload[6:8], "little") & 0x3FFF
            h = int.from_bytes(payload[8:10], "little") & 0x3FFF
            if not (1 <= w <= MAX_IMAGE_SIDE and 1 <= h <= MAX_IMAGE_SIDE and w * h <= MAX_IMAGE_PIXELS):
                raise ValueError("Preview WebP dimensions exceed RigPanel limits")
            if canvas is not None and canvas != (w, h):
                raise ValueError("Preview WebP canvas and frame size mismatch")
            frame = (w, h)
            bitstream = "vp8"
        elif kind == b"VP8L":
            if frame is not None or len(payload) < 5 or payload[0] != 0x2F:
                raise ValueError("Preview WebP has invalid VP8L frame")
            hdr = int.from_bytes(payload[1:5], "little")
            if (hdr >> 29) != 0:
                raise ValueError("Preview WebP uses unsupported VP8L version")
            w = (hdr & 0x3FFF) + 1
            h = ((hdr >> 14) & 0x3FFF) + 1
            if not (1 <= w <= MAX_IMAGE_SIDE and 1 <= h <= MAX_IMAGE_SIDE and w * h <= MAX_IMAGE_PIXELS):
                raise ValueError("Preview WebP dimensions exceed RigPanel limits")
            if canvas is not None and canvas != (w, h):
                raise ValueError("Preview WebP canvas and frame size mismatch")
            vp8l_alpha = bool((hdr >> 28) & 1)
            frame = (w, h)
            bitstream = "vp8l"
        elif kind in (b"VP8X", b"ANIM", b"ANMF") or first:
            raise ValueError("Preview WebP must be a static image")
        first = False
    if frame is None or bitstream is None:
        raise ValueError("Preview WebP contains no image frame")
    if bitstream == "vp8l":
        if not vp8l_alpha or (canvas is not None and not vp8x_alpha):
            raise ValueError("Preview WebP must declare an alpha channel")
    elif not (canvas is not None and vp8x_alpha and has_alph):
        raise ValueError("Preview WebP must declare an alpha channel")


def inject_or_verify_device_image(manifest_bytes):
    """Ensure top-level Manifest v3 declares device_image = \"assets/preview.webp\"."""
    text = manifest_bytes.decode("utf-8")
    newline = "\r\n" if "\r\n" in text else "\n"
    lines = text.splitlines(keepends=True)
    header_end = len(lines)
    for index, line in enumerate(lines):
        if TABLE_HEADER_RE.match(line):
            header_end = index
            break
    schema_line = None
    for index in range(header_end):
        stripped = lines[index].rstrip("\r\n")
        if SCHEMA_V3_RE.match(stripped):
            schema_line = index
        match = DEVICE_IMAGE_RE.match(stripped)
        if match:
            if schema_line is None and not any(
                SCHEMA_V3_RE.match(lines[i].rstrip("\r\n")) for i in range(header_end)
            ):
                raise ValueError("Staged --preview requires Manifest schema_version = 3")
            declared = match.group(1).strip()
            if declared != f'"{PREVIEW_ENTRY}"':
                raise ValueError(
                    f"manifest.toml already declares conflicting device_image = {declared}"
                )
            return manifest_bytes
    if schema_line is None:
        raise ValueError("Staged --preview requires Manifest schema_version = 3")
    lines.insert(schema_line + 1, f'device_image = "{PREVIEW_ENTRY}"{newline}')
    return "".join(lines).encode("utf-8")


def resource_files(directory):
    for path in directory.iterdir():
        mode = input_mode(path)
        if stat.S_ISDIR(mode):
            yield from resource_files(path)
        elif stat.S_ISREG(mode):
            yield path
        else:
            raise ValueError(f"Expected a regular resource: {path}")


def package_files(root):
    """Use the publisher's paths, POSIX name order and regular-file policy."""
    sources = [root / "manifest.toml", root / "plugin.luau"]
    for path in sources:
        if not stat.S_ISREG(input_mode(path)):
            raise ValueError(f"Expected a regular source file: {path}")
    for directory in ("assets", "presets"):
        path = root / directory
        try:
            mode = input_mode(path)
        except FileNotFoundError:
            continue
        if not stat.S_ISDIR(mode):
            raise ValueError(f"Expected a resource directory: {path}")
        sources.extend(resource_files(path))
    return sorted(path.relative_to(root).as_posix() for path in sources)


def write_output_atomic(path, data):
    try:
        mode = input_mode(path)
    except FileNotFoundError:
        mode = None
    if mode is not None and not stat.S_ISREG(mode):
        raise ValueError(f"Output path exists and is not a regular file: {path}")
    path.parent.mkdir(parents=True, exist_ok=True)
    fd, tmp_name = tempfile.mkstemp(prefix=f".{path.name}.", dir=str(path.parent))
    tmp_path = Path(tmp_name)
    try:
        with os.fdopen(fd, "wb") as handle:
            handle.write(data)
        os.replace(tmp_path, path)
    except BaseException:
        tmp_path.unlink(missing_ok=True)
        raise


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="check the existing ZIP without writing")
    parser.add_argument(
        "--preview",
        help=f"stage a static transparent WebP preview as {PREVIEW_ENTRY} and inject/verify Manifest v3 device_image",
    )
    parser.add_argument(
        "--out",
        help="output path for the packaged .rgp (required when --preview is used without --check)",
    )
    args = parser.parse_args()
    root = Path(__file__).resolve().parent
    default_package = root / "nicehck.pureaural.rgp"
    if args.preview and not args.out:
        parser.exit(
            2,
            "--out <path> is required with --preview to preserve the pinned candidate ZIP.\n",
        )
    package = Path(args.out) if args.out else default_package

    entries = {name: (root / name).read_bytes() for name in package_files(root)}
    if args.preview:
        preview_path = Path(args.preview)
        if not stat.S_ISREG(input_mode(preview_path)):
            raise ValueError(f"Expected a regular preview file: {preview_path}")
        if PREVIEW_ENTRY in entries:
            raise ValueError(f"Source directory already contains {PREVIEW_ENTRY}")
        preview_bytes = preview_path.read_bytes()
        validate_preview_webp(preview_bytes)
        entries["manifest.toml"] = inject_or_verify_device_image(entries["manifest.toml"])
        entries[PREVIEW_ENTRY] = preview_bytes
        if len(entries) > MAX_ZIP_ENTRIES:
            raise ValueError(f"Package entry count exceeds {MAX_ZIP_ENTRIES}")

    output = io.BytesIO()
    with ZipFile(output, "w", compression=ZIP_STORED, allowZip64=False) as archive:
        for name in sorted(entries):
            entry = ZipInfo(name, date_time=(1980, 1, 1, 0, 0, 0))
            entry.create_system = 3
            entry.external_attr = 0o100644 << 16
            archive.writestr(entry, entries[name])
    data = output.getvalue()
    if args.preview and len(data) > MAX_PACKAGE_BYTES:
        raise ValueError(f"Staged package size {len(data)} exceeds {MAX_PACKAGE_BYTES} bytes")
    if args.check:
        if package.read_bytes() != data:
            parser.exit(1, "Candidate ZIP does not match its sources.\n")
    elif args.out:
        write_output_atomic(package, data)
    else:
        package.write_bytes(data)
    print(f"{package.name}: {hashlib.sha256(data).hexdigest()} ({len(data)} bytes)")


if __name__ == "__main__":
    main()
