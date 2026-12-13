#!/usr/bin/env python3
"""Publisher/installer acceptance against a pinned Windows RigPanel CLI."""

import hashlib
import http.client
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

PILOT_MANIFEST = """schema_version = 3
grant_version = 1
version = "1.0.0"
plugin_id = "example.pureaural-peq-direct"
device = "NICEHCK PureAural"
short_name = "PureAural PEQ"
category = "dac_amp"
power_source = "wired_only"

[match]
vid = 0x3302
pid = 0x4322
connection = "usb_type_c"

[hid]
interface = 0
usage_page = 0x000c
usage = 0x0001
input_bytes = 4
output_bytes = 4
input_report_id = 0x4b
output_report_id = 0x4b

[[settings]]
id = "peq_preset_index"
label = "PEQ Preset Index"
group = "EQ"
type = "integer"
min = 0
max = 255
step = 1
access = "read"
readback = "exact"
"""

PILOT_SCRIPT = r"""return {
    read = function(hid, key)
        assert(key == "setting.peq_preset_index")
        local reply = hid.query(buffer.fromstring("\075\128"), function(packet)
            return buffer.len(packet) == 4 and buffer.readu8(packet, 0) == 75
        end)
        return buffer.readu8(reply, 2)
    end,
}"""

PILOT_FIXTURE = {
    "version": 2,
    "cases": [{
        "target": {"custom": "peq_preset_index"},
        "before": {"integer": 2},
        "exchanges": [{"query": {"request": "4b80", "replies": ["4b800200"]}}],
    }],
}

OFFICIAL_PUREAURAL_MANIFEST = """schema_version = 3
grant_version = 2
version = "1.1.0"
plugin_id = "nicehck.pureaural"
device = "NICEHCK PureAural"
short_name = "PureAural"
category = "dac_amp"
power_source = "wired_only"
capabilities = [
    { id = "device.firmware_version", type = "firmware_version", access = "read", readback = "exact" },
]

[match]
vid = 0x3302
pid = 0x4322
connection = "usb_type_c"

[hid]
interface = 0
usage_page = 0x000c
usage = 0x0001
input_bytes = 4
output_bytes = 4
input_report_id = 0x4b
output_report_id = 0x4b

[[settings]]
id = "peq_preset_index"
label = "PEQ Preset Index"
group = "EQ"
type = "integer"
min = 0
max = 255
step = 1
access = "read"
readback = "exact"
"""

OFFICIAL_PUREAURAL_SCRIPT = r"""local function read_firmware(hid)
    local reply = hid.query(buffer.fromstring("\075\012"), function(packet)
        return buffer.len(packet) == 4 and buffer.readu8(packet, 0) == 75
    end)
    return string.format("%d.%d", buffer.readu8(reply, 2), buffer.readu8(reply, 3))
end

return {
    inspect = read_firmware,
    read = function(hid, key)
        if key == "device.firmware_version" then
            return read_firmware(hid)
        end
        assert(key == "setting.peq_preset_index")
        local reply = hid.query(buffer.fromstring("\075\128"), function(packet)
            return buffer.len(packet) == 4 and buffer.readu8(packet, 0) == 75
        end)
        return buffer.readu8(reply, 2)
    end,
}"""

OFFICIAL_PUREAURAL_FIXTURE = {
    "version": 2,
    "cases": [
        {
            "target": {"standard": "device.firmware_version"},
            "before": {"firmware_version": "0.5"},
            "exchanges": [{"query": {"request": "4b0c", "replies": ["4b0c0005"]}}],
        },
        {
            "target": {"custom": "peq_preset_index"},
            "before": {"integer": 2},
            "exchanges": [{"query": {"request": "4b80", "replies": ["4b800200"]}}],
        },
    ],
}


