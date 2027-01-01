#!/usr/bin/env python3
"""Verify RigPanel installer staging inputs, signed plugin snapshots, and upgrade policy."""

from __future__ import annotations

import argparse
import base64
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import re
import shutil
import stat
import struct
import subprocess
import sys
import tempfile
from urllib.parse import urlsplit
import zipfile


MAX_INDEX_BYTES = 512 * 1024
MAX_INDEX_ENTRIES = 512
MAX_PACKAGE_BYTES = 4 * 1024 * 1024
MAX_MANIFEST_BYTES = 64 * 1024
MAX_ZIP_ENTRIES = 128
MAX_SEQUENCE = (1 << 53) - 1
MAX_ENTRY_URL_BYTES = 2048
MAX_RELEASE_KEYS = 16
MAX_RELEASE_KEYSET_BYTES = 8 * 1024
MAX_PLUGIN_ID_BYTES = 80
MAX_JSON_DEPTH = 64

OFFICIAL_INDEX_URL = "https://izrino.github.io/RigPanel-Plugins/index.json"
SIGNATURE_DOMAIN = b"RigPanel official index v1\0"
OWNED_MARKER_NAME = "rigpanel-owned.txt"
OWNED_MARKER_BYTES = b"RigPanel plugin snapshot v1"
ED25519_SPKI_PREFIX = bytes.fromhex("302a300506032b6570032100")
ED25519_L = (1 << 252) + 27742317777372353535851937790883648493

# Exact retired pilot version documented in docs/plugin-source-publishing.md
# and scripts/test-plugin-source.py.
DEFAULT_RETIRED_ENTRIES = frozenset({"example.pureaural-peq-direct@1.0.0"})

REQUIRED_STAGE_BINARIES = (
    "rigpanel-desktop.exe",
    "rigpanel-worker.exe",
    "rigpanel-cli.exe",
)
REQUIRED_NOTICES_FILE = "THIRD_PARTY_NOTICES.md"
REQUIRED_LICENSE_FILE = "LICENSE"
FORBIDDEN_STAGE_FILENAMES = frozenset({"rigpanel-worker-fixture.exe"})
FORBIDDEN_STAGE_SUFFIXES = (".pdb",)
DEFAULT_ISS_DEFINES = {"AppVersion": "0.2.0", "StageDir": "stage"}
CHECKSUMS_NAME = "SHA256SUMS.txt"

FILE_ATTRIBUTE_REPARSE_POINT = 0x0400

LOWER_HEX_64 = re.compile(r"[0-9a-f]{64}\Z")
LOWER_HEX_128 = re.compile(r"[0-9a-f]{128}\Z")
HEX_40 = re.compile(r"[0-9a-fA-F]{40}\Z")
PLUGIN_ID_RE = re.compile(r"[a-z0-9][a-z0-9._-]*\Z")
RESERVED_WIN_STEMS = frozenset({"con", "prn", "aux", "nul", "conin$", "conout$"})
VERIFICATION_STATUSES = frozenset({"source_declared", "offline_checked", "hardware_validated"})
PACKAGE_FORMATS = frozenset({".rgp", ".rgp.luau"})
DEVICE_CATEGORIES = frozenset(
    {"headset", "headphones", "earbuds", "dac_amp", "microphone", "keyboard", "mouse", "other"}
)
ALLOWED_ENTRY_KEYS = frozenset(
    {
        "plugin_id",
        "version",
        "device",
        "short_name",
        "category",
        "match",
        "format",
        "download_url",
        "size_bytes",
        "content_sha256",
        "raw_sha256",
        "schema_version",
        "min_rigpanel_version",
        "verification_status",
        "evidence_url",
    }
)
ALLOWED_CHECKSUM_LINE = re.compile(r"([0-9a-f]{64})  (.+)\Z")


class VerificationError(ValueError):
    """Concise, secret-free gate failure."""


def is_reparse_or_symlink(st: os.stat_result) -> bool:
    if stat.S_ISLNK(st.st_mode):
        return True
    attrs = getattr(st, "st_file_attributes", 0)
    return bool(attrs & FILE_ATTRIBUTE_REPARSE_POINT)


def lstat_safe(path: Path) -> os.stat_result:
    try:
        st = os.lstat(path)
    except OSError as exc:
        raise VerificationError(f"missing or unreadable path: {path.name}") from exc
    if is_reparse_or_symlink(st):
        raise VerificationError(f"symlink or reparse point rejected: {path.name}")
    return st


def ensure_plain_dir(path: Path) -> None:
    st = lstat_safe(path)
    if not stat.S_ISDIR(st.st_mode):
        raise VerificationError(f"expected plain directory: {path.name}")


def ensure_plain_file(path: Path, *, max_bytes: int | None = None, nonempty: bool = False) -> os.stat_result:
    st = lstat_safe(path)
    if not stat.S_ISREG(st.st_mode):
        raise VerificationError(f"expected regular file: {path.name}")
    if nonempty and st.st_size <= 0:
        raise VerificationError(f"file must not be empty: {path.name}")
    if max_bytes is not None and st.st_size > max_bytes:
        raise VerificationError(f"file exceeds {max_bytes} byte limit: {path.name}")
    return st


def read_bounded_plain_file(path: Path, max_bytes: int) -> bytes:
    ensure_plain_file(path, max_bytes=max_bytes)
    with path.open("rb") as handle:
        data = handle.read(max_bytes + 1)
    if len(data) > max_bytes:
        raise VerificationError(f"file exceeds {max_bytes} byte limit: {path.name}")
    return data


def is_windows_reserved_stem(name: str) -> bool:
    stem = name.split(".", 1)[0].rstrip(" ").lower()
    if stem in RESERVED_WIN_STEMS:
        return True
    for prefix in ("com", "lpt"):
        if stem.startswith(prefix) and stem[len(prefix):] in {
            "0", "1", "2", "3", "4", "5", "6", "7", "8", "9", "\u00b9", "\u00b2", "\u00b3"
        }:
            return True
    return False


def valid_text(value: object) -> bool:
    return (
        isinstance(value, str)
        and bool(value.strip())
        and len(value.encode("utf-8")) <= 128
        and not any(ord(ch) < 32 or ord(ch) == 127 for ch in value)
    )


def valid_plugin_id(plugin_id: object) -> bool:
    if not isinstance(plugin_id, str):
        return False
    if (
        not plugin_id
        or len(plugin_id.encode("utf-8")) > MAX_PLUGIN_ID_BYTES
        or plugin_id.startswith(".")
        or plugin_id.endswith(".")
        or not PLUGIN_ID_RE.fullmatch(plugin_id)
        or ".." in plugin_id
    ):
        return False
    return not is_windows_reserved_stem(plugin_id)


def parse_version(raw: object) -> tuple[int, int, int]:
    if not isinstance(raw, str):
        raise VerificationError("version must be a MAJOR.MINOR.PATCH string")
    parts = raw.split(".")
    if len(parts) != 3:
        raise VerificationError("version must be MAJOR.MINOR.PATCH")
    nums: list[int] = []
    for part in parts:
        if not part or (len(part) > 1 and part.startswith("0")) or not part.isascii() or not part.isdigit():
            raise VerificationError("version contains invalid numeric component")
        nums.append(int(part))
    return (nums[0], nums[1], nums[2])


def reject_duplicate_keys(pairs: list[tuple[str, object]]) -> dict[str, object]:
    obj: dict[str, object] = {}
    for key, value in pairs:
        if key in obj:
            raise VerificationError("duplicate JSON object key")
        obj[key] = value
    return obj


def reject_json_constant(token: str) -> None:
    raise VerificationError(f"invalid JSON constant: {token}")


def strict_json_loads(raw_bytes: bytes) -> object:
    if raw_bytes.startswith(b"\xef\xbb\xbf"):
        raise VerificationError("UTF-8 BOM is not allowed in JSON")
    try:
        text = raw_bytes.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise VerificationError("JSON is not valid UTF-8") from exc
    try:
        return json.loads(
            text,
            object_pairs_hook=reject_duplicate_keys,
            parse_constant=reject_json_constant,
        )
    except json.JSONDecodeError as exc:
        raise VerificationError("invalid JSON syntax") from exc


