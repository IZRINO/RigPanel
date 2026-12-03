#!/usr/bin/env python3
"""Publisher/installer acceptance against a pinned Windows RigPanel CLI."""

import hashlib
import http.server
import json
import os
from pathlib import Path
import shutil
import ssl
import subprocess
import sys
import tempfile
import threading
import unittest


ROOT = Path(__file__).resolve().parents[1]
TOOL = ROOT / "scripts" / "plugin-source.py"
CLI = Path(os.environ.get(
    "RIGPANEL_TEST_CLI", ROOT / "target/debug/rigpanel-cli.exe"
)).resolve()
INDEX_URL = "https://plugins.example.test/registry/index.json"
# RFC 8032 §7.1 TEST 1, intentionally public and never a production key.
TEST_PUBLIC = "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a"
TEST_KEY_ARGS = ("--verify-key", "publication-test", TEST_PUBLIC)
TEST_PKCS8 = bytes.fromhex(
    "302e020100300506032b657004220420"
    "9d61b19deffd5a60ba844af492ec2cc4"
    "4449c5697b326919703bac031cae7f60"
)

MANIFEST = """schema_version = 3
grant_version = 1
version = "1.0.0"
plugin_id = "example.synthetic-release"
device = "Synthetic Release Device"
short_name = "Synthetic Release"
category = "dac_amp"
power_source = "wired_only"

[match]
vid = 0x1234
pid = 0x5678
connection = "usb"

[hid]
interface = 0
usage_page = 0x000c
usage = 0x0001
input_bytes = 4
output_bytes = 4
input_report_id = 0x4b
output_report_id = 0x4b

[[settings]]
id = "indicator"
label = "Indicator"
group = "Panel"
type = "bool"
access = "read"
readback = "exact"
"""

SCRIPT = r"""return {
    read = function(hid, key)
        assert(key == "setting.indicator")
        local reply = hid.query(buffer.fromstring("\075\016"), function() return true end)
        return buffer.readu8(reply, 2) == 1
    end,
}"""

FIXTURE = {
    "version": 2,
    "cases": [{
        "target": {"custom": "indicator"},
        "before": {"bool": True},
        "exchanges": [{"query": {"request": "4b10", "replies": ["4b100100"]}}],
    }],
}


