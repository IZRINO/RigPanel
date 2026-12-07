"""Reproduce the isolated PureAural v3 candidate; never import or publish it."""

import argparse
import hashlib
import io
from pathlib import Path
from zipfile import ZIP_STORED, ZipFile, ZipInfo


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="check the existing ZIP without writing")
    args = parser.parse_args()
    root = Path(__file__).resolve().parent
    package = root / "nicehck.pureaural.rgp"
    output = io.BytesIO()
    with ZipFile(output, "w", compression=ZIP_STORED, allowZip64=False) as archive:
        for name in ("manifest.toml", "plugin.luau"):
            entry = ZipInfo(name, date_time=(1980, 1, 1, 0, 0, 0))
            entry.create_system = 3
            entry.external_attr = 0o100644 << 16
            archive.writestr(entry, (root / name).read_text(encoding="utf-8").encode("utf-8"))
    data = output.getvalue()
    if args.check:
        if package.read_bytes() != data:
            parser.exit(1, "Candidate ZIP does not match its sources.\n")
    else:
        package.write_bytes(data)
    print(f"{package.name}: {hashlib.sha256(data).hexdigest()} ({len(data)} bytes)")


if __name__ == "__main__":
    main()