def extract_envelope_and_raw_payload(raw_bytes: bytes) -> tuple[bytes, dict[str, object]]:
    """Extract the exact raw payload bytes without re-serializing JSON."""
    if len(raw_bytes) > MAX_INDEX_BYTES:
        raise VerificationError("index.json exceeds 512 KiB limit")
    if raw_bytes.startswith(b"\xef\xbb\xbf"):
        raise VerificationError("index.json must not start with UTF-8 BOM")
    try:
        text = raw_bytes.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise VerificationError("index.json is not valid UTF-8") from exc

    length = len(text)
    ws = " \t\r\n"

    def skip_ws(idx: int) -> int:
        while idx < length and text[idx] in ws:
            idx += 1
        return idx

    def parse_string(idx: int) -> tuple[str, int]:
        if idx >= length or text[idx] != '"':
            raise VerificationError("expected JSON string")
        start = idx
        idx += 1
        while idx < length:
            ch = text[idx]
            code = ord(ch)
            if code < 0x20:
                raise VerificationError("unescaped control character in JSON string")
            if ch == "\\":
                idx += 1
                if idx >= length:
                    raise VerificationError("unterminated JSON escape")
                esc = text[idx]
                if esc in '"\\/bfnrt':
                    idx += 1
                elif esc == "u":
                    hex_part = text[idx + 1 : idx + 5]
                    if len(hex_part) != 4 or not all(c in "0123456789abcdefABCDEF" for c in hex_part):
                        raise VerificationError("invalid JSON unicode escape")
                    idx += 5
                else:
                    raise VerificationError("invalid JSON escape sequence")
            elif ch == '"':
                idx += 1
                return json.loads(text[start:idx]), idx
            else:
                idx += 1
        raise VerificationError("unterminated JSON string")

    def skip_number(idx: int) -> int:
        if idx < length and text[idx] == "-":
            idx += 1
        if idx >= length:
            raise VerificationError("invalid JSON number")
        if text[idx] == "0":
            idx += 1
        elif "1" <= text[idx] <= "9":
            while idx < length and "0" <= text[idx] <= "9":
                idx += 1
        else:
            raise VerificationError("invalid JSON number")
        if idx < length and text[idx] == ".":
            idx += 1
            if idx >= length or not ("0" <= text[idx] <= "9"):
                raise VerificationError("invalid JSON fraction")
            while idx < length and "0" <= text[idx] <= "9":
                idx += 1
        if idx < length and text[idx] in "eE":
            idx += 1
            if idx < length and text[idx] in "+-":
                idx += 1
            if idx >= length or not ("0" <= text[idx] <= "9"):
                raise VerificationError("invalid JSON exponent")
            while idx < length and "0" <= text[idx] <= "9":
                idx += 1
        return idx

    def skip_value(idx: int, depth: int) -> int:
        if depth > MAX_JSON_DEPTH:
            raise VerificationError("index.json nesting depth exceeds limit")
        idx = skip_ws(idx)
        if idx >= length:
            raise VerificationError("unexpected end of JSON")
        ch = text[idx]
        if ch == '"':
            _, idx = parse_string(idx)
            return idx
        if ch == "{":
            idx = skip_ws(idx + 1)
            if idx < length and text[idx] == "}":
                return idx + 1
            seen: set[str] = set()
            while True:
                idx = skip_ws(idx)
                key, idx = parse_string(idx)
                if key in seen:
                    raise VerificationError("duplicate JSON object key")
                seen.add(key)
                idx = skip_ws(idx)
                if idx >= length or text[idx] != ":":
                    raise VerificationError("expected ':' in JSON object")
                idx = skip_value(idx + 1, depth + 1)
                idx = skip_ws(idx)
                if idx >= length:
                    raise VerificationError("unterminated JSON object")
                if text[idx] == "}":
                    return idx + 1
                if text[idx] != ",":
                    raise VerificationError("expected ',' or '}' in JSON object")
                idx += 1
        if ch == "[":
            idx = skip_ws(idx + 1)
            if idx < length and text[idx] == "]":
                return idx + 1
            while True:
                idx = skip_value(idx, depth + 1)
                idx = skip_ws(idx)
                if idx >= length:
                    raise VerificationError("unterminated JSON array")
                if text[idx] == "]":
                    return idx + 1
                if text[idx] != ",":
                    raise VerificationError("expected ',' or ']' in JSON array")
                idx += 1
        if ch == "-" or ("0" <= ch <= "9"):
            return skip_number(idx)
        for literal in ("true", "false", "null"):
            if text.startswith(literal, idx):
                return idx + len(literal)
        raise VerificationError("invalid JSON value")

    pos = skip_ws(0)
    if pos >= length or text[pos] != "{":
        raise VerificationError("index.json root must be a JSON object")
    pos = skip_ws(pos + 1)
    spans: dict[str, tuple[int, int]] = {}
    if pos < length and text[pos] == "}":
        raise VerificationError("index.json envelope missing payload")
    while True:
        pos = skip_ws(pos)
        key, pos = parse_string(pos)
        if key in spans:
            raise VerificationError("duplicate key in index.json envelope")
        if key not in {"payload", "signature"}:
            raise VerificationError("unknown key in index.json envelope")
        pos = skip_ws(pos)
        if pos >= length or text[pos] != ":":
            raise VerificationError("expected ':' in index.json envelope")
        val_start = skip_ws(pos + 1)
        val_end = skip_value(val_start, 1)
        spans[key] = (val_start, val_end)
        pos = skip_ws(val_end)
        if pos >= length:
            raise VerificationError("unterminated index.json envelope")
        if text[pos] == "}":
            pos = skip_ws(pos + 1)
            break
        if text[pos] != ",":
            raise VerificationError("expected ',' or '}' in index.json envelope")
        pos += 1
    if pos != length:
        raise VerificationError("trailing bytes after index.json envelope")
    if "payload" not in spans:
        raise VerificationError("index.json envelope missing payload")

    envelope = strict_json_loads(raw_bytes)
    if not isinstance(envelope, dict):
        raise VerificationError("index.json root must be a JSON object")
    payload_start, payload_end = spans["payload"]
    return text[payload_start:payload_end].encode("utf-8"), envelope


def parse_keyset_json(raw_json: str) -> dict[str, str]:
    raw_bytes = raw_json.encode("utf-8")
    if len(raw_bytes) > MAX_RELEASE_KEYSET_BYTES:
        raise VerificationError("trusted keyset exceeds 8 KiB limit")
    parsed = strict_json_loads(raw_bytes)
    if not isinstance(parsed, list) or len(parsed) > MAX_RELEASE_KEYS:
        raise VerificationError("trusted keyset must be a JSON array of up to 16 keys")
    keys: dict[str, str] = {}
    for item in parsed:
        if not isinstance(item, dict) or set(item) != {"key_id", "public_key"}:
            raise VerificationError("trusted key entry must contain only key_id and public_key")
        key_id = item["key_id"]
        pub_hex = item["public_key"]
        if not valid_text(key_id) or not isinstance(pub_hex, str) or not LOWER_HEX_64.fullmatch(pub_hex):
            raise VerificationError("trusted key entry has invalid key_id or public_key")
        assert isinstance(key_id, str)
        if key_id in keys:
            raise VerificationError("duplicate key_id in trusted keyset")
        keys[key_id] = pub_hex
    return keys


def load_trusted_keys(
    verify_keys: list[list[str]],
    keys_json: str | None,
    keys_file: Path | None,
) -> dict[str, str]:
    keys: dict[str, str] = {}
    explicit = bool(verify_keys or keys_json is not None or keys_file is not None)
    if keys_json is not None:
        keys.update(parse_keyset_json(keys_json))
    if keys_file is not None:
        raw = read_bounded_plain_file(keys_file, MAX_RELEASE_KEYSET_BYTES)
        try:
            text = raw.decode("utf-8")
        except UnicodeDecodeError as exc:
            raise VerificationError("keys file must be valid UTF-8") from exc
        for key_id, pub_hex in parse_keyset_json(text).items():
            if key_id in keys:
                raise VerificationError("duplicate key_id across trusted key sources")
            keys[key_id] = pub_hex
    for key_id, pub_hex in verify_keys:
        if not valid_text(key_id) or not LOWER_HEX_64.fullmatch(pub_hex):
            raise VerificationError("--verify-key requires valid key_id and 64 lowercase hex public key")
        if key_id in keys:
            raise VerificationError("duplicate key_id across trusted key sources")
        keys[key_id] = pub_hex
    if not explicit:
        env_keys = os.environ.get("RIGPANEL_OFFICIAL_INDEX_KEYS", "")
        if env_keys.strip():
            keys.update(parse_keyset_json(env_keys))
    if not keys:
        raise VerificationError("no trusted Ed25519 verification keys configured")
    return keys


