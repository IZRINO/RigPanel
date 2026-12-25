"""Unit tests for scripts/export-device-model.py (no Blender required)."""

import importlib.util
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import unittest
from unittest import mock


SCRIPT_PATH = Path(__file__).resolve().parent / "export-device-model.py"


def load_exporter():
    spec = importlib.util.spec_from_file_location("export_device_model", SCRIPT_PATH)
    module = importlib.util.module_from_spec(spec)
    sys.modules[spec.name] = module
    assert spec.loader is not None
    spec.loader.exec_module(module)
    return module


EXPORTER = load_exporter()


def chunk(tag: bytes, payload: bytes) -> bytes:
    header = tag + len(payload).to_bytes(4, "little")
    pad = b"\x00" if (len(payload) % 2) else b""
    return header + payload + pad


def riff_webp(*chunks: bytes) -> bytes:
    body = b"WEBP" + b"".join(chunks)
    return b"RIFF" + len(body).to_bytes(4, "little") + body


def vp8x_chunk(width: int, height: int, flags: int = 0x10) -> bytes:
    payload = (
        bytes([flags, 0, 0, 0])
        + (width - 1).to_bytes(3, "little")
        + (height - 1).to_bytes(3, "little")
    )
    return chunk(b"VP8X", payload)


def vp8l_chunk(width: int, height: int, alpha: bool = True, version: int = 0) -> bytes:
    header = (
        ((width - 1) & 0x3FFF)
        | (((height - 1) & 0x3FFF) << 14)
        | ((1 if alpha else 0) << 28)
        | ((version & 0x7) << 29)
    )
    return chunk(b"VP8L", b"\x2f" + header.to_bytes(4, "little") + b"\x00\x00\x00")


def vp8_chunk(width: int, height: int) -> bytes:
    payload = (
        b"\x00\x00\x00\x9d\x01\x2a"
        + (width & 0x3FFF).to_bytes(2, "little")
        + (height & 0x3FFF).to_bytes(2, "little")
    )
    return chunk(b"VP8 ", payload)


def valid_vp8l_webp(width: int = 960, height: int = 480) -> bytes:
    return riff_webp(vp8l_chunk(width, height, alpha=True))


def valid_vp8_alpha_webp(width: int = 960, height: int = 480) -> bytes:
    return riff_webp(
        vp8x_chunk(width, height, flags=0x10),
        chunk(b"ALPH", b"\x00\x00"),
        vp8_chunk(width, height),
    )