class PublisherTest(unittest.TestCase):
    def setUp(self):
        if not CLI.is_file():
            self.fail(f"Build the Windows CLI or set RIGPANEL_TEST_CLI: {CLI}")
        temporary = tempfile.TemporaryDirectory(prefix="rigpanel-publisher-")
        self.addCleanup(temporary.cleanup)
        self.workspace = Path(temporary.name)
        self.repository = self.workspace / "source"
        self.plugin = self.repository / "synthetic"
        self.plugin.mkdir(parents=True)
        (self.plugin / "manifest.toml").write_text(MANIFEST, encoding="utf-8")
        (self.plugin / "plugin.luau").write_text(SCRIPT, encoding="utf-8")
        (self.repository / "source.toml").write_text(
            '[[plugin]]\npath = "synthetic"\nmin_rigpanel_version = "0.1.0"\n',
            encoding="utf-8",
        )
        self.env = {
            **os.environ,
            "LOCALAPPDATA": str(self.workspace / "userdata"),
            "GIT_CONFIG_NOSYSTEM": "1",
            "GIT_CONFIG_GLOBAL": os.devnull,
        }
        self.write_fixture(FIXTURE)
        self.git("init", "--quiet")

    def git(self, *args):
        return subprocess.check_output(
            ["git", "-c", "core.autocrlf=false", "-C", self.repository, *args],
            env=self.env,
        ).decode("ascii").strip()

    def write_fixture(self, data):
        (self.plugin / "fixture.json").write_text(json.dumps(data), encoding="utf-8")

    def commit(self):
        self.git("add", "--", ".")
        self.git("-c", "user.name=RigPanel Test",
                 "-c", "user.email=synthetic@example.test",
                 "commit", "--quiet", "-m", "Synthetic plugin")
        return self.git("rev-parse", "HEAD")

    def build(self, revision, output, *extra):
        return subprocess.run(
            [
                sys.executable, TOOL, "build", "--cli", CLI, "--repo", self.repository,
                "--commit", revision, "--index-url", INDEX_URL, "--out", output, *extra,
            ],
            env=self.env,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
        )

    def assert_ok(self, result):
        output = result.stdout.decode("utf-8", errors="replace")
        self.assertEqual(result.returncode, 0, output)
        return output

    def verify(self, directory, url=INDEX_URL, *extra):
        return subprocess.run(
            [sys.executable, TOOL, "verify-tree", directory, "--cli", CLI,
             "--index-url", url, *extra],
            env=self.env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        )

    def test_publishes_only_after_final_bytes_pass_both_offline_commands(self):
        revision = self.commit()
        published = self.workspace / "public"
        result = self.build(revision, published)
        output = self.assert_ok(result)
        self.assertIn("plugin check", output)
        self.assertIn("plugin test", output)
        [entry] = json.loads((published / "index.json").read_bytes())["payload"]["plugins"]
        artifact = (published / entry["download_url"]).read_bytes()
        self.assertEqual(entry["verification_status"], "offline_checked")
        self.assertEqual(entry["size_bytes"], len(artifact))
        raw = hashlib.sha256(artifact).hexdigest()
        self.assertEqual(entry["raw_sha256"], raw)
        self.assertEqual(entry["download_url"], f"artifacts/{revision}/{raw}/synthetic.rgp")

        self.write_fixture({"version": 2, "cases": "not a valid case list"})
        broken_revision = self.commit()
        rejected = self.workspace / "rejected"
        result = self.build(broken_revision, rejected)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(b"plugin test", result.stdout)
        self.assertFalse(rejected.exists(), result.stdout.decode("utf-8", errors="replace"))
        self.assertEqual((published / entry["download_url"]).read_bytes(), artifact)
        reused = self.workspace / "carry-forward-rejected"
        result = self.build(broken_revision, reused, "--history", published)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn(b"plugin test", result.stdout)
        self.assertFalse(reused.exists())

    def test_artifacts_are_deterministic_at_a_commit_and_history_is_immutable(self):
        first = self.commit()
        published = self.workspace / "v1"
        self.assert_ok(self.build(first, published))
        [old_entry] = json.loads((published / "index.json").read_bytes())["payload"]["plugins"]
        old_path = old_entry["download_url"]
        raw = (published / old_path).read_bytes()

        # Neither unstaged files nor wall-clock/ZIP timestamps alter a release.
        (self.plugin / "plugin.luau").write_text("return nil", encoding="utf-8")
        repeated = self.workspace / "repeat"
        self.assert_ok(self.build(first, repeated))
        self.assertEqual((published / "index.json").read_bytes(), (repeated / "index.json").read_bytes())
        self.assertEqual((repeated / old_path).read_bytes(), raw)

        unchanged = self.workspace / "carry-forward"
        self.assert_ok(self.build(first, unchanged, "--history", published))
        self.assertEqual((unchanged / "index.json").read_bytes(), (published / "index.json").read_bytes())

        (self.plugin / "plugin.luau").write_text(SCRIPT + "\n-- new bytes\n", encoding="utf-8")
        reused = self.commit()
        rejected = self.workspace / "version-reused"
        error = self.build(reused, rejected, "--history", published)
        self.assertNotEqual(error.returncode, 0)
        self.assertIn(b"versions are immutable", error.stdout)
        self.assertFalse(rejected.exists())

        (self.plugin / "manifest.toml").write_text(MANIFEST.replace("1.0.0", "1.1.0"), encoding="utf-8")
        second = self.commit()
        new = self.workspace / "v2"
        self.assert_ok(self.build(second, new, "--history", published))
        self.assertEqual((new / old_path).read_bytes(), raw)
        [old, updated] = json.loads((new / "index.json").read_bytes())["payload"]["plugins"]
        self.assertEqual(old, old_entry)
        self.assertEqual(updated["version"], "1.1.0")
        self.assertNotEqual(updated["raw_sha256"], old["raw_sha256"])
        self.assert_ok(self.verify(new))
        active = self.workspace / "active-only"
        retired = f"{old['plugin_id']}@{old['version']}"
        self.assert_ok(self.build(second, active, "--history", new, "--retire", retired))
        self.assertEqual(json.loads((active / "index.json").read_bytes())["payload"]["plugins"], [updated])
        rejected_again = self.workspace / "retired-version-reused"
        error = self.build(reused, rejected_again, "--history", new, "--retire", retired)
        self.assertNotEqual(error.returncode, 0)
        self.assertIn(b"versions are immutable", error.stdout)
        self.assertFalse(rejected_again.exists())

    def test_signed_tree_can_be_mirrored_exactly_and_tampering_is_rejected(self):
        revision = self.commit()
        key = self.workspace / "synthetic-pkcs8.der"
        key.write_bytes(TEST_PKCS8)
        published = self.workspace / "official"
        self.assert_ok(self.build(
            revision, published, "--sequence", "12", "--key-id", "publication-test",
            "--signing-key", key, *TEST_KEY_ARGS,
        ))
        self.assert_ok(self.verify(published, INDEX_URL, *TEST_KEY_ARGS))
        mirror = self.workspace / "mirror"
        shutil.copytree(published, mirror)
        mirror_url = "https://mirror.example.test/copy/index.json?channel=test"
        self.assert_ok(self.verify(mirror, mirror_url, *TEST_KEY_ARGS))
        signed = (published / "index.json").read_bytes()
        self.assertEqual((mirror / "index.json").read_bytes(), signed)
        self.assertNotEqual(self.verify(mirror, mirror_url, "--official").returncode, 0)

        # Replacing even legal JSON whitespace invalidates the signed raw payload.
        tampered = signed.replace(b'"sequence":12', b'"sequence": 12', 1)
        self.assertNotEqual(tampered, signed)
        (mirror / "index.json").write_bytes(tampered)
        self.assertNotEqual(self.verify(mirror, mirror_url, *TEST_KEY_ARGS).returncode, 0)
        (mirror / "index.json").write_bytes(signed)
        [entry] = json.loads(signed)["payload"]["plugins"]
        file = mirror / entry["download_url"]
        file.write_bytes(file.read_bytes() + b"\x00")
        self.assertNotEqual(self.verify(mirror, mirror_url, *TEST_KEY_ARGS).returncode, 0)
        self.assert_ok(self.verify(published, INDEX_URL, *TEST_KEY_ARGS))

    def make_installer_snapshots(self, out):
        key = self.workspace / "synthetic-pkcs8.der"
        key.write_bytes(TEST_PKCS8)
        params = ("--official", "--key-id", "publication-test", "--signing-key", key)
        old = out / "snapshot-v1"
        self.assert_ok(self.build(self.commit(), old, "--sequence", "1", *params))
        (self.plugin / "manifest.toml").write_text(
            MANIFEST.replace("1.0.0", "1.1.0"), encoding="utf-8"
        )
        current = out / "snapshot-v2"
        self.assert_ok(self.build(
            self.commit(), current, "--sequence", "2", "--history", old, *params,
        ))
        [old_entry, _] = json.loads((current / "index.json").read_bytes())["payload"]["plugins"]
        (current / old_entry["download_url"]).unlink()

    def test_signing_requires_exact_https_bytes_and_verified_history(self):
        candidate = self.workspace / "prepared"
        self.assert_ok(self.build(self.commit(), candidate))
        [entry] = json.loads((candidate / "index.json").read_bytes())["payload"]["plugins"]
        artifact = (candidate / entry["download_url"]).read_bytes()
        key = self.workspace / "synthetic-pkcs8.der"
        key.write_bytes(TEST_PKCS8)
        cert = self.workspace / "origin.pem"
        tls_key = self.workspace / "origin-key.pem"
        git_exec_path = Path(self.git("--exec-path"))
        openssl = shutil.which("openssl") or git_exec_path.parents[1] / "bin" / "openssl.exe"
        subprocess.run(
            [openssl, "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
             "-subj", "/CN=RigPanel publisher test",
             "-addext", "subjectAltName=IP:127.0.0.1",
             "-addext", "basicConstraints=critical,CA:TRUE",
             "-keyout", tls_key, "-out", cert],
            check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        )
        self.env["SSL_CERT_FILE"] = str(cert)
        expected_path = "/registry/" + entry["download_url"]
        requests = []
        mode = "redirect"

        class Origin(http.server.BaseHTTPRequestHandler):
            def do_GET(handler):
                requests.append((handler.command, handler.path, handler.headers["Accept-Encoding"]))
                if mode == "redirect":
                    handler.send_response(302)
                    handler.send_header("Location", expected_path)
                    handler.end_headers()
                    return
                handler.send_response(200)
                if mode == "compressed":
                    handler.send_header("Content-Encoding", "gzip")
                handler.end_headers()
                if mode == "altered":
                    handler.wfile.write(b"\0" + artifact[1:])
                elif mode == "oversized":
                    handler.wfile.write(artifact + b"\0")
                else:
                    handler.wfile.write(artifact)

            def log_message(self, *_):
                pass

        origin = http.server.ThreadingHTTPServer(("127.0.0.1", 0), Origin)
        tls = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
        tls.load_cert_chain(cert, tls_key)
        origin.socket = tls.wrap_socket(origin.socket, server_side=True)
        server = threading.Thread(target=origin.serve_forever, daemon=True)
        server.start()
        self.addCleanup(origin.server_close)
        self.addCleanup(origin.shutdown)

        def promote(out, *history, sequence="1", host="127.0.0.1"):
            index_url = f"https://{host}:{origin.server_port}/registry/index.json?public=1"
            command = [
                sys.executable, TOOL, "sign-published", candidate, "--cli", CLI,
                "--index-url", index_url, "--out", out, "--sequence", sequence,
                "--key-id", "publication-test", "--signing-key", key, *TEST_KEY_ARGS,
                *history,
            ]
            return subprocess.run(command, env=self.env, stdout=subprocess.PIPE,
                                  stderr=subprocess.STDOUT)

        final = self.workspace / "signed-index.json"
        for expected, case in (
            (b"HTTP 302", "redirect"), (b"digest", "altered"),
            (b"byte length", "oversized"), (b"identity bytes", "compressed"),
        ):
            mode = case
            failed = promote(final, "--initial-release")
            self.assertNotEqual(failed.returncode, 0)
            self.assertIn(expected, failed.stdout)
            self.assertFalse(final.exists())
        mode = "correct"
        wrong_host = promote(final, "--initial-release", host="localhost")
        self.assertNotEqual(wrong_host.returncode, 0)
        self.assertIn(b"CERTIFICATE_VERIFY_FAILED", wrong_host.stdout)
        self.assertFalse(final.exists())
        self.assert_ok(promote(final, "--initial-release"))
        signed = json.loads(final.read_bytes())
        self.assertEqual(signed["payload"]["source_id"], "rigpanel")
        self.assertEqual(signed["payload"]["sequence"], 1)
        self.assertEqual(signed["payload"]["plugins"], [entry])
        self.assertEqual(signed["signature"]["key_id"], "publication-test")
        self.assertEqual(len(signed["signature"]["ed25519"]), 128)
        self.assertEqual(requests, [("GET", expected_path, "identity")] * 5)

        next_release = self.workspace / "next-index.json"
        self.assertIn(b"history", promote(next_release).stdout)
        self.assertIn(b"sequence", promote(next_release, "--history", final).stdout)
        self.assertFalse(next_release.exists())
        equivocal_payload = self.workspace / "equivocal-payload.json"
        equivocal_payload.write_text(json.dumps(signed["payload"], indent=2), encoding="utf-8")
        equivocal = self.workspace / "equivocal-index.json"
        fixture_url = f"https://127.0.0.1:{origin.server_port}/registry/index.json"
        equivocal.write_bytes(subprocess.check_output(
            [CLI, "plugin", "source", "sign", equivocal_payload, fixture_url,
             "publication-test", key],
            env=self.env,
        ))
        self.assertNotEqual(final.read_bytes(), equivocal.read_bytes())
        failure = promote(next_release, "--history", final, "--history", equivocal, sequence="2")
        self.assertNotEqual(failure.returncode, 0)
        self.assertIn(b"conflicting official payloads", failure.stdout)
        self.assertFalse(next_release.exists())
        self.assert_ok(promote(next_release, "--history", final, sequence="2"))
        self.assertEqual(json.loads(next_release.read_bytes())["payload"]["sequence"], 2)


if __name__ == "__main__":
    if len(sys.argv) == 3 and sys.argv[1] == "--prepare-installer-fixtures":
        test = PublisherTest()
        try:
            test.setUp()
            test.make_installer_snapshots(Path(sys.argv[2]).resolve(strict=True))
        finally:
            test.doCleanups()
    else:
        unittest.main()
