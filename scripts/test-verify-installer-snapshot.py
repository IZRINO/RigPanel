#!/usr/bin/env python3
"""Unit tests for scripts/verify-installer-snapshot.py."""

from __future__ import annotations

import hashlib
import importlib.util
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import unittest
import zipfile


ROOT = Path(__file__).resolve().parents[1]
TOOL = ROOT / "scripts" / "verify-installer-snapshot.py"
ISS = ROOT / "installer" / "rigpanel.iss"
CANDIDATE_RGP = ROOT / "plugins" / "nicehck-pureaural" / "candidate" / "nicehck.pureaural.rgp"
INDEX_URL = "https://izrino.github.io/RigPanel-Plugins/index.json"
COMMIT_SHA = "a" * 40

# RFC 8032 section 7.1 TEST 1 (public test vector, never a production key).
TEST_KEY_ID = "test-key-1"
TEST_PUBLIC_HEX = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
TEST_PKCS8_DER = bytes.fromhex(
    "302e020100300506032b657004220420"
    "9d61b19deffd5a60ba844af492ec2cc4"
    "4449c5697b326919703bac031cae7f60"
)
# RFC 8032 section 7.1 TEST 2 (separate public test vector for wrong-key checks).
WRONG_KEY_ID = "test-key-2"
WRONG_PUBLIC_HEX = "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c"


def load_module():
    spec = importlib.util.spec_from_file_location("verify_installer_snapshot", TOOL)
    assert spec and spec.loader
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


MOD = load_module()


def find_openssl() -> str:
    found = shutil.which("openssl")
    if found:
        return found
    git_exec = Path(subprocess.check_output(["git", "--exec-path"], text=True).strip())
    candidate = git_exec.parents[1] / "bin" / "openssl.exe"
    if candidate.is_file():
        return str(candidate)
    raise RuntimeError("openssl executable not available for test signing")