def find_openssl() -> str:
    found = shutil.which("openssl")
    if found:
        return found
    git = shutil.which("git")
    if git:
        result = subprocess.run([git, "--exec-path"], check=False, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
        if result.returncode == 0:
            git_exec = Path(result.stdout.decode("utf-8", errors="replace").strip())
            if len(git_exec.parents) >= 2:
                candidate = git_exec.parents[1] / "bin" / "openssl.exe"
                if candidate.is_file():
                    return str(candidate)
    raise VerificationError("openssl executable not found and --cli was not supplied")


def verify_ed25519_openssl(message: bytes, sig_bytes: bytes, pub_hex: str) -> None:
    openssl = find_openssl()
    spki_der = ED25519_SPKI_PREFIX + bytes.fromhex(pub_hex)
    b64 = base64.encodebytes(spki_der).decode("ascii")
    pem = f"-----BEGIN PUBLIC KEY-----\n{b64}-----END PUBLIC KEY-----\n".encode("ascii")
    with tempfile.TemporaryDirectory(prefix="rp-ed25519-") as tmp:
        scratch = Path(tmp)
        pub_path = scratch / "pub.pem"
        msg_path = scratch / "msg.bin"
        sig_path = scratch / "sig.bin"
        pub_path.write_bytes(pem)
        msg_path.write_bytes(message)
        sig_path.write_bytes(sig_bytes)
        result = subprocess.run(
            [
                openssl,
                "pkeyutl",
                "-verify",
                "-pubin",
                "-inkey",
                str(pub_path),
                "-rawin",
                "-in",
                str(msg_path),
                "-sigfile",
                str(sig_path),
            ],
            check=False,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
        )
    if result.returncode != 0:
        raise VerificationError("Ed25519 signature verification failed")


def verify_ed25519_cli(
    cli: Path,
    index_path: Path,
    index_url: str,
    key_id: str,
    pub_hex: str,
    expected_sequence: int,
    expected_msg_sha256: str,
) -> None:
    result = subprocess.run(
        [
            str(cli),
            "plugin",
            "source",
            "verify-index",
            str(index_path),
            index_url,
            "--verify-key",
            key_id,
            pub_hex,
        ],
        check=False,
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
    )
    if result.returncode != 0:
        raise VerificationError("CLI Ed25519 index verification failed")
    stamp = strict_json_loads(result.stdout.strip())
    if (
        not isinstance(stamp, dict)
        or stamp.get("sequence") != expected_sequence
        or stamp.get("message_sha256") != expected_msg_sha256
    ):
        raise VerificationError("CLI verified stamp does not match index payload")


def is_strict_int(value: object) -> bool:
    return type(value) is int


def strict_https_valid(raw: str) -> bool:
    if any(ord(ch) < 32 or ord(ch) == 127 or ch in "\\ #" for ch in raw):
        return False
    parts = raw.split("%")
    for escaped in parts[1:]:
        if len(escaped) < 2 or not all(c in "0123456789abcdefABCDEF" for c in escaped[:2]):
            return False
    if "://" not in raw:
        return False
    scheme, tail = raw.split("://", 1)
    authority = tail.split("/", 1)[0].split("?", 1)[0]
    if scheme.lower() != "https" or not authority or "@" in authority:
        return False
    parsed = urlsplit(raw)
    return (
        parsed.scheme == "https"
        and bool(parsed.hostname)
        and parsed.username is None
        and parsed.password is None
        and not parsed.fragment
    )


def decode_safe_segment(encoded: str) -> str:
    out = bytearray()
    idx = 0
    raw = encoded.encode("utf-8")
    while idx < len(raw):
        b = raw[idx]
        if b == ord("%"):
            if idx + 2 >= len(raw):
                raise VerificationError("invalid percent encoding in artifact path")
            hex_pair = raw[idx + 1 : idx + 3]
            if not all(c in b"0123456789abcdefABCDEF" for c in hex_pair):
                raise VerificationError("invalid percent escape in artifact path")
            out.append(int(hex_pair, 16))
            idx += 3
        else:
            out.append(b)
            idx += 1
    try:
        segment = out.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise VerificationError("non-UTF-8 artifact path segment") from exc
    if segment in {"", ".", ".."} or any(
        ord(ch) < 32 or ord(ch) == 127 or ch in '/\\%:?#*"<>|' for ch in segment
    ):
        raise VerificationError("unsafe artifact path segment")
    return segment


def safe_package_filename(name: str, fmt: str) -> bool:
    if not name.endswith(fmt):
        return False
    stem = name[: -len(fmt)]
    return bool(stem) and not is_windows_reserved_stem(stem)


def resolve_local_artifact_path(entry: dict[str, object]) -> PurePosixPath:
    raw_url = entry["download_url"]
    raw_sha = entry["raw_sha256"]
    fmt = entry["format"]
    plugin_id = entry["plugin_id"]
    assert isinstance(raw_url, str) and isinstance(raw_sha, str) and isinstance(fmt, str) and isinstance(plugin_id, str)
    if len(raw_url) > MAX_ENTRY_URL_BYTES or any(
        ord(ch) < 32 or ord(ch) == 127 or ch in "\\ #" for ch in raw_url
    ):
        raise VerificationError("invalid download_url in index entry")
    if "://" in raw_url:
        if not strict_https_valid(raw_url):
            raise VerificationError("invalid HTTPS artifact URL")
        tail = raw_url.split("://", 1)[1].split("?", 1)[0]
        if "/" not in tail:
            raise VerificationError("artifact URL missing path")
        segments = tail.split("/", 1)[1].split("/")
        decoded = [decode_safe_segment(seg) for seg in segments]
        if not safe_package_filename(decoded[-1], fmt):
            raise VerificationError("artifact URL filename does not match format")
        host = (urlsplit(raw_url).hostname or "").rstrip(".").lower()
        if host in {"codeload.github.com", "api.github.com", "release-assets.githubusercontent.com"}:
            raise VerificationError("disallowed artifact host")
        if host == "raw.githubusercontent.com":
            if urlsplit(raw_url).port is not None or len(segments) < 4 or not HEX_40.fullmatch(segments[2]):
                raise VerificationError("unpinned raw.githubusercontent.com artifact URL")
        elif host == "github.com":
            if (
                urlsplit(raw_url).port is not None
                or len(segments) != 6
                or segments[2] != "releases"
                or segments[3] != "download"
                or decoded[4].lower() in {"latest", "head"}
            ):
                raise VerificationError("unpinned github.com release artifact URL")
        else:
            if len(segments) < 4 or segments[-4] != "artifacts" or not HEX_40.fullmatch(segments[-3]) or segments[-2] != raw_sha:
                raise VerificationError("artifact URL missing immutable commit/sha256 tail")
        return PurePosixPath("artifacts") / "by-sha256" / raw_sha / f"{plugin_id}{fmt}"

    if "?" in raw_url or raw_url.startswith("/"):
        raise VerificationError("relative artifact path must not contain query or leading slash")
    segments = raw_url.split("/")
    if len(segments) != 4 or segments[0] != "artifacts" or not HEX_40.fullmatch(segments[1]) or segments[2] != raw_sha:
        raise VerificationError("relative artifact path must be artifacts/<commit>/<raw_sha256>/<file>")
    filename = decode_safe_segment(segments[3])
    if not safe_package_filename(filename, fmt):
        raise VerificationError("relative artifact filename does not match format")
    return PurePosixPath("artifacts") / segments[1] / raw_sha / filename


def validate_index_entry(raw_entry: object) -> tuple[dict[str, object], PurePosixPath]:
    if not isinstance(raw_entry, dict):
        raise VerificationError("index plugin entry must be a JSON object")
    if set(raw_entry) - ALLOWED_ENTRY_KEYS:
        raise VerificationError("unknown field in index plugin entry")
    required = ALLOWED_ENTRY_KEYS - {"evidence_url"}
    if not required <= set(raw_entry):
        raise VerificationError("missing required field in index plugin entry")
    if not valid_plugin_id(raw_entry["plugin_id"]):
        raise VerificationError("invalid plugin_id in index entry")
    parse_version(raw_entry["version"])
    parse_version(raw_entry["min_rigpanel_version"])
    if not valid_text(raw_entry["device"]) or not valid_text(raw_entry["short_name"]):
        raise VerificationError("invalid device or short_name in index entry")
    if raw_entry["category"] not in DEVICE_CATEGORIES:
        raise VerificationError("invalid device category in index entry")
    match = raw_entry["match"]
    if not isinstance(match, dict) or set(match) != {"vid", "pid", "connection"}:
        raise VerificationError("invalid match object in index entry")
    if not is_strict_int(match["vid"]) or not is_strict_int(match["pid"]):
        raise VerificationError("match vid/pid must be integers")
    if not (1 <= match["vid"] <= 0xFFFF and 0 <= match["pid"] <= 0xFFFF):
        raise VerificationError("match vid/pid out of range")
    if not isinstance(match["connection"], str) or not match["connection"]:
        raise VerificationError("match connection must be a non-empty string")
    fmt = raw_entry["format"]
    if fmt not in PACKAGE_FORMATS:
        raise VerificationError("unsupported package format in index entry")
    size_bytes = raw_entry["size_bytes"]
    if not is_strict_int(size_bytes) or not (1 <= size_bytes <= MAX_PACKAGE_BYTES):
        raise VerificationError("invalid size_bytes in index entry")
    schema_version = raw_entry["schema_version"]
    if not is_strict_int(schema_version) or not (1 <= schema_version <= 65535):
        raise VerificationError("invalid schema_version in index entry")
    for digest_key in ("raw_sha256", "content_sha256"):
        val = raw_entry[digest_key]
        if not isinstance(val, str) or not LOWER_HEX_64.fullmatch(val):
            raise VerificationError(f"invalid {digest_key} in index entry")
    status = raw_entry["verification_status"]
    if status not in VERIFICATION_STATUSES:
        raise VerificationError("invalid verification_status in index entry")
    evidence = raw_entry.get("evidence_url")
    if "evidence_url" in raw_entry and (not isinstance(evidence, str) or not strict_https_valid(evidence) or len(evidence) > MAX_ENTRY_URL_BYTES):
        raise VerificationError("invalid evidence_url in index entry")
    if status == "hardware_validated" and evidence is None:
        raise VerificationError("hardware_validated entry requires evidence_url")
    rel_path = resolve_local_artifact_path(raw_entry)
    return raw_entry, rel_path


def _hash_field(hasher: "hashlib._Hash", data: bytes) -> None:
    hasher.update(struct.pack("<Q", len(data)))
    hasher.update(data)


def _safe_zip_component(part: str) -> bool:
    if (
        not part
        or part != part.strip()
        or part.startswith(".")
        or part.endswith(".")
        or ".." in part
        or any(ord(ch) < 32 or ord(ch) == 127 or ch in '\\/:*?"<>|' for ch in part)
        or is_windows_reserved_stem(part)
    ):
        return False
    return True


def _safe_zip_resource_stem(stem: str) -> bool:
    return len(stem.encode("utf-8")) <= 192 and all(_safe_zip_component(p) for p in stem.split("/"))


def _safe_zip_entry_name(name: str) -> bool:
    if name in {"manifest.toml", "plugin.luau", "assets/", "presets/"}:
        return True
    for prefix, exts in (("assets/", ("png", "webp")), ("presets/", ("json",))):
        if name.startswith(prefix):
            rest = name[len(prefix):]
            if rest.endswith("/"):
                return _safe_zip_resource_stem(rest[:-1])
            if "." in rest:
                stem, ext = rest.rsplit(".", 1)
                return ext in exts and _safe_zip_resource_stem(stem)
            return False
    return False


def _validate_zip_extra(fields: bytes) -> None:
    offset = 0
    while offset < len(fields):
        if len(fields) - offset < 4:
            raise VerificationError("truncated ZIP extra field")
        kind, size = struct.unpack_from("<HH", fields, offset)
        if kind in (0x0001, 0x9901) or size > len(fields) - offset - 4:
            raise VerificationError("unsupported ZIP extra field (ZIP64/AES rejected)")
        offset += 4 + size


def _compute_zip_content_sha256(raw: bytes) -> str:
    if len(raw) < 22:
        raise VerificationError("invalid ZIP package")
    latest = len(raw) - 22
    first = max(0, latest - 65535)
    eocd = -1
    for idx in range(latest, first - 1, -1):
        if raw[idx : idx + 4] == b"PK\x05\x06":
            comment_len = struct.unpack_from("<H", raw, idx + 20)[0]
            cd_size, cd_start = struct.unpack_from("<II", raw, idx + 12)
            if comment_len == latest - idx and cd_size + cd_start == idx:
                eocd = idx
                break
    if eocd < 0:
        raise VerificationError("invalid ZIP end-of-central-directory record")
    disk, cd_disk, entries_disk, entries_total, _, cd_start = struct.unpack_from("<HHHHII", raw, eocd + 4)
    if disk != 0 or cd_disk != 0 or entries_disk != entries_total or entries_total > MAX_ZIP_ENTRIES:
        raise VerificationError("unsupported multi-disk or oversized ZIP package")

    cursor = cd_start
    seen: set[str] = set()
    ranges: list[tuple[int, int]] = []
    decoded_total = 0
    for _ in range(entries_total):
        if cursor + 46 > eocd or raw[cursor : cursor + 4] != b"PK\x01\x02":
            raise VerificationError("corrupt ZIP central directory")
        flags, method = struct.unpack_from("<HH", raw, cursor + 8)
        comp_size, uncomp_size = struct.unpack_from("<II", raw, cursor + 20)
        name_len, extra_len, comment_len, disk_start = struct.unpack_from("<HHHH", raw, cursor + 28)
        ext_attr, local_off = struct.unpack_from("<II", raw, cursor + 38)
        name_end = cursor + 46 + name_len
        entry_end = name_end + extra_len + comment_len
        if entry_end > eocd or disk_start != 0:
            raise VerificationError("invalid ZIP central directory entry bounds")
        _validate_zip_extra(raw[name_end : name_end + extra_len])
        try:
            name = raw[cursor + 46 : name_end].decode("utf-8")
        except UnicodeDecodeError as exc:
            raise VerificationError("non-UTF-8 ZIP entry name") from exc
        if not _safe_zip_entry_name(name) or name in seen:
            raise VerificationError("unsafe or duplicate ZIP entry")
        seen.add(name)
        unix_mode = (ext_attr >> 16) & 0o170000
        expected_mode = 0o040000 if name.endswith("/") else 0o100000
        if (unix_mode not in (0, expected_mode)) or (ext_attr & 0x0400) or ((ext_attr & 0x10) and not name.endswith("/")):
            raise VerificationError("symlink, reparse point, or invalid mode inside ZIP package")
        if uncomp_size > MAX_PACKAGE_BYTES - decoded_total or (name == "manifest.toml" and uncomp_size > MAX_MANIFEST_BYTES):
            raise VerificationError("ZIP package exceeds unpacked size limit")
        decoded_total += uncomp_size
        if (flags & ~(0b110 | (1 << 3) | (1 << 11))) != 0 or method not in (0, 8):
            raise VerificationError("unsupported ZIP flags or compression method")
        if local_off + 30 > cd_start or raw[local_off : local_off + 4] != b"PK\x03\x04":
            raise VerificationError("invalid ZIP local file header")
        l_flags, l_method = struct.unpack_from("<HH", raw, local_off + 6)
        l_name_len, l_extra_len = struct.unpack_from("<HH", raw, local_off + 26)
        l_name_end = local_off + 30 + l_name_len
        data_start = l_name_end + l_extra_len
        data_end = data_start + comp_size
        if data_end > cd_start or l_flags != flags or l_method != method:
            raise VerificationError("ZIP local header mismatch")
        if raw[local_off + 30 : l_name_end] != name.encode("utf-8"):
            raise VerificationError("ZIP local and central entry names differ")
        _validate_zip_extra(raw[l_name_end:data_start])
        ranges.append((local_off, data_end))
        cursor = entry_end
    ranges.sort()
    if cursor != eocd or (ranges and ranges[0][0] != 0) or any(ranges[i][1] > ranges[i + 1][0] for i in range(len(ranges) - 1)):
        raise VerificationError("ZIP contains overlapping or unexpected gaps")

    # Strip trailing comment bytes for zipfile parsing, matching loader.rs.
    archive_bytes = raw if eocd + 22 == len(raw) else raw[: eocd + 20] + b"\x00\x00"
    import io

    with zipfile.ZipFile(io.BytesIO(archive_bytes), "r") as zf:
        infos = zf.infolist()
        if len(infos) != entries_total:
            raise VerificationError("ZIP entry count mismatch")
        manifest_bytes: bytes | None = None
        source_bytes: bytes | None = None
        assets: list[tuple[str, bytes]] = []
        for info in infos:
            data = zf.read(info)
            if len(data) != info.file_size:
                raise VerificationError("ZIP entry length mismatch")
            if info.filename.endswith("/"):
                if data:
                    raise VerificationError("ZIP directory entry must be empty")
            elif info.filename == "manifest.toml":
                manifest_bytes = data
            elif info.filename == "plugin.luau":
                source_bytes = data
            else:
                assets.append((info.filename, data))
    if manifest_bytes is None or source_bytes is None:
        raise VerificationError("ZIP package missing manifest.toml or plugin.luau")
    try:
        manifest_norm = manifest_bytes.decode("utf-8").replace("\r\n", "\n").encode("utf-8")
        source_norm = source_bytes.decode("utf-8").encode("utf-8")
    except UnicodeDecodeError as exc:
        raise VerificationError("ZIP manifest.toml or plugin.luau is not valid UTF-8") from exc

    assets.sort(key=lambda pair: pair[0])
    hasher = hashlib.sha256()
    hasher.update(b"RigPanel package fingerprint v1\0")
    _hash_field(hasher, b"manifest.toml")
    _hash_field(hasher, manifest_norm)
    _hash_field(hasher, b"plugin.luau")
    _hash_field(hasher, source_norm)
    hasher.update(struct.pack("<Q", len(assets)))
    for name, data in assets:
        _hash_field(hasher, name.encode("utf-8"))
        _hash_field(hasher, data)
    hasher.update(b"\x02")
    _hash_field(hasher, raw)
    return hasher.hexdigest()


def _compute_single_file_content_sha256(raw: bytes) -> str:
    try:
        text = raw.decode("utf-8")
    except UnicodeDecodeError as exc:
        raise VerificationError("single-file package is not valid UTF-8") from exc
    if text.startswith("--[[rigpanel\n"):
        payload = text[len("--[[rigpanel\n"):]
    elif text.startswith("--[[rigpanel\r\n"):
        payload = text[len("--[[rigpanel\r\n"):]
    else:
        raise VerificationError("single-file package missing manifest envelope")
    offset = 0
    for line in payload.splitlines(keepends=True):
        stripped = line[:-2] if line.endswith("\r\n") else (line[:-1] if line.endswith("\n") else line)
        if stripped == "]]":
            manifest = payload[:offset].replace("\r\n", "\n").encode("utf-8")
            if len(manifest) > MAX_MANIFEST_BYTES:
                raise VerificationError("manifest exceeds 64 KiB limit")
            source = payload[offset + len(line) :].encode("utf-8")
            hasher = hashlib.sha256()
            hasher.update(b"RigPanel package fingerprint v1\0")
            _hash_field(hasher, b"manifest.toml")
            _hash_field(hasher, manifest)
            _hash_field(hasher, b"plugin.luau")
            _hash_field(hasher, source)
            hasher.update(struct.pack("<Q", 0))
            hasher.update(b"\x01")
            _hash_field(hasher, raw)
            return hasher.hexdigest()
        offset += len(line)
        if offset > MAX_MANIFEST_BYTES:
            raise VerificationError("manifest exceeds 64 KiB limit")
    raise VerificationError("single-file package manifest envelope is unterminated")


def compute_package_digests(fmt: str, raw: bytes) -> tuple[str, str]:
    if not (1 <= len(raw) <= MAX_PACKAGE_BYTES):
        raise VerificationError("plugin package exceeds 4 MiB limit or is empty")
    raw_sha = hashlib.sha256(raw).hexdigest()
    if fmt == ".rgp":
        content_sha = _compute_zip_content_sha256(raw)
    elif fmt == ".rgp.luau":
        content_sha = _compute_single_file_content_sha256(raw)
    else:
        raise VerificationError(f"unsupported package format: {fmt}")
    return raw_sha, content_sha


def walk_snapshot_files(snapshot_dir: Path, *, allow_owned_marker: bool) -> set[PurePosixPath]:
    """Validate snapshot directory layout strictly and reject symlinks/reparse points."""
    ensure_plain_dir(snapshot_dir)
    found_files: set[PurePosixPath] = set()

    def walk(directory: Path, rel: PurePosixPath, depth: int) -> None:
        if depth > 3:
            raise VerificationError("unexpected directory depth in snapshot")
        with os.scandir(directory) as entries:
            for item in entries:
                name = item.name
                child_path = directory / name
                child_rel = rel / name if rel.parts else PurePosixPath(name)
                st = lstat_safe(child_path)
                if stat.S_ISDIR(st.st_mode):
                    if depth == 0 and name != "artifacts":
                        raise VerificationError(f"unexpected directory in snapshot: {name}")
                    if depth == 1 and name != "by-sha256" and not HEX_40.fullmatch(name):
                        raise VerificationError(f"unexpected commit directory in snapshot: {name}")
                    if depth == 2 and not LOWER_HEX_64.fullmatch(name):
                        raise VerificationError(f"unexpected digest directory in snapshot: {name}")
                    if depth >= 3:
                        raise VerificationError(f"unexpected nested directory in snapshot: {child_rel}")
                    walk(child_path, child_rel, depth + 1)
                elif stat.S_ISREG(st.st_mode):
                    if depth == 0:
                        if name == "index.json":
                            found_files.add(child_rel)
                        elif allow_owned_marker and name == OWNED_MARKER_NAME:
                            marker = read_bounded_plain_file(child_path, len(OWNED_MARKER_BYTES) + 1)
                            if marker != OWNED_MARKER_BYTES:
                                raise VerificationError("rigpanel-owned.txt content mismatch")
                        else:
                            raise VerificationError(f"unexpected file in snapshot root: {name}")
                    elif depth == 3 and (name.endswith(".rgp") or name.endswith(".rgp.luau")):
                        found_files.add(child_rel)
                    else:
                        raise VerificationError(f"unexpected file in snapshot: {child_rel}")
                else:
                    raise VerificationError(f"non-regular file in snapshot: {child_rel}")

    walk(snapshot_dir, PurePosixPath(), 0)
    return found_files


def matches_plugin_rule(plugin_id: str, version: str, rules: set[str]) -> bool:
    return plugin_id in rules or f"{plugin_id}@{version}" in rules


def verify_snapshot(
    snapshot_dir: Path,
    *,
    trusted_keys: dict[str, str],
    revoked_keys: set[str],
    index_url: str,
    cli: Path | None,
    min_sequence: int | None,
    forbidden: set[str],
    required_plugins: set[str],
    require_all_artifacts: bool,
    allow_owned_marker: bool,
) -> dict[str, object]:
    if not strict_https_valid(index_url):
        raise VerificationError("--index-url must be a valid HTTPS URL")
    found_files = walk_snapshot_files(snapshot_dir, allow_owned_marker=allow_owned_marker)
    if PurePosixPath("index.json") not in found_files:
        raise VerificationError("snapshot missing index.json")

    index_path = snapshot_dir / "index.json"
    raw_index = read_bounded_plain_file(index_path, MAX_INDEX_BYTES)
    payload_raw, envelope = extract_envelope_and_raw_payload(raw_index)

    sig = envelope.get("signature")
    if not isinstance(sig, dict) or set(sig) != {"key_id", "ed25519"}:
        raise VerificationError("index.json missing valid signature object")
    key_id = sig["key_id"]
    sig_hex = sig["ed25519"]
    if not valid_text(key_id) or not isinstance(sig_hex, str) or not LOWER_HEX_128.fullmatch(sig_hex):
        raise VerificationError("index.json signature has invalid key_id or ed25519 encoding")
    assert isinstance(key_id, str)
    if key_id in revoked_keys:
        raise VerificationError(f"index signed by revoked key_id: {key_id}")
    if key_id not in trusted_keys:
        raise VerificationError(f"index signed by unknown key_id: {key_id}")
    pub_hex = trusted_keys[key_id]
    if pub_hex in revoked_keys:
        raise VerificationError("index signed by revoked public key")
    sig_bytes = bytes.fromhex(sig_hex)
    if int.from_bytes(sig_bytes[32:], "little") >= ED25519_L:
        raise VerificationError("non-canonical Ed25519 signature scalar")

    message = SIGNATURE_DOMAIN + payload_raw
    msg_sha256 = hashlib.sha256(message).hexdigest()

    payload = strict_json_loads(payload_raw)
    if not isinstance(payload, dict):
        raise VerificationError("index payload must be a JSON object")
    if set(payload) - {"index_schema_version", "plugins", "source_id", "sequence"}:
        raise VerificationError("unknown field in index payload")
    if not is_strict_int(payload.get("index_schema_version")) or payload["index_schema_version"] != 1:
        raise VerificationError("unsupported index_schema_version")
    if payload.get("source_id") != "rigpanel":
        raise VerificationError("invalid official source_id")
    sequence = payload.get("sequence")
    if not is_strict_int(sequence) or not (1 <= sequence <= MAX_SEQUENCE):
        raise VerificationError("invalid official index sequence")
    assert isinstance(sequence, int)

    if cli is not None:
        ensure_plain_file(cli, nonempty=True)
        verify_ed25519_cli(cli, index_path, index_url, key_id, pub_hex, sequence, msg_sha256)
    else:
        verify_ed25519_openssl(message, sig_bytes, pub_hex)

    if min_sequence is not None and sequence < min_sequence:
        raise VerificationError(f"index sequence regression: {sequence} < minimum {min_sequence}")

    raw_plugins = payload.get("plugins")
    if not isinstance(raw_plugins, list) or len(raw_plugins) > MAX_INDEX_ENTRIES:
        raise VerificationError("index plugins must be an array of up to 512 entries")

    seen_ids: set[tuple[str, str]] = set()
    entries_by_path: dict[PurePosixPath, dict[str, object]] = {}
    parsed_entries: list[tuple[dict[str, object], PurePosixPath]] = []
    for raw_entry in raw_plugins:
        entry, rel_path = validate_index_entry(raw_entry)
        plugin_id = str(entry["plugin_id"])
        version = str(entry["version"])
        identity = (plugin_id, version)
        if identity in seen_ids:
            raise VerificationError(f"duplicate plugin entry: {plugin_id}@{version}")
        seen_ids.add(identity)
        if matches_plugin_rule(plugin_id, version, forbidden):
            raise VerificationError(f"retired or forbidden plugin entry in index: {plugin_id}@{version}")
        if rel_path in entries_by_path:
            raise VerificationError(f"duplicate artifact path in index: {rel_path}")
        entries_by_path[rel_path] = entry
        parsed_entries.append((entry, rel_path))

    disk_artifacts = {path for path in found_files if path != PurePosixPath("index.json")}
    unexpected = sorted(str(p) for p in disk_artifacts - set(entries_by_path))
    if unexpected:
        raise VerificationError(f"unexpected unindexed artifact(s) in snapshot: {unexpected[0]}")

    verified_artifacts = 0
    present_identities: set[tuple[str, str]] = set()
    for entry, rel_path in parsed_entries:
        plugin_id = str(entry["plugin_id"])
        version = str(entry["version"])
        if rel_path not in disk_artifacts:
            if require_all_artifacts:
                raise VerificationError(f"missing artifact file for {plugin_id}@{version}")
            continue
        artifact_path = snapshot_dir.joinpath(*rel_path.parts)
        raw_bytes = read_bounded_plain_file(artifact_path, MAX_PACKAGE_BYTES)
        if len(raw_bytes) != entry["size_bytes"]:
            raise VerificationError(f"artifact size mismatch for {plugin_id}@{version}")
        raw_sha = hashlib.sha256(raw_bytes).hexdigest()
        if raw_sha != entry["raw_sha256"]:
            raise VerificationError(f"artifact raw_sha256 mismatch for {plugin_id}@{version}")
        _, content_sha = compute_package_digests(str(entry["format"]), raw_bytes)
        if content_sha != entry["content_sha256"]:
            raise VerificationError(f"artifact content_sha256 mismatch for {plugin_id}@{version}")
        if cli is not None:
            desc_res = subprocess.run(
                [str(cli), "plugin", "source", "describe", str(artifact_path)],
                check=False,
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
            )
            if desc_res.returncode != 0:
                raise VerificationError(f"CLI plugin source describe failed for {plugin_id}@{version}")
            metadata = strict_json_loads(desc_res.stdout.strip())
            if not isinstance(metadata, dict):
                raise VerificationError("CLI describe returned invalid JSON")
            for key, value in metadata.items():
                if entry.get(key) != value:
                    raise VerificationError(f"artifact metadata mismatch ({key}) for {plugin_id}@{version}")
        present_identities.add((plugin_id, version))
        verified_artifacts += 1

    for rule in sorted(required_plugins):
        if not any(matches_plugin_rule(pid, ver, {rule}) for pid, ver in present_identities):
            raise VerificationError(f"required plugin artifact missing or unverified: {rule}")

    return {
        "sequence": sequence,
        "key_id": key_id,
        "index_entries": len(parsed_entries),
        "verified_artifacts": verified_artifacts,
    }


def safe_checksum_relpath(raw_path: str) -> PurePosixPath:
    if not raw_path or "\\" in raw_path or ":" in raw_path or raw_path.startswith("/"):
        raise VerificationError(f"unsafe path in SHA256SUMS.txt: {raw_path}")
    if any(ord(ch) < 32 or ord(ch) == 127 for ch in raw_path):
        raise VerificationError("control character in SHA256SUMS.txt path")
    parts = raw_path.split("/")
    for part in parts:
        if part in {"", ".", ".."} or is_windows_reserved_stem(part):
            raise VerificationError(f"unsafe segment in SHA256SUMS.txt: {raw_path}")
    return PurePosixPath(*parts)


def walk_regular_tree(root: Path) -> set[PurePosixPath]:
    ensure_plain_dir(root)
    files: set[PurePosixPath] = set()

    def walk(directory: Path, rel: PurePosixPath) -> None:
        with os.scandir(directory) as entries:
            for item in entries:
                child = directory / item.name
                child_rel = rel / item.name if rel.parts else PurePosixPath(item.name)
                st = lstat_safe(child)
                if stat.S_ISDIR(st.st_mode):
                    walk(child, child_rel)
                elif stat.S_ISREG(st.st_mode):
                    files.add(child_rel)
                else:
                    raise VerificationError(f"non-regular file rejected: {child_rel}")

    walk(root, PurePosixPath())
    return files


def verify_checksums_file(
    checksums_path: Path,
    root_dir: Path,
    *,
    reject_extra: bool,
    all_files: set[PurePosixPath] | None = None,
) -> int:
    ensure_plain_dir(root_dir)
    raw = read_bounded_plain_file(checksums_path, MAX_INDEX_BYTES)
    try:
        text = raw.decode("ascii")
    except UnicodeDecodeError as exc:
        raise VerificationError("SHA256SUMS.txt must be ASCII") from exc
    if not text.strip():
        raise VerificationError("SHA256SUMS.txt must not be empty")
    listed: dict[PurePosixPath, str] = {}
    for line in text.splitlines():
        match = ALLOWED_CHECKSUM_LINE.fullmatch(line)
        if not match:
            raise VerificationError("malformed line in SHA256SUMS.txt")
        digest, raw_rel = match.groups()
        rel = safe_checksum_relpath(raw_rel)
        if rel in listed:
            raise VerificationError(f"duplicate entry in SHA256SUMS.txt: {rel}")
        listed[rel] = digest

    checksums_rel: PurePosixPath | None = None
    try:
        checksums_rel = PurePosixPath(checksums_path.absolute().relative_to(root_dir.absolute()).as_posix())
    except ValueError:
        checksums_rel = None

    for rel, expected_digest in listed.items():
        current = root_dir
        for part in rel.parts[:-1]:
            current = current / part
            ensure_plain_dir(current)
        target = current / rel.parts[-1]
        ensure_plain_file(target, nonempty=False)
        hasher = hashlib.sha256()
        with target.open("rb") as handle:
            for chunk in iter(lambda: handle.read(1024 * 1024), b""):
                hasher.update(chunk)
        if hasher.hexdigest() != expected_digest:
            raise VerificationError(f"SHA256SUMS.txt mismatch for {rel}")

    if reject_extra:
        present = all_files if all_files is not None else walk_regular_tree(root_dir)
        allowed = set(listed)
        if checksums_rel is not None:
            allowed.add(checksums_rel)
        extra = sorted(str(p) for p in present - allowed)
        if extra:
            raise VerificationError(f"extra file not listed in SHA256SUMS.txt: {extra[0]}")

    return len(listed)


def check_forbidden_stage_file(rel: PurePosixPath) -> None:
    lower_name = rel.name.lower()
    if lower_name in FORBIDDEN_STAGE_FILENAMES or lower_name.endswith(FORBIDDEN_STAGE_SUFFIXES):
        raise VerificationError(f"forbidden file in staging directory: {rel}")


def verify_stage_dir(
    stage_dir: Path,
    *,
    notices_path: Path | None,
    license_path: Path | None = None,
    checksums_path: Path | None,
    skip_checksums: bool,
) -> dict[str, int]:
    ensure_plain_dir(stage_dir)
    for binary in REQUIRED_STAGE_BINARIES:
        ensure_plain_file(stage_dir / binary, nonempty=True)
    effective_notices = notices_path if notices_path is not None else (stage_dir / REQUIRED_NOTICES_FILE)
    ensure_plain_file(effective_notices, nonempty=True)
    effective_license = license_path if license_path is not None else (stage_dir / REQUIRED_LICENSE_FILE)
    ensure_plain_file(effective_license, nonempty=True)
    required_count = len(REQUIRED_STAGE_BINARIES) + 2

    if skip_checksums:
        with os.scandir(stage_dir) as entries:
            for item in entries:
                check_forbidden_stage_file(PurePosixPath(item.name))
        return {"required_files": required_count, "checksums_verified": 0}

    present = walk_regular_tree(stage_dir)
    for rel in sorted(present):
        check_forbidden_stage_file(rel)
    effective_checksums = checksums_path if checksums_path is not None else (stage_dir / CHECKSUMS_NAME)
    ensure_plain_file(effective_checksums, nonempty=True)
    count = verify_checksums_file(
        effective_checksums,
        stage_dir,
        reject_extra=True,
        all_files=present,
    )
    return {"required_files": required_count, "checksums_verified": count}


def _strip_iss_pp_comment(line: str) -> str:
    in_quote: str | None = None
    idx = 0
    length = len(line)
    while idx < length:
        ch = line[idx]
        if in_quote is not None:
            if ch == in_quote:
                if in_quote == "'" and idx + 1 < length and line[idx + 1] == "'":
                    idx += 2
                    continue
                in_quote = None
            idx += 1
            continue
        if ch in ('"', "'"):
            in_quote = ch
            idx += 1
            continue
        if ch == ";" or (ch == "/" and idx + 1 < length and line[idx + 1] == "/"):
            return line[:idx].rstrip()
        idx += 1
    return line.rstrip()


def _k_not(value: bool | None) -> bool | None:
    return None if value is None else (not value)


def _k_and(left: bool | None, right: bool | None) -> bool | None:
    if left is False or right is False:
        return False
    if left is True and right is True:
        return True
    return None


def _k_or(left: bool | None, right: bool | None) -> bool | None:
    if left is True or right is True:
        return True
    if left is False and right is False:
        return False
    return None


def _pp_value_to_bool(value: object) -> bool | None:
    if isinstance(value, bool):
        return value
    if isinstance(value, int):
        return value != 0
    if isinstance(value, str):
        return bool(value)
    return None


def _parse_pp_literal(raw: str) -> tuple[bool, object]:
    stripped = raw.strip()
    lower = stripped.lower()
    if lower == "true":
        return True, True
    if lower == "false":
        return True, False
    if re.fullmatch(r"(?:0[xX][0-9a-fA-F]+|[0-9]+)", stripped):
        return True, int(stripped, 0)
    if len(stripped) >= 2 and stripped[0] == stripped[-1] and stripped[0] in ('"', "'"):
        return True, stripped[1:-1]
    return False, None


def _tokenize_pp_expr(expr: str) -> list[tuple[str, str]] | None:
    tokens: list[tuple[str, str]] = []
    idx = 0
    length = len(expr)
    while idx < length:
        ch = expr[idx]
        if ch.isspace():
            idx += 1
            continue
        if expr.startswith("&&", idx) or expr.startswith("||", idx) or expr.startswith("==", idx) or expr.startswith("!=", idx):
            tokens.append(("OP", expr[idx : idx + 2]))
            idx += 2
            continue
        if ch in "(),!":
            tokens.append((ch, ch))
            idx += 1
            continue
        if ch in ('"', "'"):
            quote = ch
            end = idx + 1
            while end < length and expr[end] != quote:
                end += 1
            if end >= length:
                return None
            tokens.append(("STR", expr[idx + 1 : end]))
            idx = end + 1
            continue
        if ch.isdigit():
            end = idx
            while end < length and (expr[end].isalnum() or expr[end] == "_"):
                end += 1
            tokens.append(("NUM", expr[idx:end]))
            idx = end
            continue
        if ch.isalpha() or ch == "_":
            end = idx
            while end < length and (expr[end].isalnum() or expr[end] == "_"):
                end += 1
            tokens.append(("IDENT", expr[idx:end]))
            idx = end
            continue
        return None
    return tokens


def _eval_pp_symbol_defined(
    name: str,
    defined_vars: dict[str, str | None],
    explicitly_undefined: set[str],
) -> bool | None:
    key = name.lower()
    if key in defined_vars:
        return True
    if key in explicitly_undefined:
        return False
    return None


def _eval_pp_expr(
    expr: str,
    defined_vars: dict[str, str | None],
    explicitly_undefined: set[str],
) -> bool | None:
    tokens = _tokenize_pp_expr(expr)
    if not tokens:
        return None
    pos = 0

    def peek() -> tuple[str, str] | None:
        return tokens[pos] if pos < len(tokens) else None

    def consume() -> tuple[str, str]:
        nonlocal pos
        tok = tokens[pos]
        pos += 1
        return tok

    def parse_or() -> tuple[bool, object]:
        known, val = parse_and()
        acc = _pp_value_to_bool(val) if known else None
        while True:
            tok = peek()
            if tok is not None and ((tok[0] == "OP" and tok[1] == "||") or (tok[0] == "IDENT" and tok[1].lower() == "or")):
                consume()
                r_known, r_val = parse_and()
                r_bool = _pp_value_to_bool(r_val) if r_known else None
                acc = _k_or(acc, r_bool)
                known = acc is not None
                val = acc
            else:
                break
        return known, val

    def parse_and() -> tuple[bool, object]:
        known, val = parse_cmp()
        acc = _pp_value_to_bool(val) if known else None
        while True:
            tok = peek()
            if tok is not None and ((tok[0] == "OP" and tok[1] == "&&") or (tok[0] == "IDENT" and tok[1].lower() == "and")):
                consume()
                r_known, r_val = parse_cmp()
                r_bool = _pp_value_to_bool(r_val) if r_known else None
                acc = _k_and(acc, r_bool)
                known = acc is not None
                val = acc
            else:
                break
        return known, val

    def parse_cmp() -> tuple[bool, object]:
        l_known, l_val = parse_unary()
        tok = peek()
        if tok is not None and tok[0] == "OP" and tok[1] in ("==", "!="):
            op = consume()[1]
            r_known, r_val = parse_unary()
            if not l_known or not r_known:
                return False, None
            equal = l_val == r_val and type(l_val) is type(r_val)
            return True, (equal if op == "==" else not equal)
        return l_known, l_val

    def parse_unary() -> tuple[bool, object]:
        tok = peek()
        if tok is not None and (tok[0] == "!" or (tok[0] == "IDENT" and tok[1].lower() == "not")):
            consume()
            known, val = parse_unary()
            res = _k_not(_pp_value_to_bool(val) if known else None)
            return (res is not None), res
        return parse_primary()

    def skip_balanced_parens() -> bool:
        nonlocal pos
        if peek() is None or peek()[0] != "(":
            return False
        depth = 0
        while pos < len(tokens):
            tok = consume()
            if tok[0] == "(":
                depth += 1
            elif tok[0] == ")":
                depth -= 1
                if depth == 0:
                    return True
        return False

    def parse_primary() -> tuple[bool, object]:
        tok = peek()
        if tok is None:
            return False, None
        kind, text = tok
        if kind == "(":
            consume()
            res = parse_or()
            if peek() is None or peek()[0] != ")":
                return False, None
            consume()
            return res
        if kind == "STR":
            consume()
            return True, text
        if kind == "NUM":
            consume()
            try:
                return True, int(text, 0)
            except ValueError:
                return False, None
        if kind == "IDENT":
            consume()
            lower = text.lower()
            if lower == "true":
                return True, True
            if lower == "false":
                return True, False
            if lower == "defined" and peek() is not None and peek()[0] == "(":
                consume()
                arg = peek()
                if arg is None or arg[0] != "IDENT":
                    return False, None
                sym = consume()[1]
                if peek() is None or peek()[0] != ")":
                    return False, None
                consume()
                state = _eval_pp_symbol_defined(sym, defined_vars, explicitly_undefined)
                return (state is not None), state
            if peek() is not None and peek()[0] == "(":
                if not skip_balanced_parens():
                    return False, None
                return False, None
            key = lower
            if key in defined_vars:
                raw_val = defined_vars[key]
                if raw_val is None:
                    return False, None
                return _parse_pp_literal(raw_val)
            return False, None
        return False, None

    try:
        known, value = parse_or()
    except (IndexError, ValueError):
        return None
    if pos != len(tokens):
        return None
    return _pp_value_to_bool(value) if known else None


def parse_iss_sections_with_pp(
    iss_text: str,
    *,
    defines: dict[str, str] | None = None,
    undefines: set[str] | None = None,
) -> tuple[dict[str, list[str]], dict[str, list[str]]]:
    """Parse Inno Setup sections while tracking tri-state preprocessor branches."""
    effective_defines = DEFAULT_ISS_DEFINES if defines is None else defines
    defined_vars: dict[str, str | None] = {k.lower(): v for k, v in effective_defines.items()}
    explicitly_undefined: set[str] = {k.lower() for k in (undefines or set())} - set(defined_vars)

    unconditional: dict[str, list[str]] = {}
    reachable: dict[str, list[str]] = {}
    current_section = ""
    # Each frame: [parent_state, any_true, any_unknown, current_state, saw_else]
    stack: list[list[bool | None]] = []

    def outer_state() -> bool | None:
        return stack[-1][3] if stack else True

    def combine(outer: bool | None, cond: bool | None) -> bool | None:
        if outer is False:
            return False
        if outer is True:
            return cond
        return False if cond is False else None

    for raw_line in iss_text.splitlines():
        stripped = raw_line.strip()
        if not stripped:
            continue
        if stripped.startswith("#"):
            pp_line = _strip_iss_pp_comment(stripped[1:]).strip()
            match = re.match(r"^([A-Za-z]+)(?:\s+(.*))?$", pp_line)
            if not match:
                continue
            directive = match.group(1).lower()
            rest = (match.group(2) or "").strip()

            if directive in ("if", "ifdef", "ifndef"):
                parent = outer_state()
                if parent is False:
                    cond: bool | None = False
                elif directive == "if":
                    cond = _eval_pp_expr(rest, defined_vars, explicitly_undefined)
                else:
                    if not re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*", rest):
                        cond = None
                    else:
                        is_def = _eval_pp_symbol_defined(rest, defined_vars, explicitly_undefined)
                        cond = is_def if directive == "ifdef" else _k_not(is_def)
                cur = combine(parent, cond)
                stack.append([parent, (parent is not False and cond is True), (parent is not False and cond is None), cur, False])
                continue

            if directive == "elif":
                if not stack:
                    raise VerificationError("unmatched #elif in rigpanel.iss")
                frame = stack[-1]
                if frame[4]:
                    raise VerificationError("unexpected #elif after #else in rigpanel.iss")
                parent = frame[0]
                if parent is False or frame[1]:
                    frame[3] = False
                else:
                    cond = _eval_pp_expr(rest, defined_vars, explicitly_undefined)
                    if cond is False:
                        frame[3] = False
                    elif cond is True:
                        frame[3] = None if frame[2] else True
                        frame[1] = True
                    else:
                        frame[3] = None
                        frame[2] = True
                continue

            if directive == "else":
                if not stack:
                    raise VerificationError("unmatched #else in rigpanel.iss")
                frame = stack[-1]
                if frame[4]:
                    raise VerificationError("duplicate #else in rigpanel.iss")
                frame[4] = True
                parent = frame[0]
                if parent is False or frame[1]:
                    frame[3] = False
                elif frame[2]:
                    frame[3] = None
                else:
                    frame[3] = True
                continue

            if directive == "endif":
                if not stack:
                    raise VerificationError("unmatched #endif in rigpanel.iss")
                stack.pop()
                continue

            state = outer_state()
            if state is False:
                continue

            if directive == "error" and state is True:
                raise VerificationError(f"rigpanel.iss contains active #error directive: {rest}")

            if directive == "define":
                def_match = re.match(r"^([A-Za-z_][A-Za-z0-9_]*)(?:\s+(.*))?$", rest)
                if def_match and not rest[len(def_match.group(1)):].startswith("("):
                    key = def_match.group(1).lower()
                    raw_val = (def_match.group(2) or "").strip()
                    if state is True:
                        if not raw_val:
                            defined_vars[key] = None
                        elif raw_val.lower() in defined_vars and defined_vars[raw_val.lower()] is not None:
                            defined_vars[key] = defined_vars[raw_val.lower()]
                        else:
                            defined_vars[key] = raw_val
                        explicitly_undefined.discard(key)
                    else:
                        defined_vars.pop(key, None)
                        explicitly_undefined.discard(key)
                continue

            if directive == "undef":
                if re.fullmatch(r"[A-Za-z_][A-Za-z0-9_]*", rest):
                    key = rest.lower()
                    defined_vars.pop(key, None)
                    if state is True:
                        explicitly_undefined.add(key)
                    else:
                        explicitly_undefined.discard(key)
                continue

            continue

        if stripped.startswith(";"):
            continue
        state = outer_state()
        if state is False:
            continue
        if stripped.startswith("[") and stripped.endswith("]") and len(stripped) > 2:
            current_section = stripped[1:-1].strip().lower()
            reachable.setdefault(current_section, [])
            if state is True:
                unconditional.setdefault(current_section, [])
            continue
        reachable.setdefault(current_section, []).append(stripped)
        if state is True:
            unconditional.setdefault(current_section, []).append(stripped)

    if stack:
        raise VerificationError("unterminated preprocessor conditional in rigpanel.iss")
    return unconditional, reachable


def parse_iss_sections(
    iss_text: str,
    *,
    defines: dict[str, str] | None = None,
    undefines: set[str] | None = None,
) -> dict[str, list[str]]:
    unconditional, _ = parse_iss_sections_with_pp(iss_text, defines=defines, undefines=undefines)
    return unconditional


def _extract_iss_source_value(line: str) -> str | None:
    match = re.search(r'(?i)\bSource:\s*(?:"([^"]*)"|([^;\s]*))', line)
    if not match:
        return None
    return match.group(1) if match.group(1) is not None else match.group(2)


def _is_forbidden_iss_source(source_value: str) -> bool:
    name = source_value.replace("\\", "/").rsplit("/", 1)[-1].lower()
    return name in FORBIDDEN_STAGE_FILENAMES or name.endswith(FORBIDDEN_STAGE_SUFFIXES)


def verify_iss(
    iss_path: Path,
    *,
    defines: dict[str, str] | None = None,
    undefines: set[str] | None = None,
) -> None:
    raw = read_bounded_plain_file(iss_path, 512 * 1024)
    try:
        text = raw.decode("utf-8-sig")
    except UnicodeDecodeError as exc:
        raise VerificationError("rigpanel.iss is not valid UTF-8") from exc
    unconditional, reachable = parse_iss_sections_with_pp(text, defines=defines, undefines=undefines)

    setup_lines = "\n".join(unconditional.get("setup", []))
    if not re.search(r"(?im)^PrivilegesRequired\s*=\s*lowest\s*$", setup_lines):
        raise VerificationError("rigpanel.iss must require lowest privileges (per-user install)")
    if not re.search(r"(?im)^AppId\s*=", setup_lines):
        raise VerificationError("rigpanel.iss missing AppId for in-place upgrades")
    min_ver_match = re.search(r"(?im)^MinVersion\s*=\s*([^\r\n]+?)\s*$", setup_lines)
    if not min_ver_match or min_ver_match.group(1).strip() != "10.0.19041":
        raise VerificationError(
            "rigpanel.iss must set MinVersion=10.0.19041 (Windows 10 2004+ and Windows 11)"
        )
    for line in reachable.get("setup", []):
        priv_match = re.match(r"(?i)^PrivilegesRequired\s*=\s*(.+?)\s*$", line)
        if priv_match and priv_match.group(1).strip().lower() != "lowest":
            raise VerificationError("rigpanel.iss must require lowest privileges in all reachable branches")
        mv_match = re.match(r"(?i)^MinVersion\s*=\s*(.+?)\s*$", line)
        if mv_match and mv_match.group(1).strip() != "10.0.19041":
            raise VerificationError(
                "rigpanel.iss must set MinVersion=10.0.19041 in all reachable branches"
            )

    files_unconditional = unconditional.get("files", [])
    for required in (*REQUIRED_STAGE_BINARIES, REQUIRED_NOTICES_FILE, REQUIRED_LICENSE_FILE):
        matched = any(
            re.search(rf'(?i)\bSource:\s*"(?:[^"]*[\\/])?{re.escape(required)}"', line)
            and re.search(r'(?i)\bDestDir:\s*"\{app\}"', line)
            for line in files_unconditional
        )
        if not matched:
            raise VerificationError(
                f"rigpanel.iss [Files] must unconditionally bundle {required} into {{app}}"
            )

    for line in reachable.get("files", []):
        source_val = _extract_iss_source_value(line)
        if source_val is not None and _is_forbidden_iss_source(source_val):
            raise VerificationError(f"rigpanel.iss [Files] must not bundle forbidden file: {source_val}")

    for line in reachable.get("installdelete", []):
        lower = line.lower()
        if any(token in lower for token in ("{localappdata}", "grants", "presets", "app-settings.json")):
            raise VerificationError("rigpanel.iss [InstallDelete] must never delete user data")
        if (
            '{app}\\plugin-snapshot"' not in lower
            or "check: replaceownedpluginsnapshot" not in lower
        ):
            raise VerificationError(
                "rigpanel.iss [InstallDelete] may only replace owned {app}\\plugin-snapshot"
            )

    for line in reachable.get("uninstalldelete", []):
        lower = line.lower()
        if any(token in lower for token in ("{localappdata}", "grants", "presets", "app-settings.json")):
            raise VerificationError("rigpanel.iss [UninstallDelete] must not unconditionally wipe user data")

    code_unconditional = "\n".join(unconditional.get("code", []))
    if "PrepareToInstall" not in code_unconditional or "{localappdata}\\RigPanel" not in code_unconditional:
        raise VerificationError("rigpanel.iss must guard install dir against overlapping user data dir")
    code_reachable_lines = reachable.get("code", [])
    code_reachable_text = "\n".join(code_reachable_lines)
    if re.search(r"\bremovelocaldata\b", code_reachable_text, flags=re.IGNORECASE):
        routines: dict[str, list[str]] = {}
        current_name = ""
        for line in code_reachable_lines:
            cleaned = re.sub(r"//.*", "", line)
            header = re.match(r"(?i)^(?:procedure|function)\s+([A-Za-z_][A-Za-z0-9_]*)\b", cleaned)
            if header:
                current_name = header.group(1).lower()
                routines.setdefault(current_name, [])
                continue
            if current_name:
                routines[current_name].append(cleaned)
        callers = []
        for rname, body_lines in routines.items():
            # Strip Pascal single-quoted literals before detecting calls.
            stripped = re.sub(r"'(?:''|[^'])*'", "''", "\n".join(body_lines))
            if re.search(r"(?i)\bremovelocaldata\s*\(", stripped):
                callers.append((rname, stripped.lower()))
        if not callers:
            raise VerificationError("unexpected RemoveLocalData structure in rigpanel.iss")
        for rname, body_lower in callers:
            if rname != "curuninstallstepchanged":
                raise VerificationError(
                    f"rigpanel.iss must never call RemoveLocalData from {rname}"
                )
            if (
                "uspostuninstall" not in body_lower
                or "not uninstallsilent" not in body_lower
                or "mb_defbutton2" not in body_lower
                or "= idyes" not in body_lower
            ):
                raise VerificationError(
                    "rigpanel.iss RemoveLocalData must be gated on explicit interactive uninstall consent"
                )


def _paths_overlap(a: Path, b: Path) -> bool:
    pa = os.path.normcase(os.path.abspath(a))
    pb = os.path.normcase(os.path.abspath(b))
    try:
        common = os.path.commonpath([pa, pb])
    except ValueError:
        return False
    return common in (pa, pb)


def snapshot_user_data_hashes(data_dir: Path) -> dict[str, str]:
    files = walk_regular_tree(data_dir)
    hashes: dict[str, str] = {}
    for rel in sorted(files):
        target = data_dir.joinpath(*rel.parts)
        hasher = hashlib.sha256()
        with target.open("rb") as handle:
            for chunk in iter(lambda: handle.read(1024 * 1024), b""):
                hasher.update(chunk)
        hashes[rel.as_posix()] = hasher.hexdigest()
    return hashes


def simulate_inplace_upgrade(app_dir: Path, data_dir: Path, new_snapshot_dir: Path, *, allow_owned_marker: bool) -> dict[str, int]:
    """Simulate rigpanel.iss in-place snapshot replacement and verify user data retention."""
    ensure_plain_dir(app_dir)
    ensure_plain_dir(data_dir)
    if _paths_overlap(app_dir, data_dir):
        raise VerificationError("app directory must not overlap user data directory")
    before = snapshot_user_data_hashes(data_dir)

    installed_snapshot = app_dir / "plugin-snapshot"
    if os.path.lexists(installed_snapshot):
        existing_files = walk_snapshot_files(installed_snapshot, allow_owned_marker=True)
        owner = installed_snapshot / OWNED_MARKER_NAME
        if not owner.exists() or read_bounded_plain_file(owner, len(OWNED_MARKER_BYTES) + 1) != OWNED_MARKER_BYTES:
            raise VerificationError("existing plugin-snapshot lacks valid rigpanel-owned.txt marker")
        # Remove only verified owned snapshot files, never user data.
        shutil.rmtree(installed_snapshot)
        _ = existing_files

    new_files = walk_snapshot_files(new_snapshot_dir, allow_owned_marker=allow_owned_marker)
    installed_snapshot.mkdir()
    for rel in sorted(new_files):
        src = new_snapshot_dir.joinpath(*rel.parts)
        dst = installed_snapshot.joinpath(*rel.parts)
        dst.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(src, dst)
    (installed_snapshot / OWNED_MARKER_NAME).write_bytes(OWNED_MARKER_BYTES)

    after = snapshot_user_data_hashes(data_dir)
    if before != after:
        raise VerificationError("simulated in-place upgrade modified or deleted user data")
    return {"preserved_user_files": len(after), "installed_snapshot_files": len(new_files)}


def build_parser() -> argparse.ArgumentParser:
    parser = argparse.ArgumentParser(
        description="Verify signed offline plugin snapshots, installer staging completeness, SHA256SUMS.txt, and rigpanel.iss upgrade retention."
    )
    parser.add_argument("--snapshot-dir", type=Path, help="signed offline plugin snapshot directory to verify")
    parser.add_argument("--stage-dir", type=Path, help="installer staging/release directory to verify")
    parser.add_argument("--notices-path", type=Path, help="override path to THIRD_PARTY_NOTICES.md when checking --stage-dir")
    parser.add_argument("--license-path", type=Path, help="override path to LICENSE when checking --stage-dir")
    parser.add_argument("--checksums", type=Path, help="path to SHA256SUMS.txt")
    parser.add_argument("--checksum-root", type=Path, help="root directory for standalone --checksums verification")
    parser.add_argument("--skip-checksums", action="store_true", help="skip SHA256SUMS.txt check for pre-ISCC build inputs")
    parser.add_argument("--iss-path", type=Path, help="verify installer/rigpanel.iss bundling and upgrade retention rules")
    parser.add_argument("--cli", type=Path, help="optional rigpanel-cli.exe to cross-verify Ed25519 index and package metadata")
    parser.add_argument("--index-url", default=OFFICIAL_INDEX_URL, help="index HTTPS URL used for verification")
    parser.add_argument("--verify-key", nargs=2, action="append", default=[], metavar=("KEY_ID", "PUBLIC_KEY_HEX"))
    parser.add_argument("--keys-json", help="trusted public keyset JSON matching RIGPANEL_OFFICIAL_INDEX_KEYS format")
    parser.add_argument("--keys-file", type=Path, help="file containing trusted public keyset JSON")
    parser.add_argument("--revoked-key", action="append", default=[], metavar="KEY_ID_OR_HEX")
    parser.add_argument("--min-sequence", type=int, help="reject signed indices whose sequence is below this value")
    parser.add_argument("--forbid-plugin", action="append", default=[], metavar="PLUGIN_ID_OR_AT_VERSION")
    parser.add_argument("--require-plugin", action="append", default=[], metavar="PLUGIN_ID_OR_AT_VERSION")
    parser.add_argument("--require-all-artifacts", action="store_true", help="require every indexed artifact file to exist on disk")
    parser.add_argument("--allow-owned-marker", action="store_true", help="allow valid rigpanel-owned.txt inside --snapshot-dir")
    parser.add_argument("--simulate-upgrade-into", type=Path, help="simulate in-place snapshot upgrade into an app dir")
    parser.add_argument("--user-data-dir", type=Path, help="mock %%LOCALAPPDATA%%\\RigPanel directory for --simulate-upgrade-into")
    return parser


def main(argv: list[str] | None = None) -> int:
    parser = build_parser()
    args = parser.parse_args(argv)
    if not any([args.snapshot_dir, args.stage_dir, args.checksums, args.iss_path, args.simulate_upgrade_into]):
        parser.error("specify at least one of --snapshot-dir, --stage-dir, --checksums, --iss-path, or --simulate-upgrade-into")
    if args.min_sequence is not None and args.min_sequence < 0:
        parser.error("--min-sequence must be non-negative")
    if args.simulate_upgrade_into and (not args.snapshot_dir or not args.user_data_dir):
        parser.error("--simulate-upgrade-into requires --snapshot-dir and --user-data-dir")

    try:
        summaries: list[str] = []
        if args.iss_path is not None:
            verify_iss(args.iss_path)
            summaries.append(f"iss ok ({args.iss_path.name})")

        if args.stage_dir is not None:
            res = verify_stage_dir(
                args.stage_dir,
                notices_path=args.notices_path,
                license_path=args.license_path,
                checksums_path=args.checksums,
                skip_checksums=args.skip_checksums,
            )
            summaries.append(
                f"stage ok ({res['required_files']} required files, {res['checksums_verified']} checksums)"
            )
        elif args.checksums is not None:
            root = args.checksum_root if args.checksum_root is not None else args.checksums.parent
            count = verify_checksums_file(args.checksums, root, reject_extra=False)
            summaries.append(f"checksums ok ({count} entries)")

        if args.snapshot_dir is not None:
            trusted = load_trusted_keys(args.verify_key, args.keys_json, args.keys_file)
            revoked = {item.strip() for item in args.revoked_key if item.strip()}
            revoked |= {item.lower() for item in revoked if re.fullmatch(r"[0-9a-fA-F]{64}", item)}
            forbidden = set(DEFAULT_RETIRED_ENTRIES) | set(args.forbid_plugin)
            required = set(args.require_plugin)
            res = verify_snapshot(
                args.snapshot_dir,
                trusted_keys=trusted,
                revoked_keys=revoked,
                index_url=args.index_url,
                cli=args.cli,
                min_sequence=args.min_sequence,
                forbidden=forbidden,
                required_plugins=required,
                require_all_artifacts=args.require_all_artifacts,
                allow_owned_marker=args.allow_owned_marker,
            )
            summaries.append(
                f"snapshot ok (seq={res['sequence']}, key={res['key_id']}, "
                f"entries={res['index_entries']}, artifacts={res['verified_artifacts']})"
            )

        if args.simulate_upgrade_into is not None:
            res = simulate_inplace_upgrade(
                args.simulate_upgrade_into,
                args.user_data_dir,
                args.snapshot_dir,
                allow_owned_marker=args.allow_owned_marker,
            )
            summaries.append(
                f"upgrade retention ok ({res['preserved_user_files']} user files preserved)"
            )

        print("verify-installer-snapshot: " + "; ".join(summaries))
        return 0
    except VerificationError as exc:
        print(f"verify-installer-snapshot: FAIL: {exc}", file=sys.stderr)
        return 1
    except OSError as exc:
        print(f"verify-installer-snapshot: FAIL: {exc.strerror or 'I/O error'}", file=sys.stderr)
        return 1


if __name__ == "__main__":
    raise SystemExit(main())