class ExportDeviceModelTest(unittest.TestCase):
    def run_cli(self, *args: str, env=None):
        return subprocess.run(
            [sys.executable, str(SCRIPT_PATH), *args],
            capture_output=True,
            text=True,
            env=env,
            check=False,
        )

    def test_help_documents_cli_contract(self):
        proc = self.run_cli("--help")
        self.assertEqual(proc.returncode, 0, proc.stderr)
        for flag in (
            "--blender",
            "--blend",
            "--out-dir",
            "--preview-width",
            "--preview-height",
            "--max-preview-kib",
            "--target",
            "--validate-webp",
        ):
            self.assertIn(flag, proc.stdout)

    def test_no_hardcoded_personal_or_machine_blender_paths(self):
        source = SCRIPT_PATH.read_text(encoding="utf-8")
        forbidden_patterns = (
            r"xuyue",
            r"[A-Za-z]:\\Users\\",
            r"[A-Za-z]:/Users/",
            r"/Users/",
            r"/home/",
            r"Program Files\\Blender",
            r"Blender Foundation",
            r"AppData",
            r"Desktop",
        )
        for pattern in forbidden_patterns:
            self.assertIsNone(
                re.search(pattern, source, flags=re.IGNORECASE),
                f"Forbidden path pattern {pattern!r} found in {SCRIPT_PATH.name}",
            )

    def test_cli_validation_and_glb_reservation(self):
        with tempfile.TemporaryDirectory(prefix="rigpanel-export-test-") as location:
            root = Path(location)
            blend = root / "device.blend"
            blend.write_bytes(b"BLENDER")
            out_dir = root / "out"

            glb = self.run_cli("--blend", str(blend), "--out-dir", str(out_dir), "--target", "glb")
            self.assertNotEqual(glb.returncode, 0)
            self.assertIn("#47", glb.stderr)

            both = self.run_cli(
                "--blend", str(blend), "--out-dir", str(out_dir), "--target", "preview+glb"
            )
            self.assertNotEqual(both.returncode, 0)
            self.assertIn("#47", both.stderr)

            bad_dims = self.run_cli(
                "--blend", str(blend), "--out-dir", str(out_dir), "--preview-width", "0"
            )
            self.assertNotEqual(bad_dims.returncode, 0)

            overside = self.run_cli(
                "--blend", str(blend), "--out-dir", str(out_dir), "--preview-width", "2049"
            )
            self.assertNotEqual(overside.returncode, 0)

            overarea = self.run_cli(
                "--blend",
                str(blend),
                "--out-dir",
                str(out_dir),
                "--preview-width",
                "2048",
                "--preview-height",
                "1025",
            )
            self.assertNotEqual(overarea.returncode, 0)

            bad_budget = self.run_cli(
                "--blend", str(blend), "--out-dir", str(out_dir), "--max-preview-kib", "0"
            )
            self.assertNotEqual(bad_budget.returncode, 0)

            bad_id = self.run_cli(
                "--blend",
                str(blend),
                "--out-dir",
                str(out_dir),
                "--model-id",
                "../bad/id",
            )
            self.assertNotEqual(bad_id.returncode, 0)

            non_blend = root / "notes.txt"
            non_blend.write_text("not blend", encoding="utf-8")
            env = {k: v for k, v in os.environ.items() if k not in ("BLENDER_EXE", "PATH")}
            env["PATH"] = ""
            missing_blender = self.run_cli(
                "--blend", str(blend), "--out-dir", str(out_dir), env=env
            )
            self.assertNotEqual(missing_blender.returncode, 0)
            self.assertIn("Blender executable not found", missing_blender.stderr)
            self.assertNotIn("Traceback", missing_blender.stderr)

            fake_blender = root / "blender.exe"
            fake_blender.write_bytes(b"stub")
            wrong_ext = self.run_cli(
                "--blender",
                str(fake_blender),
                "--blend",
                str(non_blend),
                "--out-dir",
                str(out_dir),
            )
            self.assertNotEqual(wrong_ext.returncode, 0)
            self.assertIn(".blend", wrong_ext.stderr)

    def test_path_traversal_and_reparse_point_rejection(self):
        with tempfile.TemporaryDirectory(prefix="rigpanel-export-test-") as location:
            root = Path(location)
            blend = root / "device.blend"
            blend.write_bytes(b"BLENDER")
            webp = root / "ok.webp"
            webp.write_bytes(valid_vp8l_webp())

            for flag in ("--blend", "--out-dir", "--blender", "--validate-webp"):
                with self.subTest(flag=flag):
                    proc = self.run_cli(flag, f"{root}/../escape")
                    self.assertNotEqual(proc.returncode, 0)
                    self.assertIn("traversal", proc.stderr)

            fake_stat = os.stat_result((0o100644, 0, 0, 1, 0, 0, 10, 0, 0, 0))
            with mock.patch.object(Path, "lstat", return_value=fake_stat):
                with mock.patch.object(EXPORTER, "_is_link_or_reparse", return_value=True):
                    with self.assertRaisesRegex(ValueError, "reparse point"):
                        EXPORTER.require_regular_file(str(blend), "--blend")
                    with self.assertRaisesRegex(ValueError, "reparse point"):
                        EXPORTER.require_safe_dir(str(root / "out"), "--out-dir")

    def test_symlink_rejection(self):
        with tempfile.TemporaryDirectory(prefix="rigpanel-export-test-") as location:
            root = Path(location)
            target = root / "target.webp"
            target.write_bytes(valid_vp8l_webp())
            link = root / "link.webp"
            try:
                link.symlink_to(target)
            except OSError as error:
                if getattr(error, "winerror", None) == 1314:
                    self.skipTest("Creating symbolic links requires Windows Developer Mode")
                raise
            proc = self.run_cli("--validate-webp", str(link))
            self.assertNotEqual(proc.returncode, 0)
            self.assertIn("symlink", proc.stderr)

            out_dir = root / "out"
            out_dir.mkdir()
            meta_link = out_dir / "preview-meta.json"
            meta_link.symlink_to(target)
            proc2 = self.run_cli("--validate-webp", str(target), "--out-dir", str(out_dir))
            self.assertNotEqual(proc2.returncode, 0)
            self.assertIn("symlink", proc2.stderr)

    def test_webp_validation_accepts_valid_transparent_variants(self):
        vp8l = valid_vp8l_webp(960, 480)
        info = EXPORTER.validate_webp_bytes(vp8l, 960, 480, 128 * 1024)
        self.assertEqual((info.width, info.height), (960, 480))
        self.assertTrue(info.has_alpha)
        self.assertFalse(info.animated)
        self.assertEqual(info.bitstream, "vp8l")

        vp8_alpha = valid_vp8_alpha_webp(960, 480)
        info2 = EXPORTER.validate_webp_bytes(vp8_alpha, 960, 480, 128 * 1024)
        self.assertEqual(info2.bitstream, "vp8_alpha")
        self.assertTrue(info2.has_vp8x)

        vp8x_vp8l = riff_webp(vp8x_chunk(960, 480, flags=0x10), vp8l_chunk(960, 480, alpha=True))
        info3 = EXPORTER.validate_webp_bytes(vp8x_vp8l, 960, 480, 128 * 1024)
        self.assertTrue(info3.has_alpha)

    def test_webp_validation_rejects_bad_resolution_missing_alpha_animation_and_oversize(self):
        cases = {
            "empty": b"",
            "bad_magic": b"PNG\r\n\x1a\n000000",
            "bad_riff_len": valid_vp8l_webp() + b"\x00",
            "wrong_resolution": valid_vp8l_webp(640, 360),
            "canvas_mismatch": riff_webp(
                vp8x_chunk(960, 480, flags=0x10),
                chunk(b"ALPH", b"\x00\x00"),
                vp8_chunk(800, 400),
            ),
            "vp8_no_alpha": riff_webp(vp8_chunk(960, 480)),
            "vp8l_no_alpha": riff_webp(vp8l_chunk(960, 480, alpha=False)),
            "vp8x_alpha_without_alph_chunk": riff_webp(
                vp8x_chunk(960, 480, flags=0x10), vp8_chunk(960, 480)
            ),
            "vp8x_anim_flag": riff_webp(
                vp8x_chunk(960, 480, flags=0x12), vp8l_chunk(960, 480, alpha=True)
            ),
            "vp8x_reserved_flag": riff_webp(
                vp8x_chunk(960, 480, flags=0x11), vp8l_chunk(960, 480, alpha=True)
            ),
            "anim_chunk": riff_webp(
                vp8x_chunk(960, 480, flags=0x10),
                chunk(b"ANIM", b"\x00\x00\x00\x00\x00\x00"),
                vp8l_chunk(960, 480, alpha=True),
            ),
            "truncated_chunk": b"RIFF" + (16).to_bytes(4, "little") + b"WEBP" + b"VP8L\x10\x00\x00\x00\x2f\x00\x00\x00",
        }
        for name, data in cases.items():
            with self.subTest(case=name):
                with self.assertRaises(ValueError):
                    EXPORTER.validate_webp_bytes(data, 960, 480, 128 * 1024)

        oversize = valid_vp8l_webp()
        with self.assertRaisesRegex(ValueError, "exceeds budget"):
            EXPORTER.validate_webp_bytes(oversize, 960, 480, len(oversize) - 1)

    def test_validate_webp_cli_writes_sanitized_meta(self):
        with tempfile.TemporaryDirectory(prefix="rigpanel-export-test-") as location:
            root = Path(location)
            webp = root / "sample.webp"
            webp.write_bytes(valid_vp8l_webp())
            out_dir = root / "out"
            proc = self.run_cli(
                "--validate-webp",
                str(webp),
                "--out-dir",
                str(out_dir),
                "--model-id",
                "nicehck.pureaural",
            )
            self.assertEqual(proc.returncode, 0, proc.stderr)
            meta_text = (out_dir / "preview-meta.json").read_text(encoding="utf-8")
            meta = json.loads(meta_text)
            self.assertEqual(meta["asset"], "preview.webp")
            self.assertEqual(meta["width"], 960)
            self.assertEqual(meta["height"], 480)
            self.assertTrue(meta["has_alpha"])
            self.assertFalse(meta["animated"])
            self.assertEqual(meta["alpha_validation"], "header")
            self.assertEqual(meta["model_id"], "nicehck.pureaural")
            self.assertNotIn(str(root), meta_text)
            self.assertNotIn(str(webp), meta_text)
            self.assertNotIn(str(Path.home()), meta_text)
            self.assertIsNone(re.search(r"[A-Za-z]:[\\/]", meta_text))

    def test_mocked_blender_export_writes_preview_and_sanitized_meta(self):
        with tempfile.TemporaryDirectory(prefix="rigpanel-export-test-") as location:
            root = Path(location)
            fake_blender = root / "blender.exe"
            fake_blender.write_bytes(b"stub")
            blend = root / "pureaural.blend"
            blend.write_bytes(b"BLEND_ORIGINAL")
            out_dir = root / "export"
            webp_bytes = valid_vp8_alpha_webp(960, 480)

            def fake_run(cmd, **_kwargs):
                cfg_path = Path(cmd[cmd.index("--") + 1])
                cfg = json.loads(cfg_path.read_text(encoding="utf-8"))
                Path(cfg["out_webp"]).write_bytes(webp_bytes)
                Path(cfg["result_json"]).write_text(
                    json.dumps(
                        {
                            "blender_version": "4.3.2 (hash deadbeef)",
                            "encoding": {"mode": "lossy", "quality": 86},
                            "mesh_count": 3,
                        }
                    ),
                    encoding="utf-8",
                )
                return subprocess.CompletedProcess(cmd, 0, stdout="", stderr="")

            args = EXPORTER.build_parser().parse_args(
                [
                    "--blender",
                    str(fake_blender),
                    "--blend",
                    str(blend),
                    "--out-dir",
                    str(out_dir),
                    "--model-id",
                    "nicehck.pureaural",
                ]
            )
            with mock.patch.object(EXPORTER.subprocess, "run", side_effect=fake_run):
                rc = EXPORTER.export_preview(args)
            self.assertEqual(rc, 0)
            self.assertEqual((out_dir / "preview.webp").read_bytes(), webp_bytes)
            self.assertEqual(blend.read_bytes(), b"BLEND_ORIGINAL")
            meta_text = (out_dir / "preview-meta.json").read_text(encoding="utf-8")
            meta = json.loads(meta_text)
            self.assertEqual(meta["blend_name"], "pureaural.blend")
            self.assertEqual(meta["blender_version"], "4.3.2")
            self.assertEqual(meta["encoding"], {"mode": "lossy", "quality": 86})
            self.assertNotIn(str(root), meta_text)
            self.assertNotIn(str(Path.home()), meta_text)
            self.assertIsNone(re.search(r"[A-Za-z]:[\\/]", meta_text))

            # Non-alpha Blender output must fail and leave no stale overwrite.
            out_bad = root / "export-bad"

            def fake_run_no_alpha(cmd, **_kwargs):
                cfg_path = Path(cmd[cmd.index("--") + 1])
                cfg = json.loads(cfg_path.read_text(encoding="utf-8"))
                Path(cfg["out_webp"]).write_bytes(riff_webp(vp8_chunk(960, 480)))
                return subprocess.CompletedProcess(cmd, 0, stdout="", stderr="")

            args_bad = EXPORTER.build_parser().parse_args(
                [
                    "--blender",
                    str(fake_blender),
                    "--blend",
                    str(blend),
                    "--out-dir",
                    str(out_bad),
                ]
            )
            with mock.patch.object(EXPORTER.subprocess, "run", side_effect=fake_run_no_alpha):
                with self.assertRaisesRegex(ValueError, "alpha"):
                    EXPORTER.export_preview(args_bad)
            self.assertFalse((out_bad / "preview.webp").exists())


if __name__ == "__main__":
    unittest.main()
