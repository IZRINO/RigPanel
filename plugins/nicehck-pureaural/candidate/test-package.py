"""Exercise the candidate packer through its CLI, including its read-only check."""

import hashlib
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
PINNED_ZIP_SHA256 = "8073075335760a2178bc0ed7ed368c035a5028a5af37d140d46dbab439dcee29"


def synthetic_transparent_webp(width=960, height=480, alpha=True):
    hdr = ((width - 1) & 0x3FFF) | (((height - 1) & 0x3FFF) << 14) | ((1 if alpha else 0) << 28)
    vp8l_payload = b"\x2f" + hdr.to_bytes(4, "little") + b"\x00\x00\x00"
    vp8l_chunk = b"VP8L" + len(vp8l_payload).to_bytes(4, "little") + vp8l_payload
    body = b"WEBP" + vp8l_chunk
    return b"RIFF" + len(body).to_bytes(4, "little") + body


class CandidatePackageTest(unittest.TestCase):
    def test_checked_in_zip_matches_sources(self):
        subprocess.run([sys.executable, PACKER, "--check"], check=True)
        digest = hashlib.sha256((ROOT / "nicehck.pureaural.rgp").read_bytes()).hexdigest()
        self.assertEqual(digest, PINNED_ZIP_SHA256)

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

    def test_preview_flag_stages_manifest_v3_without_touching_pinned_zip(self):
        with tempfile.TemporaryDirectory(prefix="rigpanel-candidate-preview-") as location:
            root = Path(location)
            packer = shutil.copy(PACKER, root)
            manifest_src = (ROOT / "manifest.toml").read_bytes()
            plugin_src = (ROOT / "plugin.luau").read_bytes()
            (root / "manifest.toml").write_bytes(manifest_src)
            (root / "plugin.luau").write_bytes(plugin_src)
            shutil.copytree(ROOT / "presets", root / "presets")
            pinned_copy = root / "nicehck.pureaural.rgp"
            pinned_bytes = (ROOT / "nicehck.pureaural.rgp").read_bytes()
            pinned_copy.write_bytes(pinned_bytes)

            preview = root / "preview.webp"
            preview_bytes = synthetic_transparent_webp(960, 480, alpha=True)
            preview.write_bytes(preview_bytes)
            staged = root / "staged" / "nicehck.pureaural.preview.rgp"

            # Refusing --preview without --out protects the pinned candidate ZIP.
            missing_out = subprocess.run(
                [sys.executable, packer, "--preview", str(preview)], capture_output=True
            )
            self.assertNotEqual(missing_out.returncode, 0)
            self.assertEqual(pinned_copy.read_bytes(), pinned_bytes)

            subprocess.run(
                [sys.executable, packer, "--preview", str(preview), "--out", str(staged)],
                check=True,
            )
            first_bytes = staged.read_bytes()
            self.assertEqual(pinned_copy.read_bytes(), pinned_bytes)
            with ZipFile(staged) as archive:
                names = archive.namelist()
                self.assertIn("assets/preview.webp", names)
                self.assertEqual(names, sorted(names))
                self.assertEqual(archive.read("assets/preview.webp"), preview_bytes)
                packed_manifest = archive.read("manifest.toml").decode("utf-8")
                self.assertEqual(packed_manifest.count('device_image = "assets/preview.webp"'), 1)
                self.assertIn('schema_version = 3\ndevice_image = "assets/preview.webp"\n', packed_manifest)
                for entry in archive.infolist():
                    self.assertEqual(entry.compress_type, ZIP_STORED)
                    self.assertEqual(entry.date_time, (1980, 1, 1, 0, 0, 0))

            # Deterministic rebuild & read-only --check with --preview and --out.
            subprocess.run(
                [sys.executable, packer, "--preview", str(preview), "--out", str(staged)],
                check=True,
            )
            self.assertEqual(staged.read_bytes(), first_bytes)
            subprocess.run(
                [sys.executable, packer, "--check", "--preview", str(preview), "--out", str(staged)],
                check=True,
            )

            # Pre-declared matching device_image is accepted without duplication.
            (root / "manifest.toml").write_bytes(packed_manifest.encode("utf-8"))
            subprocess.run(
                [sys.executable, packer, "--check", "--preview", str(preview), "--out", str(staged)],
                check=True,
            )

            # Conflicting device_image is rejected.
            conflict = packed_manifest.replace(
                'device_image = "assets/preview.webp"',
                'device_image = "assets/other.webp"',
            )
            (root / "manifest.toml").write_bytes(conflict.encode("utf-8"))
            self.assertNotEqual(
                subprocess.run(
                    [sys.executable, packer, "--preview", str(preview), "--out", str(staged)],
                    capture_output=True,
                ).returncode,
                0,
            )

            # Non-v3 manifest is rejected when staging --preview.
            (root / "manifest.toml").write_bytes(
                manifest_src.replace(b"schema_version = 3", b"schema_version = 2")
            )
            self.assertNotEqual(
                subprocess.run(
                    [sys.executable, packer, "--preview", str(preview), "--out", str(staged)],
                    capture_output=True,
                ).returncode,
                0,
            )

            # Non-alpha WebP and duplicate assets/preview.webp are rejected.
            (root / "manifest.toml").write_bytes(manifest_src)
            opaque = root / "opaque.webp"
            opaque.write_bytes(synthetic_transparent_webp(960, 480, alpha=False))
            self.assertNotEqual(
                subprocess.run(
                    [sys.executable, packer, "--preview", str(opaque), "--out", str(staged)],
                    capture_output=True,
                ).returncode,
                0,
            )

            dup = root / "assets" / "preview.webp"
            dup.parent.mkdir()
            dup.write_bytes(preview_bytes)
            self.assertNotEqual(
                subprocess.run(
                    [sys.executable, packer, "--preview", str(preview), "--out", str(staged)],
                    capture_output=True,
                ).returncode,
                0,
            )
            dup.unlink()

            # Symlinked --preview is rejected when OS allows creating symlinks.
            link = root / "link.webp"
            try:
                link.symlink_to(preview)
            except OSError as error:
                if getattr(error, "winerror", None) == 1314:
                    return
                raise
            self.assertNotEqual(
                subprocess.run(
                    [sys.executable, packer, "--preview", str(link), "--out", str(staged)],
                    capture_output=True,
                ).returncode,
                0,
            )


if __name__ == "__main__":
    unittest.main()