def sign_message(message: bytes, priv_der: bytes = TEST_PKCS8_DER) -> str:
    openssl = find_openssl()
    with tempfile.TemporaryDirectory(prefix="rp-sign-test-") as tmp:
        scratch = Path(tmp)
        key_path = scratch / "priv.der"
        msg_path = scratch / "msg.bin"
        sig_path = scratch / "sig.bin"
        key_path.write_bytes(priv_der)
        msg_path.write_bytes(message)
        subprocess.run(
            [
                openssl,
                "pkeyutl",
                "-sign",
                "-inkey",
                str(key_path),
                "-keyform",
                "DER",
                "-rawin",
                "-in",
                str(msg_path),
                "-out",
                str(sig_path),
            ],
            check=True,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
        return sig_path.read_bytes().hex()


def make_rgp_bytes(plugin_id: str, version: str, *, extra_comment: str = "") -> tuple[bytes, str, str]:
    manifest = (
        f'schema_version = 3\n'
        f'version = "{version}"\n'
        f'grant_version = 1\n'
        f'plugin_id = "{plugin_id}"\n'
        f'device = "Synthetic Device"\n'
        f'short_name = "Synthetic"\n'
        f'category = "dac_amp"\n'
        f'power_source = "wired_only"\n\n'
        f'[match]\nvid = 0x1234\npid = 0x5678\nconnection = "usb"\n\n'
        f'[hid]\ninterface = 0\nusage_page = 0x000c\nusage = 0x0001\n'
        f'input_bytes = 4\noutput_bytes = 4\ninput_report_id = 0x4b\noutput_report_id = 0x4b\n\n'
        f'[[settings]]\nid = "indicator"\nlabel = "Indicator"\ngroup = "Panel"\n'
        f'type = "bool"\naccess = "read"\nreadback = "exact"\n'
    )
    script = f"-- synthetic{extra_comment}\nreturn {{}}\n"
    with tempfile.TemporaryDirectory(prefix="rp-pkg-") as tmp:
        pkg = Path(tmp) / "pkg.rgp"
        with zipfile.ZipFile(pkg, "w", compression=zipfile.ZIP_STORED, allowZip64=False) as zf:
            for name, body in sorted({"manifest.toml": manifest, "plugin.luau": script}.items()):
                info = zipfile.ZipInfo(name, date_time=(1980, 1, 1, 0, 0, 0))
                info.create_system = 3
                info.external_attr = 0o100644 << 16
                zf.writestr(info, body.encode("utf-8"))
        raw = pkg.read_bytes()
    raw_sha, content_sha = MOD.compute_package_digests(".rgp", raw)
    return raw, raw_sha, content_sha


def make_entry(
    plugin_id: str,
    version: str,
    raw: bytes,
    raw_sha: str,
    content_sha: str,
    *,
    filename: str | None = None,
) -> dict[str, object]:
    name = filename or f"{plugin_id}.rgp"
    return {
        "plugin_id": plugin_id,
        "version": version,
        "device": "Synthetic Device",
        "short_name": "Synthetic",
        "category": "dac_amp",
        "match": {"vid": 0x1234, "pid": 0x5678, "connection": "usb"},
        "format": ".rgp",
        "download_url": f"artifacts/{COMMIT_SHA}/{raw_sha}/{name}",
        "size_bytes": len(raw),
        "content_sha256": content_sha,
        "raw_sha256": raw_sha,
        "schema_version": 3,
        "min_rigpanel_version": "0.2.0",
        "verification_status": "offline_checked",
    }


def write_signed_snapshot(
    snapshot_dir: Path,
    entries: list[tuple[dict[str, object], bytes | None]],
    *,
    sequence: int = 5,
    key_id: str = TEST_KEY_ID,
    priv_der: bytes = TEST_PKCS8_DER,
    signature_override: dict[str, str] | None = None,
    include_signature: bool = True,
) -> Path:
    snapshot_dir.mkdir(parents=True, exist_ok=True)
    plugins = []
    for entry, body in entries:
        plugins.append(entry)
        if body is not None:
            dest = snapshot_dir.joinpath(*str(entry["download_url"]).split("/"))
            dest.parent.mkdir(parents=True, exist_ok=True)
            dest.write_bytes(body)
    payload = {"index_schema_version": 1, "source_id": "rigpanel", "sequence": sequence, "plugins": plugins}
    payload_bytes = json.dumps(payload, ensure_ascii=False, separators=(",", ":")).encode("utf-8")
    if include_signature:
        sig = signature_override or {
            "key_id": key_id,
            "ed25519": sign_message(b"RigPanel official index v1\0" + payload_bytes, priv_der),
        }
        raw_index = b'{"payload":' + payload_bytes + b',"signature":' + json.dumps(sig, separators=(",", ":")).encode("utf-8") + b"}"
    else:
        raw_index = b'{"payload":' + payload_bytes + b"}"
    index_path = snapshot_dir / "index.json"
    index_path.write_bytes(raw_index)
    return index_path


def write_stage_dir(stage_dir: Path, *, include: tuple[str, ...] = (
    "rigpanel-desktop.exe",
    "rigpanel-worker.exe",
    "rigpanel-cli.exe",
    "THIRD_PARTY_NOTICES.md",
    "LICENSE",
)) -> Path:
    stage_dir.mkdir(parents=True, exist_ok=True)
    lines = []
    for name in sorted(include):
        body = f"synthetic-{name}".encode("ascii")
        path = stage_dir / name
        path.write_bytes(body)
        lines.append(f"{hashlib.sha256(body).hexdigest()}  {name}")
    checksums = stage_dir / "SHA256SUMS.txt"
    checksums.write_text("\n".join(lines) + "\n", encoding="ascii")
    return checksums


def create_junction(link: Path, target: Path) -> None:
    if os.name == "nt":
        import _winapi

        _winapi.CreateJunction(str(target), str(link))
    else:
        os.symlink(target, link)


class VerifyInstallerSnapshotTest(unittest.TestCase):
    def setUp(self) -> None:
        tmp = tempfile.TemporaryDirectory(prefix="rp-gate-")
        self.addCleanup(tmp.cleanup)
        self.work = Path(tmp.name)

    def run_cli(self, *args: str) -> subprocess.CompletedProcess[str]:
        env = {k: v for k, v in os.environ.items() if k != "RIGPANEL_OFFICIAL_INDEX_KEYS"}
        return subprocess.run(
            [sys.executable, str(TOOL), *args],
            check=False,
            env=env,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            text=True,
        )

    def test_valid_snapshot_stage_dir_and_iss_pass(self) -> None:
        raw, raw_sha, content_sha = make_rgp_bytes("nicehck.pureaural", "1.1.0")
        entry = make_entry("nicehck.pureaural", "1.1.0", raw, raw_sha, content_sha)
        snap = self.work / "snapshot"
        write_signed_snapshot(snap, [(entry, raw)], sequence=7)
        stage = self.work / "stage"
        write_stage_dir(stage)

        res = self.run_cli(
            "--snapshot-dir", str(snap),
            "--stage-dir", str(stage),
            "--iss-path", str(ISS),
            "--verify-key", TEST_KEY_ID, TEST_PUBLIC_HEX,
            "--min-sequence", "7",
            "--require-plugin", "nicehck.pureaural",
        )
        self.assertEqual(res.returncode, 0, res.stderr + res.stdout)
        self.assertIn("snapshot ok", res.stdout)
        self.assertIn("stage ok", res.stdout)
        self.assertIn("iss ok", res.stdout)

    def test_candidate_rgp_dual_digest_matches_documented_values(self) -> None:
        raw = CANDIDATE_RGP.read_bytes()
        raw_sha, content_sha = MOD.compute_package_digests(".rgp", raw)
        self.assertEqual(raw_sha, "8073075335760a2178bc0ed7ed368c035a5028a5af37d140d46dbab439dcee29")
        self.assertEqual(content_sha, "7d3b414df882bb6d754ff161ab10a58b7a21d0ae8fbb6ce387424ac2895cae25")

    def test_tampered_rgp_raw_and_content_digests_rejected(self) -> None:
        raw, raw_sha, content_sha = make_rgp_bytes("nicehck.pureaural", "1.1.0")
        entry = make_entry("nicehck.pureaural", "1.1.0", raw, raw_sha, content_sha)

        snap_raw = self.work / "snap-tampered-raw"
        write_signed_snapshot(snap_raw, [(entry, raw)])
        artifact = snap_raw.joinpath(*str(entry["download_url"]).split("/"))
        artifact.write_bytes(raw[:-1] + bytes([raw[-1] ^ 1]))
        res = self.run_cli("--snapshot-dir", str(snap_raw), "--verify-key", TEST_KEY_ID, TEST_PUBLIC_HEX)
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("raw_sha256", res.stderr)

        # Valid raw_sha256 matching tampered file, but mismatched content_sha256.
        tampered, tampered_raw_sha, _ = make_rgp_bytes("nicehck.pureaural", "1.1.0", extra_comment=" tampered")
        bad_entry = make_entry("nicehck.pureaural", "1.1.0", tampered, tampered_raw_sha, content_sha)
        snap_content = self.work / "snap-tampered-content"
        write_signed_snapshot(snap_content, [(bad_entry, tampered)])
        res2 = self.run_cli("--snapshot-dir", str(snap_content), "--verify-key", TEST_KEY_ID, TEST_PUBLIC_HEX)
        self.assertNotEqual(res2.returncode, 0)
        self.assertIn("content_sha256", res2.stderr)

    def test_bad_signature_wrong_key_missing_sig_and_revoked_key_rejected(self) -> None:
        raw, raw_sha, content_sha = make_rgp_bytes("nicehck.pureaural", "1.1.0")
        entry = make_entry("nicehck.pureaural", "1.1.0", raw, raw_sha, content_sha)

        # Wrong public key.
        snap = self.work / "snap-sig"
        index_path = write_signed_snapshot(snap, [(entry, raw)], sequence=3)
        res_wrong = self.run_cli("--snapshot-dir", str(snap), "--verify-key", TEST_KEY_ID, WRONG_PUBLIC_HEX)
        self.assertNotEqual(res_wrong.returncode, 0)
        self.assertIn("signature", res_wrong.stderr.lower())

        # Corrupted Ed25519 signature bytes with the right public key.
        original = index_path.read_bytes()
        parsed_index = json.loads(original.decode("utf-8"))
        sig_hex = parsed_index["signature"]["ed25519"]
        flipped = f"{int(sig_hex[0:2], 16) ^ 0xFF:02x}" + sig_hex[2:]
        index_path.write_bytes(original.replace(sig_hex.encode("ascii"), flipped.encode("ascii"), 1))
        res_bad_sig = self.run_cli("--snapshot-dir", str(snap), "--verify-key", TEST_KEY_ID, TEST_PUBLIC_HEX)
        self.assertNotEqual(res_bad_sig.returncode, 0)
        self.assertIn("signature", res_bad_sig.stderr.lower())
        index_path.write_bytes(original)

        # Legal JSON whitespace edit invalidates exact raw payload signature.
        index_path.write_bytes(original.replace(b'"sequence":3', b'"sequence": 3', 1))
        res_ws = self.run_cli("--snapshot-dir", str(snap), "--verify-key", TEST_KEY_ID, TEST_PUBLIC_HEX)
        self.assertNotEqual(res_ws.returncode, 0)
        self.assertIn("signature", res_ws.stderr.lower())
        index_path.write_bytes(original)

        # Revoked key_id and revoked public key hex.
        res_rev_id = self.run_cli(
            "--snapshot-dir", str(snap),
            "--verify-key", TEST_KEY_ID, TEST_PUBLIC_HEX,
            "--revoked-key", TEST_KEY_ID,
        )
        self.assertNotEqual(res_rev_id.returncode, 0)
        self.assertIn("revoked", res_rev_id.stderr.lower())

        res_rev_hex = self.run_cli(
            "--snapshot-dir", str(snap),
            "--verify-key", TEST_KEY_ID, TEST_PUBLIC_HEX,
            "--revoked-key", TEST_PUBLIC_HEX,
        )
        self.assertNotEqual(res_rev_hex.returncode, 0)
        self.assertIn("revoked", res_rev_hex.stderr.lower())

        # Missing signature.
        snap_nosig = self.work / "snap-nosig"
        write_signed_snapshot(snap_nosig, [(entry, raw)], include_signature=False)
        res_nosig = self.run_cli("--snapshot-dir", str(snap_nosig), "--verify-key", TEST_KEY_ID, TEST_PUBLIC_HEX)
        self.assertNotEqual(res_nosig.returncode, 0)
        self.assertIn("signature", res_nosig.stderr.lower())

        # No trusted keys configured (fail closed).
        res_nokey = self.run_cli("--snapshot-dir", str(snap))
        self.assertNotEqual(res_nokey.returncode, 0)
        self.assertIn("no trusted", res_nokey.stderr.lower())

    def test_sequence_regression_rejected(self) -> None:
        raw, raw_sha, content_sha = make_rgp_bytes("nicehck.pureaural", "1.1.0")
        entry = make_entry("nicehck.pureaural", "1.1.0", raw, raw_sha, content_sha)
        snap = self.work / "snap-seq"
        write_signed_snapshot(snap, [(entry, raw)], sequence=4)
        res = self.run_cli(
            "--snapshot-dir", str(snap),
            "--verify-key", TEST_KEY_ID, TEST_PUBLIC_HEX,
            "--min-sequence", "5",
        )
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("sequence regression", res.stderr.lower())

    def test_retired_pilot_entry_rejected(self) -> None:
        pilot_raw, pilot_sha, pilot_content = make_rgp_bytes("example.pureaural-peq-direct", "1.0.0")
        pilot_entry = make_entry("example.pureaural-peq-direct", "1.0.0", pilot_raw, pilot_sha, pilot_content)
        snap = self.work / "snap-pilot"
        write_signed_snapshot(snap, [(pilot_entry, pilot_raw)], sequence=2)
        res = self.run_cli("--snapshot-dir", str(snap), "--verify-key", TEST_KEY_ID, TEST_PUBLIC_HEX)
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("retired", res.stderr.lower())

        # Even if artifact bytes are omitted from offline snapshot, retired index entry fails.
        snap_meta = self.work / "snap-pilot-meta"
        write_signed_snapshot(snap_meta, [(pilot_entry, None)], sequence=2)
        res2 = self.run_cli("--snapshot-dir", str(snap_meta), "--verify-key", TEST_KEY_ID, TEST_PUBLIC_HEX)
        self.assertNotEqual(res2.returncode, 0)
        self.assertIn("retired", res2.stderr.lower())

        # Explicit --forbid-plugin by ID blocks other versions too.
        custom_raw, custom_sha, custom_content = make_rgp_bytes("example.pureaural-peq-direct", "1.0.1")
        custom_entry = make_entry("example.pureaural-peq-direct", "1.0.1", custom_raw, custom_sha, custom_content)
        snap_forbid = self.work / "snap-forbid"
        write_signed_snapshot(snap_forbid, [(custom_entry, custom_raw)], sequence=2)
        res3 = self.run_cli(
            "--snapshot-dir", str(snap_forbid),
            "--verify-key", TEST_KEY_ID, TEST_PUBLIC_HEX,
            "--forbid-plugin", "example.pureaural-peq-direct",
        )
        self.assertNotEqual(res3.returncode, 0)
        self.assertIn("forbidden", res3.stderr.lower())

    def test_missing_stage_files_and_checksum_mismatches_rejected(self) -> None:
        all_files = (
            "rigpanel-desktop.exe",
            "rigpanel-worker.exe",
            "rigpanel-cli.exe",
            "THIRD_PARTY_NOTICES.md",
            "LICENSE",
        )
        for missing in all_files:
            stage = self.work / f"stage-missing-{missing}"
            write_stage_dir(stage, include=tuple(f for f in all_files if f != missing))
            res = self.run_cli("--stage-dir", str(stage))
            self.assertNotEqual(res.returncode, 0, f"expected failure when {missing} missing")
            if missing in ("LICENSE", "rigpanel-worker.exe"):
                self.assertIn(missing, res.stderr)

        # Missing LICENSE also rejected with --skip-checksums.
        stage_no_license = self.work / "stage-no-license-skip"
        write_stage_dir(stage_no_license, include=tuple(f for f in all_files if f != "LICENSE"))
        res_no_lic = self.run_cli("--stage-dir", str(stage_no_license), "--skip-checksums")
        self.assertNotEqual(res_no_lic.returncode, 0)
        self.assertIn("LICENSE", res_no_lic.stderr)

        # Empty file rejected.
        stage_empty = self.work / "stage-empty"
        write_stage_dir(stage_empty)
        worker = stage_empty / "rigpanel-worker.exe"
        worker.write_bytes(b"")
        res_empty = self.run_cli("--stage-dir", str(stage_empty))
        self.assertNotEqual(res_empty.returncode, 0)
        self.assertIn("empty", res_empty.stderr.lower())

        # Mismatched hash rejected (binary and LICENSE) and tampered SHA256SUMS.txt rejected.
        stage_bad_hash = self.work / "stage-bad-hash"
        write_stage_dir(stage_bad_hash)
        (stage_bad_hash / "rigpanel-worker.exe").write_bytes(b"tampered")
        res_hash = self.run_cli("--stage-dir", str(stage_bad_hash))
        self.assertNotEqual(res_hash.returncode, 0)
        self.assertIn("mismatch", res_hash.stderr.lower())

        stage_bad_lic = self.work / "stage-bad-license"
        write_stage_dir(stage_bad_lic)
        (stage_bad_lic / "LICENSE").write_bytes(b"tampered-license")
        res_bad_lic = self.run_cli("--stage-dir", str(stage_bad_lic))
        self.assertNotEqual(res_bad_lic.returncode, 0)
        self.assertIn("mismatch", res_bad_lic.stderr.lower())

        stage_bad_sums = self.work / "stage-bad-sums"
        checksums_bad = write_stage_dir(stage_bad_sums)
        checksums_bad.write_text(
            checksums_bad.read_text(encoding="ascii").replace("  LICENSE", "  WRONG", 1),
            encoding="ascii",
        )
        res_bad_sums = self.run_cli("--stage-dir", str(stage_bad_sums))
        self.assertNotEqual(res_bad_sums.returncode, 0)

        # Forbidden rigpanel-worker-fixture.exe and .pdb rejected even when listed in SHA256SUMS.txt.
        for forbidden_name in ("rigpanel-worker-fixture.exe", "rigpanel-worker.pdb"):
            stage_forbid = self.work / f"stage-forbid-{forbidden_name}"
            write_stage_dir(stage_forbid, include=(*all_files, forbidden_name))
            res_forbid = self.run_cli("--stage-dir", str(stage_forbid))
            self.assertNotEqual(res_forbid.returncode, 0, f"expected rejection of {forbidden_name}")
            self.assertIn("forbidden", res_forbid.stderr.lower())

            res_forbid_skip = self.run_cli("--stage-dir", str(stage_forbid), "--skip-checksums")
            self.assertNotEqual(res_forbid_skip.returncode, 0, f"expected rejection of {forbidden_name} with --skip-checksums")
            self.assertIn("forbidden", res_forbid_skip.stderr.lower())

        # Extra unlisted file rejected.
        stage_extra = self.work / "stage-extra"
        write_stage_dir(stage_extra)
        (stage_extra / "unexpected.dll").write_bytes(b"extra")
        res_extra = self.run_cli("--stage-dir", str(stage_extra))
        self.assertNotEqual(res_extra.returncode, 0)
        self.assertIn("extra", res_extra.stderr.lower())

        # Listed file missing from disk rejected.
        stage_listed_missing = self.work / "stage-listed-missing"
        checksums = write_stage_dir(stage_listed_missing)
        checksums.write_text(
            checksums.read_text(encoding="ascii") + f"{'0' * 64}  ghost.exe\n",
            encoding="ascii",
        )
        res_ghost = self.run_cli("--stage-dir", str(stage_listed_missing))
        self.assertNotEqual(res_ghost.returncode, 0)

    def test_path_traversal_and_reparse_point_rejected(self) -> None:
        raw, raw_sha, content_sha = make_rgp_bytes("nicehck.pureaural", "1.1.0")
        entry = make_entry("nicehck.pureaural", "1.1.0", raw, raw_sha, content_sha)
        entry["download_url"] = f"artifacts/{COMMIT_SHA}/{raw_sha}/../evil.rgp"
        snap_trav = self.work / "snap-traversal"
        write_signed_snapshot(snap_trav, [(entry, None)])
        res_trav = self.run_cli("--snapshot-dir", str(snap_trav), "--verify-key", TEST_KEY_ID, TEST_PUBLIC_HEX)
        self.assertNotEqual(res_trav.returncode, 0)

        # Reparse point (Windows NTFS junction, or symlink on POSIX) inside snapshot rejected.
        snap_link = self.work / "snap-junction"
        valid_entry = make_entry("nicehck.pureaural", "1.1.0", raw, raw_sha, content_sha)
        write_signed_snapshot(snap_link, [(valid_entry, raw)])
        outside = self.work / "outside"
        outside.mkdir()
        (outside / "dummy.rgp").write_bytes(raw)
        create_junction(snap_link / "artifacts" / ("b" * 40), outside)
        res_link = self.run_cli("--snapshot-dir", str(snap_link), "--verify-key", TEST_KEY_ID, TEST_PUBLIC_HEX)
        self.assertNotEqual(res_link.returncode, 0)
        self.assertTrue("reparse" in res_link.stderr.lower() or "symlink" in res_link.stderr.lower(), res_link.stderr)

    def test_inplace_upgrade_preserves_grants_and_presets_and_iss_policy(self) -> None:
        MOD.verify_iss(ISS)

        # Bad ISS narrowing back to Win11-only or lowering below 10.0.19041 must fail.
        for bad_min_ver in ("10.0.22000", "10.0"):
            bad_min_iss = self.work / f"bad-min-{bad_min_ver}.iss"
            bad_min_iss.write_text(
                ISS.read_text(encoding="utf-8-sig").replace(
                    "MinVersion=10.0.19041",
                    f"MinVersion={bad_min_ver}",
                    1,
                ),
                encoding="utf-8",
            )
            res_bad_min = self.run_cli("--iss-path", str(bad_min_iss))
            self.assertNotEqual(res_bad_min.returncode, 0)
            self.assertIn("minversion", res_bad_min.stderr.lower())

        # Bad ISS removing user data during [InstallDelete] must fail.
        bad_iss = self.work / "bad.iss"
        bad_iss.write_text(
            ISS.read_text(encoding="utf-8-sig").replace(
                '[InstallDelete]\n',
                '[InstallDelete]\nType: filesandordirs; Name: "{localappdata}\\RigPanel\\grants"\n',
                1,
            ),
            encoding="utf-8",
        )
        res_bad_iss = self.run_cli("--iss-path", str(bad_iss))
        self.assertNotEqual(res_bad_iss.returncode, 0)
        self.assertIn("installdelete", res_bad_iss.stderr.lower())

        # Bad ISS missing rigpanel-worker.exe must fail.
        bad_worker_iss = self.work / "bad-worker.iss"
        bad_worker_iss.write_text(
            ISS.read_text(encoding="utf-8-sig").replace(
                'Source: "{#StageDir}\\rigpanel-worker.exe"; DestDir: "{app}"; Flags: ignoreversion\n',
                "",
                1,
            ),
            encoding="utf-8",
        )
        res_bad_worker = self.run_cli("--iss-path", str(bad_worker_iss))
        self.assertNotEqual(res_bad_worker.returncode, 0)
        self.assertIn("rigpanel-worker.exe", res_bad_worker.stderr)

        # Bad ISS missing LICENSE must fail.
        bad_lic_iss = self.work / "bad-license.iss"
        bad_lic_iss.write_text(
            ISS.read_text(encoding="utf-8-sig").replace(
                'Source: "{#StageDir}\\LICENSE"; DestDir: "{app}"; Flags: ignoreversion\n',
                "",
                1,
            ),
            encoding="utf-8",
        )
        res_bad_lic = self.run_cli("--iss-path", str(bad_lic_iss))
        self.assertNotEqual(res_bad_lic.returncode, 0)
        self.assertIn("LICENSE", res_bad_lic.stderr)

        # Bad ISS calling RemoveLocalData during install/upgrade must fail.
        bad_call_iss = self.work / "bad-call.iss"
        bad_call_iss.write_text(
            ISS.read_text(encoding="utf-8-sig").replace(
                "if Step = ssPostInstall then begin",
                "if Step = ssPostInstall then begin\n    RemoveLocalData(ExpandConstant('{localappdata}\\RigPanel'));",
                1,
            ),
            encoding="utf-8",
        )
        res_bad_call = self.run_cli("--iss-path", str(bad_call_iss))
        self.assertNotEqual(res_bad_call.returncode, 0)
        self.assertIn("curstepchanged", res_bad_call.stderr.lower())

        # Simulate v1 -> v2 in-place upgrade with mocked grants, plugins, and custom presets.
        raw1, raw1_sha, content1_sha = make_rgp_bytes("nicehck.pureaural", "1.0.0")
        raw2, raw2_sha, content2_sha = make_rgp_bytes("nicehck.pureaural", "1.1.0")
        snap1 = self.work / "snap-v1"
        snap2 = self.work / "snap-v2"
        write_signed_snapshot(snap1, [(make_entry("nicehck.pureaural", "1.0.0", raw1, raw1_sha, content1_sha), raw1)], sequence=1)
        write_signed_snapshot(snap2, [(make_entry("nicehck.pureaural", "1.1.0", raw2, raw2_sha, content2_sha), raw2)], sequence=2)

        app_dir = self.work / "app"
        app_snap = app_dir / "plugin-snapshot"
        shutil.copytree(snap1, app_snap)
        (app_snap / "rigpanel-owned.txt").write_bytes(b"RigPanel plugin snapshot v1")

        data_dir = self.work / "localappdata" / "RigPanel"
        grant_file = data_dir / "grants" / "nicehck.pureaural.external.read.grant"
        preset_file = data_dir / "presets" / "nicehck.pureaural" / "custom.json"
        plugin_file = data_dir / "plugins" / "nicehck.pureaural.rgp"
        settings_file = data_dir / "app-settings.json"
        for path, body in (
            (grant_file, b"RigPanel-Luau-Grant-1\nnicehck.pureaural\n1\n"),
            (preset_file, b'{"version":1,"presets":[{"name":"My Curve"}]}'),
            (plugin_file, raw1),
            (settings_file, b'{"version":1,"theme":"dark"}'),
        ):
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(body)
        before = MOD.snapshot_user_data_hashes(data_dir)

        res_upg = self.run_cli(
            "--snapshot-dir", str(snap2),
            "--verify-key", TEST_KEY_ID, TEST_PUBLIC_HEX,
            "--simulate-upgrade-into", str(app_dir),
            "--user-data-dir", str(data_dir),
        )
        self.assertEqual(res_upg.returncode, 0, res_upg.stderr + res_upg.stdout)
        self.assertIn("upgrade retention ok", res_upg.stdout)
        self.assertEqual(MOD.snapshot_user_data_hashes(data_dir), before)
        self.assertFalse((app_snap / "artifacts" / COMMIT_SHA / raw1_sha / "nicehck.pureaural.rgp").exists())
        self.assertTrue((app_snap / "artifacts" / COMMIT_SHA / raw2_sha / "nicehck.pureaural.rgp").exists())

    def test_iss_preprocessor_branches_and_forbidden_entries(self) -> None:
        base = ISS.read_text(encoding="utf-8-sig")
        self.assertNotIn("FileExists", base)
        self.assertIn("#ifndef StageDir", base)
        lic_line = 'Source: "{#StageDir}\\LICENSE"; DestDir: "{app}"; Flags: ignoreversion'
        fixture_line = 'Source: "{#StageDir}\\rigpanel-worker-fixture.exe"; DestDir: "{app}"; Flags: ignoreversion'
        pdb_line = 'Source: "{#StageDir}\\rigpanel-worker.pdb"; DestDir: "{app}"; Flags: ignoreversion'
        self.assertIn(lic_line, base)

        def write_and_check(name: str, text: str) -> subprocess.CompletedProcess[str]:
            path = self.work / f"{name}.iss"
            path.write_text(text, encoding="utf-8")
            return self.run_cli("--iss-path", str(path))

        # Regression: #if FileExists(...) guarding LICENSE must be rejected.
        res = write_and_check(
            "lic-fileexists",
            base.replace(lic_line, f'#if FileExists(AddBackslash(SourcePath) + "..\\LICENSE")\n{lic_line}\n#endif', 1),
        )
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("LICENSE", res.stderr)

        # #ifdef of unknown flag guarding required LICENSE must be rejected.
        res = write_and_check(
            "lic-ifdef",
            base.replace(lic_line, f"#ifdef INCLUDE_LICENSE\n{lic_line}\n#endif", 1),
        )
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("LICENSE", res.stderr)

        # #if 0 ... #else ... LICENSE ... #endif places LICENSE in active #else branch -> pass.
        res = write_and_check(
            "lic-in-else",
            base.replace(lic_line, f"#if 0\n{fixture_line}\n#else\n{lic_line}\n#endif", 1),
        )
        self.assertEqual(res.returncode, 0, res.stderr + res.stdout)

        # LICENSE only in dead #if 0 branch -> fail.
        res = write_and_check(
            "lic-in-dead",
            base.replace(lic_line, f"#if 0\n{lic_line}\n#endif", 1),
        )
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("LICENSE", res.stderr)

        # #elif chain: dead #if 0, active #elif 1 (LICENSE), dead #else (fixture) -> pass.
        res = write_and_check(
            "lic-in-elif",
            base.replace(lic_line, f"#if 0\n{pdb_line}\n#elif 1\n{lic_line}\n#else\n{fixture_line}\n#endif", 1),
        )
        self.assertEqual(res.returncode, 0, res.stderr + res.stdout)

        # Shadowed #elif 1 after active #if 1 is dead -> fixture ignored -> pass.
        res = write_and_check(
            "shadowed-elif",
            base.replace(lic_line, f"#if 1\n{lic_line}\n#elif 1\n{fixture_line}\n#endif", 1),
        )
        self.assertEqual(res.returncode, 0, res.stderr + res.stdout)

        # Active #if 1 / optional #ifdef / top-level forbidden fixture or pdb -> rejected.
        for label, snippet in (
            ("fixture-top", f"{lic_line}\n{fixture_line}"),
            ("fixture-if1", f"{lic_line}\n#if 1\n{fixture_line}\n#endif"),
            ("fixture-ifdef", f"{lic_line}\n#ifdef DEBUG_FIXTURE\n{fixture_line}\n#endif"),
            ("pdb-if1", f"{lic_line}\n#if 1\n{pdb_line}\n#endif"),
            ("fixture-define-on", f"{lic_line}\n#define EnableFixture 1\n#if EnableFixture\n{fixture_line}\n#endif"),
        ):
            res = write_and_check(label, base.replace(lic_line, snippet, 1))
            self.assertNotEqual(res.returncode, 0, f"expected rejection for {label}")
            self.assertIn("forbidden", res.stderr.lower())

        # Inactive branches (#if 0, #else after #if 1, #define EnableFixture 0) ignore forbidden files -> pass.
        for label, snippet in (
            ("fixture-dead-if0", f"{lic_line}\n#if 0\n{fixture_line}\n#endif"),
            ("fixture-dead-else", f"#if 1\n{lic_line}\n#else\n{fixture_line}\n#endif"),
            ("fixture-define-off", f"{lic_line}\n#define EnableFixture 0\n#if EnableFixture\n{fixture_line}\n#endif"),
            ("fixture-nested-dead", f"{lic_line}\n#if 0\n#if 1\n{fixture_line}\n#endif\n#endif"),
        ):
            res = write_and_check(label, base.replace(lic_line, snippet, 1))
            self.assertEqual(res.returncode, 0, f"{label} failed: {res.stderr + res.stdout}")

        # Active vs inactive [Setup] override, [InstallDelete], and RemoveLocalData branches.
        res = write_and_check(
            "setup-dead-override",
            base.replace("MinVersion=10.0.19041", "MinVersion=10.0.19041\n#if 0\nMinVersion=10.0.22000\n#endif", 1),
        )
        self.assertEqual(res.returncode, 0, res.stderr + res.stdout)
        res = write_and_check(
            "setup-opt-override",
            base.replace("MinVersion=10.0.19041", "MinVersion=10.0.19041\n#ifdef WIN11_ONLY\nMinVersion=10.0.22000\n#endif", 1),
        )
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("minversion", res.stderr.lower())

        res = write_and_check(
            "installdelete-dead",
            base.replace(
                "[InstallDelete]\n",
                '[InstallDelete]\n#if 0\nType: filesandordirs; Name: "{localappdata}\\RigPanel\\grants"\n#endif\n',
                1,
            ),
        )
        self.assertEqual(res.returncode, 0, res.stderr + res.stdout)
        res = write_and_check(
            "installdelete-active",
            base.replace(
                "[InstallDelete]\n",
                '[InstallDelete]\n#if 1\nType: filesandordirs; Name: "{localappdata}\\RigPanel\\grants"\n#endif\n',
                1,
            ),
        )
        self.assertNotEqual(res.returncode, 0)
        self.assertIn("installdelete", res.stderr.lower())

        res = write_and_check(
            "code-dead-call",
            base.replace(
                "if Step = ssPostInstall then begin",
                "if Step = ssPostInstall then begin\n#if 0\n    RemoveLocalData(ExpandConstant('{localappdata}\\RigPanel'));\n#endif",
                1,
            ),
        )
        self.assertEqual(res.returncode, 0, res.stderr + res.stdout)

        # Unbalanced preprocessor directives rejected.
        for label, suffix in (
            ("unmatched-endif", "\n#endif\n"),
            ("unclosed-if", "\n#if 1\n"),
            ("elif-after-else", "\n#if 0\n#else\n#elif 1\n#endif\n"),
        ):
            res = write_and_check(label, base + suffix)
            self.assertNotEqual(res.returncode, 0, f"expected rejection for {label}")

    def test_cli_cross_check_when_available(self) -> None:
        cli_env = os.environ.get("RIGPANEL_TEST_CLI")
        cli = Path(cli_env) if cli_env else (ROOT / "target" / "debug" / "rigpanel-cli.exe")
        if not cli.is_file():
            self.skipTest(f"rigpanel-cli.exe not built at {cli}")
        raw, raw_sha, content_sha = make_rgp_bytes("nicehck.pureaural", "1.1.0")
        entry = make_entry("nicehck.pureaural", "1.1.0", raw, raw_sha, content_sha)
        snap = self.work / "snap-cli"
        write_signed_snapshot(snap, [(entry, raw)], sequence=9)
        res = self.run_cli(
            "--snapshot-dir", str(snap),
            "--cli", str(cli),
            "--index-url", INDEX_URL,
            "--verify-key", TEST_KEY_ID, TEST_PUBLIC_HEX,
        )
        self.assertEqual(res.returncode, 0, res.stderr + res.stdout)
        self.assertIn("snapshot ok", res.stdout)


if __name__ == "__main__":
    unittest.main()