class PublisherTest(unittest.TestCase):
    def setUp(self):
        if not CLI.is_file():
            self.fail(f"Build the Windows CLI or set RIGPANEL_TEST_CLI: {CLI}")
        temporary = tempfile.TemporaryDirectory(prefix="rp-")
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

    def find_openssl(self):
        git_exec_path = Path(self.git("--exec-path"))
        return shutil.which("openssl") or str(git_exec_path.parents[1] / "bin" / "openssl.exe")

    def generate_ephemeral_ed25519(self, name="ephemeral"):
        openssl = self.find_openssl()
        private_der = subprocess.check_output(
            [openssl, "genpkey", "-algorithm", "ED25519", "-outform", "DER"],
            stderr=subprocess.PIPE,
        )
        public_spki = subprocess.check_output(
            [openssl, "pkey", "-inform", "DER", "-pubout", "-outform", "DER"],
            input=private_der,
            stderr=subprocess.PIPE,
        )
        spki_prefix = bytes.fromhex("302a300506032b6570032100")
        self.assertTrue(public_spki.startswith(spki_prefix) and len(public_spki) == 44)
        key_path = self.workspace / f"{name}.pkcs8.der"
        key_path.write_bytes(private_der)
        key_id = f"{name}-key"
        public_hex = public_spki[len(spki_prefix):].hex()
        return key_path, key_id, public_hex, ("--verify-key", key_id, public_hex)

    def write_plugin_dir(self, directory_name, manifest, script, fixture):
        directory = self.repository / directory_name
        directory.mkdir(parents=True, exist_ok=True)
        (directory / "manifest.toml").write_text(manifest, encoding="utf-8")
        (directory / "plugin.luau").write_text(script, encoding="utf-8")
        (directory / "fixture.json").write_text(json.dumps(fixture), encoding="utf-8")
        return directory

    def write_source_toml(self, rows):
        content = "".join(
            f'[[plugin]]\npath = "{path}"\nmin_rigpanel_version = "{version}"\n'
            for path, version in rows
        )
        (self.repository / "source.toml").write_text(content, encoding="utf-8")

    def start_https_origin(self):
        cert = self.workspace / "cutover-origin.pem"
        tls_key = self.workspace / "cutover-origin-key.pem"
        openssl = self.find_openssl()
        subprocess.run(
            [openssl, "req", "-x509", "-newkey", "rsa:2048", "-nodes", "-days", "1",
             "-subj", "/CN=RigPanel cutover test",
             "-addext", "subjectAltName=IP:127.0.0.1",
             "-addext", "basicConstraints=critical,CA:TRUE",
             "-keyout", tls_key, "-out", cert],
            check=True, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
        )
        self.env["SSL_CERT_FILE"] = str(cert)
        artifacts = {}
        faults = {}
        requests = []

        class Origin(http.server.BaseHTTPRequestHandler):
            def do_GET(handler):
                requests.append((handler.command, handler.path, handler.headers["Accept-Encoding"]))
                fault = faults.get(handler.path)
                if fault == "404" or handler.path not in artifacts:
                    handler.send_response(404)
                    handler.end_headers()
                    return
                if fault == "500":
                    handler.send_response(500)
                    handler.end_headers()
                    return
                if fault == "redirect":
                    handler.send_response(302)
                    handler.send_header("Location", handler.path)
                    handler.end_headers()
                    return
                payload = artifacts[handler.path]
                handler.send_response(200)
                if fault == "compressed":
                    handler.send_header("Content-Encoding", "gzip")
                handler.end_headers()
                if fault == "altered":
                    handler.wfile.write(bytes([payload[0] ^ 1]) + payload[1:])
                elif fault == "oversized":
                    handler.wfile.write(payload + b"\x00")
                else:
                    handler.wfile.write(payload)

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
        return origin, cert, artifacts, faults, requests

    def verify_index_cli(self, index_path, url, *extra):
        return subprocess.run(
            [CLI, "plugin", "source", "verify-index", index_path, url, *extra],
            env=self.env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        )

    def sign_published_cmd(self, tree, out, url, key_id, signing_key, key_args, *extra):
        return subprocess.run(
            [
                sys.executable, TOOL, "sign-published", tree, "--cli", CLI,
                "--index-url", url, "--out", out, "--key-id", key_id,
                "--signing-key", signing_key, *key_args, *extra,
            ],
            env=self.env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
        )

    def test_pr_candidate_check_and_test_gate_on_final_bytes_and_signed_history(self):
        key_path, key_id, _, key_args = self.generate_ephemeral_ed25519("pr-gate")
        self.write_plugin_dir("plugins/pilot", PILOT_MANIFEST, PILOT_SCRIPT, PILOT_FIXTURE)
        self.write_source_toml([("plugins/pilot", "0.1.0")])
        published_v1 = self.workspace / "p1"
        self.assert_ok(self.build(
            self.commit(), published_v1, "--sequence", "1", "--key-id", key_id,
            "--signing-key", key_path, *key_args,
        ))

        equivocal_v1 = self.workspace / "e1"
        self.write_source_toml([("plugins/pilot", "0.1.0"), ("synthetic", "0.1.0")])
        self.assert_ok(self.build(
            self.commit(), equivocal_v1, "--sequence", "1", "--key-id", key_id,
            "--signing-key", key_path, *key_args,
        ))

        tampered_v1 = self.workspace / "m1"
        shutil.copytree(published_v1, tampered_v1)
        signed_bytes = (tampered_v1 / "index.json").read_bytes()
        (tampered_v1 / "index.json").write_bytes(signed_bytes.replace(b'"sequence":1', b'"sequence": 1', 1))

        # 1. Invalid Luau syntax must fail `plugin check` and block candidate output.
        self.write_plugin_dir(
            "plugins/pureaural",
            OFFICIAL_PUREAURAL_MANIFEST,
            "return {",
            OFFICIAL_PUREAURAL_FIXTURE,
        )
        self.write_source_toml([("plugins/pureaural", "0.2.0")])
        bad_check_commit = self.commit()
        bad_check_out = self.workspace / "pr-bad-check"
        failed_check = self.build(
            bad_check_commit, bad_check_out, "--history", published_v1,
            "--retire", "example.pureaural-peq-direct@1.0.0",
            "--candidate-id", "nicehck.pureaural", *key_args,
        )
        self.assertNotEqual(failed_check.returncode, 0)
        self.assertIn(b"plugin check", failed_check.stdout)
        self.assertFalse(bad_check_out.exists())

        # 2. Mismatched fixture replies must fail `plugin test` and block candidate output.
        bad_fixture = {
            "version": 2,
            "cases": [
                {
                    "target": {"standard": "device.firmware_version"},
                    "before": {"firmware_version": "0.5"},
                    "exchanges": [{"query": {"request": "4b0c", "replies": ["4b0c0005"]}}],
                },
                {
                    "target": {"custom": "peq_preset_index"},
                    "before": {"integer": 2},
                    "exchanges": [{"query": {"request": "4b80", "replies": ["4b809900"]}}],
                },
            ],
        }
        self.write_plugin_dir(
            "plugins/pureaural",
            OFFICIAL_PUREAURAL_MANIFEST,
            OFFICIAL_PUREAURAL_SCRIPT,
            bad_fixture,
        )
        bad_test_commit = self.commit()
        bad_test_out = self.workspace / "pr-bad-test"
        failed_test = self.build(
            bad_test_commit, bad_test_out, "--history", published_v1,
            "--retire", "example.pureaural-peq-direct@1.0.0",
            "--candidate-id", "nicehck.pureaural", *key_args,
        )
        self.assertNotEqual(failed_test.returncode, 0)
        self.assertIn(b"plugin test", failed_test.stdout)
        self.assertFalse(bad_test_out.exists())

        # 3. Valid candidate bytes, testing invalid --candidate-id and tampered/equivocal history.
        self.write_plugin_dir(
            "plugins/pureaural",
            OFFICIAL_PUREAURAL_MANIFEST,
            OFFICIAL_PUREAURAL_SCRIPT,
            OFFICIAL_PUREAURAL_FIXTURE,
        )
        good_commit = self.commit()

        for bad_id in ("../bad", ""):
            rejected_id_out = self.workspace / f"pr-bad-id-{len(bad_id)}"
            rejected_id = self.build(
                good_commit, rejected_id_out, "--history", published_v1,
                "--retire", "example.pureaural-peq-direct@1.0.0",
                "--candidate-id", bad_id, *key_args,
            )
            self.assertNotEqual(rejected_id.returncode, 0)
            self.assertFalse(rejected_id_out.exists())

        tampered_out = self.workspace / "pr-tampered-history"
        tampered_res = self.build(
            good_commit, tampered_out, "--history", tampered_v1,
            "--retire", "example.pureaural-peq-direct@1.0.0",
            "--candidate-id", "nicehck.pureaural", *key_args,
        )
        self.assertNotEqual(tampered_res.returncode, 0)
        self.assertFalse(tampered_out.exists())

        equivocal_out = self.workspace / "pr-equivocal-history"
        equivocal_res = self.build(
            good_commit, equivocal_out, "--history", published_v1, "--history", equivocal_v1,
            "--retire", "example.pureaural-peq-direct@1.0.0",
            "--candidate-id", "nicehck.pureaural", *key_args,
        )
        self.assertNotEqual(equivocal_res.returncode, 0)
        self.assertIn(b"conflicting official payloads", equivocal_res.stdout)
        self.assertFalse(equivocal_out.exists())

        # 4. Valid unsigned PR build verifies signed history, runs offline check/test on final .rgp bytes.
        pr_out = self.workspace / "pr1"
        output = self.assert_ok(self.build(
            good_commit, pr_out, "--history", published_v1,
            "--retire", "example.pureaural-peq-direct@1.0.0",
            "--candidate-id", "nicehck.pureaural", *key_args,
        ))
        self.assertIn("plugin check: pureaural.rgp", output)
        self.assertIn("plugin test: pureaural.rgp", output)
        self.assert_ok(self.verify(pr_out))
        index_doc = json.loads((pr_out / "index.json").read_bytes())
        self.assertEqual(set(index_doc), {"payload"})
        [entry] = index_doc["payload"]["plugins"]
        self.assertEqual(entry["plugin_id"], "nicehck.pureaural")
        self.assertEqual(entry["version"], "1.1.0")
        self.assertEqual(entry["min_rigpanel_version"], "0.2.0")
        artifact_bytes = (pr_out / entry["download_url"]).read_bytes()
        self.assertEqual(entry["size_bytes"], len(artifact_bytes))
        self.assertEqual(entry["raw_sha256"], hashlib.sha256(artifact_bytes).hexdigest())
        self.assertFalse((self.workspace / "userdata" / "RigPanel").exists())

    def test_official_cutover_retires_pilot_preserves_history_and_blocks_bad_readback(self):
        key_path, key_id, _, key_args = self.generate_ephemeral_ed25519("cutover")
        origin, cert, artifacts, faults, _ = self.start_https_origin()
        index_url = f"https://127.0.0.1:{origin.server_port}/registry/index.json"

        def build_url(revision, output, *extra):
            return subprocess.run(
                [
                    sys.executable, TOOL, "build", "--cli", CLI, "--repo", self.repository,
                    "--commit", revision, "--index-url", index_url, "--out", output, *extra,
                ],
                env=self.env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            )

        def verify_url(tree, *extra):
            return subprocess.run(
                [
                    sys.executable, TOOL, "verify-tree", tree, "--cli", CLI,
                    "--index-url", index_url, *extra,
                ],
                env=self.env, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
            )

        def deploy_tree_artifacts(tree):
            payload = json.loads((tree / "index.json").read_bytes())["payload"]
            for entry in payload["plugins"]:
                path = "/registry/" + entry["download_url"]
                artifacts[path] = (tree / entry["download_url"]).read_bytes()

        # Batch 1 (Seq 1): pilot + unretired companion.
        self.write_plugin_dir("plugins/pilot", PILOT_MANIFEST, PILOT_SCRIPT, PILOT_FIXTURE)
        self.write_plugin_dir("plugins/synthetic", MANIFEST, SCRIPT, FIXTURE)
        self.write_source_toml([
            ("plugins/pilot", "0.1.0"),
            ("plugins/synthetic", "0.1.0"),
        ])
        commit1 = self.commit()
        tree1 = self.workspace / "t1"
        self.assert_ok(build_url(commit1, tree1))
        self.assert_ok(verify_url(tree1))
        deploy_tree_artifacts(tree1)

        signed_v1 = self.workspace / "signed-v1.json"
        self.assert_ok(self.sign_published_cmd(
            tree1, signed_v1, index_url, key_id, key_path, key_args,
            "--initial-release", "--sequence", "1",
        ))
        published_v1 = self.workspace / "p1"
        shutil.copytree(tree1 / "artifacts", published_v1 / "artifacts")
        shutil.copyfile(signed_v1, published_v1 / "index.json")

        v1_plugins = json.loads(signed_v1.read_bytes())["payload"]["plugins"]
        pilot_entry = next(e for e in v1_plugins if e["plugin_id"] == "example.pureaural-peq-direct")
        pilot_rel_url = pilot_entry["download_url"]
        pilot_bytes = (published_v1 / pilot_rel_url).read_bytes()
        pilot_sha256 = hashlib.sha256(pilot_bytes).hexdigest()
        self.assertEqual(pilot_entry["raw_sha256"], pilot_sha256)

        # Batch 2 (Seq 2): add official nicehck.pureaural (min 0.2.0) and retire pilot@1.0.0.
        self.write_plugin_dir(
            "plugins/pureaural",
            OFFICIAL_PUREAURAL_MANIFEST,
            OFFICIAL_PUREAURAL_SCRIPT,
            OFFICIAL_PUREAURAL_FIXTURE,
        )
        self.write_source_toml([
            ("plugins/synthetic", "0.1.0"),
            ("plugins/pureaural", "0.2.0"),
        ])
        commit2 = self.commit()
        tree2 = self.workspace / "t2"
        self.assert_ok(build_url(
            commit2, tree2, "--history", published_v1,
            "--retire", "example.pureaural-peq-direct@1.0.0",
            "--candidate-id", "nicehck.pureaural", *key_args,
        ))
        self.assert_ok(verify_url(tree2))
        tree2_plugins = json.loads((tree2 / "index.json").read_bytes())["payload"]["plugins"]
        self.assertEqual(
            [(e["plugin_id"], e["version"]) for e in tree2_plugins],
            [("example.synthetic-release", "1.0.0"), ("nicehck.pureaural", "1.1.0")],
        )
        pureaural_entry = next(e for e in tree2_plugins if e["plugin_id"] == "nicehck.pureaural")
        self.assertEqual(pureaural_entry["min_rigpanel_version"], "0.2.0")
        deploy_tree_artifacts(tree2)

        pureaural_http_path = "/registry/" + pureaural_entry["download_url"]
        pilot_http_path = "/registry/" + pilot_rel_url
        signed_v2 = self.workspace / "signed-v2.json"

        # Negative HTTPS readback gates (new artifact + retired historical artifact) must block signing.
        for path, mode, needle in (
            (pureaural_http_path, "404", b"HTTP 404"),
            (pureaural_http_path, "500", b"HTTP 500"),
            (pureaural_http_path, "altered", b"digest"),
            (pilot_http_path, "404", b"HTTP 404"),
            (pilot_http_path, "altered", b"digest"),
        ):
            faults[path] = mode
            failed = self.sign_published_cmd(
                tree2, signed_v2, index_url, key_id, key_path, key_args,
                "--history", signed_v1, "--retire", "example.pureaural-peq-direct@1.0.0",
                "--sequence", "2",
            )
            self.assertNotEqual(failed.returncode, 0)
            self.assertIn(needle, failed.stdout)
            self.assertFalse(signed_v2.exists())
            faults.clear()

        # Sequence reuse or out-of-range sequence must block signing.
        for bad_seq in ("1", "0"):
            failed = self.sign_published_cmd(
                tree2, signed_v2, index_url, key_id, key_path, key_args,
                "--history", signed_v1, "--retire", "example.pureaural-peq-direct@1.0.0",
                "--sequence", bad_seq,
            )
            self.assertNotEqual(failed.returncode, 0)
            self.assertFalse(signed_v2.exists())

        # Candidate tree built without --retire must be blocked by sign-published --retire.
        tree2_no_retire = self.workspace / "t2n"
        self.assert_ok(build_url(
            commit2, tree2_no_retire, "--history", published_v1,
            "--candidate-id", "nicehck.pureaural", *key_args,
        ))
        unretired_fail = self.sign_published_cmd(
            tree2_no_retire, signed_v2, index_url, key_id, key_path, key_args,
            "--history", signed_v1, "--retire", "example.pureaural-peq-direct@1.0.0",
            "--sequence", "2",
        )
        self.assertNotEqual(unretired_fail.returncode, 0)
        self.assertIn(b"retired", unretired_fail.stdout)
        self.assertFalse(signed_v2.exists())

        # Re-adding pilot@1.0.0 with modified bytes (build + sign-published) or unchanged bytes while retired.
        self.write_source_toml([
            ("plugins/pilot", "0.1.0"),
            ("plugins/synthetic", "0.1.0"),
            ("plugins/pureaural", "0.2.0"),
        ])
        reactivated_commit = self.commit()
        reactivated_out = self.workspace / "reactivated-retired"
        reactivated_fail = build_url(
            reactivated_commit, reactivated_out, "--history", published_v1,
            "--retire", "example.pureaural-peq-direct@1.0.0",
            "--candidate-id", "nicehck.pureaural", *key_args,
        )
        self.assertNotEqual(reactivated_fail.returncode, 0)
        self.assertIn(b"an active source row cannot also be retired", reactivated_fail.stdout)
        self.assertFalse(reactivated_out.exists())

        self.write_plugin_dir(
            "plugins/pilot",
            PILOT_MANIFEST,
            PILOT_SCRIPT + "\n-- mutated\n",
            PILOT_FIXTURE,
        )
        mutated_pilot_commit = self.commit()
        mutated_pilot_out = self.workspace / "mutated-pilot-build"
        mutated_build_fail = build_url(
            mutated_pilot_commit, mutated_pilot_out, "--history", published_v1,
            "--candidate-id", "nicehck.pureaural", *key_args,
        )
        self.assertNotEqual(mutated_build_fail.returncode, 0)
        self.assertIn(b"versions are immutable", mutated_build_fail.stdout)
        self.assertFalse(mutated_pilot_out.exists())

        crafted_mutated_tree = self.workspace / "c1"
        self.write_source_toml([("plugins/pilot", "0.1.0")])
        crafted_commit = self.commit()
        self.assert_ok(build_url(crafted_commit, crafted_mutated_tree))
        mutated_sign_fail = self.sign_published_cmd(
            crafted_mutated_tree, signed_v2, index_url, key_id, key_path, key_args,
            "--history", signed_v1, "--sequence", "2",
        )
        self.assertNotEqual(mutated_sign_fail.returncode, 0)
        self.assertIn(b"immutable", mutated_sign_fail.stdout)
        self.assertFalse(signed_v2.exists())

        # Restore clean pilot files for later version test.
        self.write_plugin_dir("plugins/pilot", PILOT_MANIFEST, PILOT_SCRIPT, PILOT_FIXTURE)
        self.write_source_toml([
            ("plugins/synthetic", "0.1.0"),
            ("plugins/pureaural", "0.2.0"),
        ])
        self.commit()

        # Sign Batch 2 cleanly.
        self.assert_ok(self.sign_published_cmd(
            tree2, signed_v2, index_url, key_id, key_path, key_args,
            "--history", signed_v1, "--retire", "example.pureaural-peq-direct@1.0.0",
            "--sequence", "2",
        ))
        published_v2 = self.workspace / "p2"
        shutil.copytree(tree2 / "artifacts", published_v2 / "artifacts")
        shutil.copyfile(signed_v2, published_v2 / "index.json")

        v2_stamp = json.loads(self.assert_ok(self.verify_index_cli(signed_v2, index_url, *key_args)))
        self.assertEqual(v2_stamp["sequence"], 2)
        signed_v2_plugins = json.loads(signed_v2.read_bytes())["payload"]["plugins"]
        self.assertEqual(
            [(e["plugin_id"], e["version"]) for e in signed_v2_plugins],
            [("example.synthetic-release", "1.0.0"), ("nicehck.pureaural", "1.1.0")],
        )
        self.assertEqual(
            next(e for e in signed_v2_plugins if e["plugin_id"] == "nicehck.pureaural")["min_rigpanel_version"],
            "0.2.0",
        )

        # Historical signed index and historical pilot bytes remain intact and retrievable over HTTPS.
        v1_stamp = json.loads(self.assert_ok(self.verify_index_cli(signed_v1, index_url, *key_args)))
        self.assertEqual(v1_stamp["sequence"], 1)
        tls_client = ssl.create_default_context(cafile=str(cert))
        conn = http.client.HTTPSConnection("127.0.0.1", origin.server_port, timeout=8, context=tls_client)
        try:
            conn.request("GET", pilot_http_path, headers={"Accept-Encoding": "identity"})
            with conn.getresponse() as resp:
                self.assertEqual(resp.status, 200)
                fetched_pilot = resp.read()
        finally:
            conn.close()
        self.assertEqual(fetched_pilot, pilot_bytes)
        self.assertEqual(hashlib.sha256(fetched_pilot).hexdigest(), pilot_sha256)

        # Batch 3 (Seq 3): bump companion version; retired pilot@1.0.0 stays excluded, other entries preserved.
        (self.repository / "plugins/synthetic/manifest.toml").write_text(
            MANIFEST.replace('version = "1.0.0"', 'version = "1.1.0"'),
            encoding="utf-8",
        )
        commit3 = self.commit()
        tree3 = self.workspace / "t3"
        self.assert_ok(build_url(
            commit3, tree3, "--history", published_v1, "--history", published_v2,
            "--retire", "example.pureaural-peq-direct@1.0.0",
            "--candidate-id", "nicehck.pureaural", *key_args,
        ))
        self.assert_ok(verify_url(tree3))
        tree3_plugins = json.loads((tree3 / "index.json").read_bytes())["payload"]["plugins"]
        self.assertEqual(
            [(e["plugin_id"], e["version"]) for e in tree3_plugins],
            [
                ("example.synthetic-release", "1.0.0"),
                ("example.synthetic-release", "1.1.0"),
                ("nicehck.pureaural", "1.1.0"),
            ],
        )
        deploy_tree_artifacts(tree3)

        signed_v3 = self.workspace / "signed-v3.json"
        for bad_seq in ("2", "1"):
            failed = self.sign_published_cmd(
                tree3, signed_v3, index_url, key_id, key_path, key_args,
                "--history", signed_v1, "--history", signed_v2,
                "--retire", "example.pureaural-peq-direct@1.0.0", "--sequence", bad_seq,
            )
            self.assertNotEqual(failed.returncode, 0)
            self.assertFalse(signed_v3.exists())

        # Mutating nicehck.pureaural@1.1.0 bytes without bumping version is rejected.
        self.write_plugin_dir(
            "plugins/pureaural",
            OFFICIAL_PUREAURAL_MANIFEST,
            OFFICIAL_PUREAURAL_SCRIPT + "\n-- mutated\n",
            OFFICIAL_PUREAURAL_FIXTURE,
        )
        mutated_pureaural_commit = self.commit()
        mutated_pureaural_out = self.workspace / "mutated-pureaural"
        mutated_pa_fail = build_url(
            mutated_pureaural_commit, mutated_pureaural_out,
            "--history", published_v1, "--history", published_v2,
            "--retire", "example.pureaural-peq-direct@1.0.0",
            "--candidate-id", "nicehck.pureaural", *key_args,
        )
        self.assertNotEqual(mutated_pa_fail.returncode, 0)
        self.assertIn(b"versions are immutable", mutated_pa_fail.stdout)
        self.assertFalse(mutated_pureaural_out.exists())
        self.write_plugin_dir(
            "plugins/pureaural",
            OFFICIAL_PUREAURAL_MANIFEST,
            OFFICIAL_PUREAURAL_SCRIPT,
            OFFICIAL_PUREAURAL_FIXTURE,
        )
        self.commit()

        self.assert_ok(self.sign_published_cmd(
            tree3, signed_v3, index_url, key_id, key_path, key_args,
            "--history", signed_v1, "--history", signed_v2,
            "--retire", "example.pureaural-peq-direct@1.0.0", "--sequence", "3",
        ))
        v3_stamp = json.loads(self.assert_ok(self.verify_index_cli(signed_v3, index_url, *key_args)))
        self.assertEqual(v3_stamp["sequence"], 3)
        signed_v3_plugins = json.loads(signed_v3.read_bytes())["payload"]["plugins"]
        self.assertEqual(
            [(e["plugin_id"], e["version"]) for e in signed_v3_plugins],
            [
                ("example.synthetic-release", "1.0.0"),
                ("example.synthetic-release", "1.1.0"),
                ("nicehck.pureaural", "1.1.0"),
            ],
        )

        # Exact retirement check: retiring example.pureaural-peq-direct@1.0.0 does NOT exclude @1.0.1.
        self.write_plugin_dir(
            "plugins/pilot",
            PILOT_MANIFEST.replace('version = "1.0.0"', 'version = "1.0.1"'),
            PILOT_SCRIPT,
            PILOT_FIXTURE,
        )
        self.write_source_toml([
            ("plugins/pilot", "0.1.0"),
            ("plugins/synthetic", "0.1.0"),
            ("plugins/pureaural", "0.2.0"),
        ])
        commit4 = self.commit()
        tree4 = self.workspace / "t4"
        self.assert_ok(build_url(
            commit4, tree4, "--history", published_v1, "--history", published_v2,
            "--retire", "example.pureaural-peq-direct@1.0.0",
            "--candidate-id", "nicehck.pureaural", *key_args,
        ))
        tree4_plugins = json.loads((tree4 / "index.json").read_bytes())["payload"]["plugins"]
        self.assertEqual(
            [(e["plugin_id"], e["version"]) for e in tree4_plugins],
            [
                ("example.pureaural-peq-direct", "1.0.1"),
                ("example.synthetic-release", "1.0.0"),
                ("example.synthetic-release", "1.1.0"),
                ("nicehck.pureaural", "1.1.0"),
            ],
        )

        # Re-verify historical signed indices and exact retired pilot bytes over HTTPS.
        self.assert_ok(self.verify_index_cli(signed_v1, index_url, *key_args))
        self.assert_ok(self.verify_index_cli(signed_v2, index_url, *key_args))
        conn = http.client.HTTPSConnection("127.0.0.1", origin.server_port, timeout=8, context=tls_client)
        try:
            conn.request("GET", pilot_http_path, headers={"Accept-Encoding": "identity"})
            with conn.getresponse() as resp:
                self.assertEqual(resp.status, 200)
                self.assertEqual(resp.read(), pilot_bytes)
        finally:
            conn.close()
        self.assertFalse((self.workspace / "userdata" / "RigPanel").exists())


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
