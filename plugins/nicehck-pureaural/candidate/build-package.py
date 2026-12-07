"""Reproduce the isolated PureAural v3 candidate; never import or publish it."""

import argparse
import hashlib
import io
from pathlib import Path
import stat
from zipfile import ZIP_STORED, ZipFile, ZipInfo


def package_files(root):
    """Use the publisher's paths, POSIX name order and regular-file policy."""
    files = ["manifest.toml", "plugin.luau"]

    def add_resources(path):
        mode = path.lstat()
        if getattr(mode, "st_file_attributes", 0) & stat.FILE_ATTRIBUTE_REPARSE_POINT:
            raise ValueError(f"Expected a regular resource: {path}")
        if stat.S_ISDIR(mode.st_mode):
            for child in path.iterdir():
                add_resources(child)
        elif stat.S_ISREG(mode.st_mode):
            files.append(path.relative_to(root).as_posix())
        else:
            raise ValueError(f"Expected a regular resource: {path}")

    for directory in ("assets", "presets"):
        path = root / directory
        if path.is_dir():
            add_resources(path)
    return sorted(files)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="check the existing ZIP without writing")
    args = parser.parse_args()
    root = Path(__file__).resolve().parent
    package = root / "nicehck.pureaural.rgp"
    output = io.BytesIO()
    with ZipFile(output, "w", compression=ZIP_STORED, allowZip64=False) as archive:
        for name in package_files(root):
            entry = ZipInfo(name, date_time=(1980, 1, 1, 0, 0, 0))
            entry.create_system = 3
            entry.external_attr = 0o100644 << 16
            archive.writestr(entry, (root / name).read_bytes())
    data = output.getvalue()
    if args.check:
        if package.read_bytes() != data:
            parser.exit(1, "Candidate ZIP does not match its sources.\n")
    else:
        package.write_bytes(data)
    print(f"{package.name}: {hashlib.sha256(data).hexdigest()} ({len(data)} bytes)")


if __name__ == "__main__":
    main()
