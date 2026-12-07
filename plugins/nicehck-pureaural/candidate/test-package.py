"""Exercise the candidate packer through its CLI, including its read-only check."""

import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
from zipfile import ZIP_STORED, ZipFile


ROOT = Path(__file__).resolve().parent
PACKER = ROOT / "build-package.py"


class CandidatePackageTest(unittest.TestCase):
    def test_checked_in_zip_matches_sources(self):
        subprocess.run([sys.executable, PACKER, "--check"], check=True)

    def test_resource_roots_must_be_directories(self):
        with tempfile.TemporaryDirectory(prefix="rigpanel-candidate-pack-") as location:
            root = Path(location)
            packer = shutil.copy(PACKER, root)
            for name in ("manifest.toml", "plugin.luau"):
                (root / name).write_bytes(b"source")
            for name in ("assets", "presets"):
                with self.subTest(name=name):
                    (root / name).write_bytes(b"not a directory")
                    self.assertNotEqual(subprocess.run(
                        [sys.executable, packer], capture_output=True
                    ).returncode, 0)
                    (root / name).unlink()

    def test_linked_sources_are_rejected(self):
        with tempfile.TemporaryDirectory(prefix="rigpanel-candidate-pack-") as location:
            root = Path(location)
            packer = shutil.copy(PACKER, root)
            target = root / "other"
            target.write_bytes(b"not a package source")
            for name in ("manifest.toml", "plugin.luau"):
                (root / name).write_bytes(b"source")
            for name in ("manifest.toml", "plugin.luau", "presets", "assets"):
                with self.subTest(name=name):
                    path = root / name
                    if path.exists():
                        path.unlink()
                    try:
                        path.symlink_to(target)
                    except OSError as error:
                        if getattr(error, "winerror", None) == 1314:
                            self.skipTest("Creating symbolic links requires Windows Developer Mode")
                        raise
                    self.assertNotEqual(subprocess.run(
                        [sys.executable, packer], capture_output=True
                    ).returncode, 0)
                    path.unlink()
                    if name in ("manifest.toml", "plugin.luau"):
                        path.write_bytes(b"source")

    def test_resources_are_reproducible_and_verbatim(self):
        # Include nested paths, bytes invalid as UTF-8, and both kinds of line endings.
        files = {
            "presets/z.json": b"{}\r\n",
            "plugin.luau": b"-- text\r\nreturn {}\n",
            "assets/dac/front.png": b"\x89PNG\r\n\x1a\n\x00\xff",
            "presets/a/list.json": b"{}\n",
            "manifest.toml": b"schema_version = 3\n",
        }
        with tempfile.TemporaryDirectory(prefix="rigpanel-candidate-pack-") as location:
            root = Path(location)
            packer = shutil.copy(PACKER, root)
            package = root / "nicehck.pureaural.rgp"
            (root / "fixture.json").write_bytes(b"outside the package")
            for name, data in files.items():
                path = root / name
                path.parent.mkdir(exist_ok=True, parents=True)
                path.write_bytes(data)
            subprocess.run([sys.executable, packer], check=True)
            original = package.read_bytes()
            with ZipFile(package) as archive:
                self.assertEqual(archive.namelist(), sorted(files))
                for entry in archive.infolist():
                    self.assertEqual(archive.read(entry), files[entry.filename])
                    self.assertEqual(entry.date_time, (1980, 1, 1, 0, 0, 0))
                    self.assertEqual(entry.create_system, 3)
                    self.assertEqual(entry.external_attr, 0o100644 << 16)
                    self.assertEqual(entry.compress_type, ZIP_STORED)

            for name in files:
                os.utime(root / name, (1_000_000_000, 1_000_000_000))
            subprocess.run([sys.executable, packer], check=True)
            self.assertEqual(package.read_bytes(), original)
            (root / "presets/z.json").write_bytes(b"{}\n")
            check = subprocess.run([sys.executable, packer, "--check"], capture_output=True)
            self.assertEqual(check.returncode, 1)
            self.assertEqual(package.read_bytes(), original)


if __name__ == "__main__":
    unittest.main()
