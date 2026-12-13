#!/usr/bin/env python3
"""Build and validate a static plugin source without uploading any files."""

import argparse
import hashlib
import http.client
import json
import os
from pathlib import Path, PurePosixPath
import re
import shutil
import ssl
import subprocess
import sys
import tempfile
import tomllib
from urllib.parse import urlsplit
import zipfile


PACKAGE_LIMIT = 4 * 1024 * 1024
INDEX_LIMIT = 512 * 1024
ENTRY_LIMIT = 512
FILE_LIMIT = 128
SHA = re.compile(r"[0-9a-f]{40}\Z")
DIR = re.compile(r"[A-Za-z0-9_-]+(?:/[A-Za-z0-9_-]+)*\Z")
RELEASE_PATH = re.compile(r"(?:/[A-Za-z0-9_.~-]+)*/index\.json\Z")
RELEASE_ARTIFACT = re.compile(
    r"artifacts/[0-9a-f]{40}/[0-9a-f]{64}/[A-Za-z0-9_-]+\.rgp(?:\.luau)?\Z"
)
PLUGIN_ID = re.compile(r"[a-z0-9][a-z0-9._-]*\Z")


def run(args, *, quiet=False):
    output = subprocess.run(args, check=False, stdout=subprocess.PIPE, stderr=subprocess.PIPE)
    if not quiet or output.returncode:
        sys.stderr.buffer.write(output.stderr)
    if output.returncode:
        sys.stderr.buffer.write(output.stdout)
        raise ValueError(f"{Path(args[0]).name} failed (exit {output.returncode})")
    return output.stdout


class Commit:
    def __init__(self, repository, revision):
        if not SHA.fullmatch(revision):
            raise ValueError("--commit must be the full 40-digit lowercase Git commit SHA")
        self.repo = repository.resolve(strict=True)
        self.revision = revision
        if self.git("cat-file", "-t", revision) != b"commit\n":
            raise ValueError("--commit must identify a Git commit")

    def git(self, *args):
        return run(["git", "-C", self.repo, "--no-replace-objects", "--literal-pathspecs", *args],
                   quiet=True)

    def files(self, *paths):
        data = self.git("ls-tree", "-r", "-l", "-z", self.revision, "--", *paths)
        for line in data.split(b"\0"):
            if line:
                details, path = line.split(b"\t", 1)
                mode, kind, oid, size = details.split()
                if mode not in (b"100644", b"100755") or kind != b"blob":
                    raise ValueError("plugin inputs must be regular files in the release commit")
                yield path.decode("utf-8"), oid.decode("ascii"), int(size)

    def blob(self, oid, size, limit=PACKAGE_LIMIT):
        if size > limit:
            raise ValueError("a tracked plugin input exceeds its byte limit")
        return self.git("cat-file", "blob", oid)


def read_bounded(path, limit):
    with path.open("rb") as file:
        data = file.read(limit + 1)
    if len(data) > limit:
        raise ValueError(f"{path.name} exceeds {limit} bytes")
    return data


def catalog(commit, name):
    config = PurePosixPath(name)
    if (str(config) != name or config.suffix != ".toml" or
            config.is_absolute() or ".." in config.parts or "\\" in name or ":" in name):
        raise ValueError("--config must name a tracked relative TOML file")
    files = list(commit.files(name))
    if len(files) != 1 or files[0][0] != name:
        raise ValueError("release catalog is missing from this commit")
    _, oid, size = files[0]
    data = tomllib.loads(commit.blob(oid, size, INDEX_LIMIT).decode("utf-8"))
    if set(data) != {"plugin"} or not isinstance(data["plugin"], list):
        raise ValueError("the catalog must contain only [[plugin]] rows")
    if len(data["plugin"]) > ENTRY_LIMIT:
        raise ValueError("the catalog exceeds 512 entries")
    return data["plugin"]


def pack(commit, directory, package, fixture):
    prefix = directory + "/"
    names = ("manifest.toml", "plugin.luau", "fixture.json")
    files = {}
    for path, oid, size in commit.files(
        *(prefix + name for name in (*names, "assets", "presets"))
    ):
        name = path.removeprefix(prefix)
        if name not in names and not name.startswith(("assets/", "presets/")):
            raise ValueError("only manifest.toml, plugin.luau, assets and presets enter a package")
        files[name] = (oid, size)
    if not set(names) <= files.keys():
        raise ValueError(f"{directory} must contain manifest.toml, plugin.luau and fixture.json")
    fixture.write_bytes(commit.blob(*files.pop("fixture.json")))
    if len(files) > FILE_LIMIT or sum(size for _, size in files.values()) > PACKAGE_LIMIT:
        raise ValueError(f"{directory} package exceeds file or unpacked byte limit")
    with zipfile.ZipFile(package, "w", compression=zipfile.ZIP_STORED, allowZip64=False) as archive:
        for name, (oid, size) in sorted(files.items()):
            entry = zipfile.ZipInfo(name, date_time=(1980, 1, 1, 0, 0, 0))
            entry.create_system = 3
            entry.external_attr = 0o100644 << 16
            archive.writestr(entry, commit.blob(oid, size))


def json_bytes(data):
    return json.dumps(data, ensure_ascii=False, separators=(",", ":"), allow_nan=False).encode("utf-8")


def inspect_index(cli, path, index_url, key_args=(), *, with_stamp=False):
    verified = run([cli, "plugin", "source", "verify-index", path, index_url, *key_args])
    payload = json.loads(read_bounded(path, INDEX_LIMIT))["payload"]
    return (payload, json.loads(verified)) if with_stamp else payload


def verify_tree(args):
    payload = inspect_index(args.cli, args.tree / "index.json", args.index_url, args.key_args)
    for plugin in payload["plugins"]:
        verify_package(args.cli, args.tree, plugin)
    print(f"Verified {len(payload['plugins'])} index entries and exact artifact bytes.")


def verify_package(cli, tree, entry):
    relative = entry["download_url"]
    if not relative.startswith("artifacts/"):
        raise ValueError("verify-tree requires all artifacts in the local relative subtree")
    package = tree.joinpath(*relative.split("/"))
    if tree.resolve() not in package.resolve(strict=True).parents:
        raise ValueError("an artifact resolves outside the publication tree")
    metadata = json.loads(run([cli, "plugin", "source", "describe", package]))
    if any(entry[key] != value for key, value in metadata.items()):
        raise ValueError("an artifact differs from its indexed bytes or package metadata")
    return package


def check_final_package(cli, package, fixture, *, candidate=False):
    extra = ["--candidate"] if candidate else []
    print(f"plugin check: {package.name}", flush=True)
    run([cli, "plugin", "check", package, *extra])
    print(f"plugin test: {package.name}", flush=True)
    run([cli, "plugin", "test", package, "--fixture", fixture, *extra])


def release_origin(raw):
    # This gate serves trees produced by `build`. Requiring the canonical index
    # spelling avoids differences in how clients normalize or decode paths.
    if not raw.startswith("https://") or not raw.isascii() or any(
        char in "\\#" or ord(char) <= 32 or ord(char) == 127 for char in raw
    ):
        raise ValueError("--index-url must be a direct HTTPS release index URL")
    url = urlsplit(raw)
    if (not url.hostname or url.username is not None or not RELEASE_PATH.fullmatch(url.path)
            or any(part in (".", "..") for part in url.path.split("/"))
            or not re.fullmatch(r"[A-Za-z0-9.-]+", url.hostname) or url.port == 0):
        raise ValueError("--index-url must use a canonical /.../index.json path")
    return url.hostname, url.port or 443, url.path.removesuffix("index.json")


def verify_remote(origin, tls, entry):
    host, port, index_directory = origin
    path = entry["download_url"]
    connection = http.client.HTTPSConnection(host, port, timeout=8, context=tls)
    try:
        connection.request("GET", index_directory + path, headers={"Accept-Encoding": "identity"})
        with connection.getresponse() as response:
            if response.status != 200:
                raise ValueError(f"{path}: HTTP {response.status}")
            if response.getheader("Content-Encoding", "identity").strip().lower() != "identity":
                raise ValueError(f"{path}: server did not return raw identity bytes")
            size = entry["size_bytes"]
            data = response.read(size + 1)
            if len(data) != size:
                raise ValueError(f"{path}: published byte length differs from the index")
            if hashlib.sha256(data).hexdigest() != entry["raw_sha256"]:
                raise ValueError(f"{path}: published digest differs from the index")
    finally:
        connection.close()


def sign_published(args):
    if not args.key_args:
        raise ValueError("use --official or explicit --verify-key to verify history and the final index")
    if bool(args.history) == args.initial_release:
        raise ValueError("supply the complete signed --history or explicitly select --initial-release")
    if not 1 <= args.sequence <= (1 << 53) - 1:
        raise ValueError("official sequence is outside the index protocol range")
    origin = release_origin(args.index_url)
    out = args.out.parent.resolve(strict=True) / args.out.name
    if out.exists() or out.is_symlink():
        raise ValueError("--out must be a new file")
    known = {}
    releases = {}
    with tempfile.TemporaryDirectory(prefix=".rigpanel-sign-", dir=out.parent) as temp:
        scratch = Path(temp)
        candidate = scratch / "index.json"
        candidate.write_bytes(read_bounded(args.tree / "index.json", INDEX_LIMIT))
        payload = inspect_index(args.cli, candidate, args.index_url)
        if (set(json.loads(candidate.read_bytes())) != {"payload"} or
                set(payload) != {"index_schema_version", "plugins"}):
            raise ValueError("sign-published requires an unsigned `build` candidate index")

        for history in args.history:
            candidate.write_bytes(read_bounded(history, INDEX_LIMIT))
            published, stamp = inspect_index(
                args.cli, candidate, args.index_url, args.key_args, with_stamp=True
            )
            sequence = stamp["sequence"]
            if args.sequence <= sequence:
                raise ValueError("official sequence must increase beyond all supplied publication history")
            digest = stamp["message_sha256"]
            if releases.setdefault(sequence, digest) != digest:
                raise ValueError("history has conflicting official payloads at the same sequence")
            for entry in published["plugins"]:
                identity = (entry["plugin_id"], entry["version"])
                if known.setdefault(identity, entry) != entry:
                    raise ValueError("history disagrees about a previously published plugin version")

        retired = set(args.retire)
        if retired - {f"{plugin_id}@{version}" for plugin_id, version in known}:
            raise ValueError("--retire must name an exact previously published plugin_id@version")
        remote_entries = {
            identity: entry
            for identity, entry in known.items()
            if RELEASE_ARTIFACT.fullmatch(entry["download_url"])
        }
        for entry in payload["plugins"]:
            identity = (entry["plugin_id"], entry["version"])
            if "@".join(identity) in retired:
                raise ValueError("candidate index still contains a retired plugin version")
            if identity in known and known[identity] != entry:
                raise ValueError("published plugin versions and artifact addresses are immutable")
            if not RELEASE_ARTIFACT.fullmatch(entry["download_url"]):
                raise ValueError("sign-published requires built relative artifact paths")
            verify_package(args.cli, args.tree, entry)
            remote_entries[identity] = entry
        tls = ssl.create_default_context()
        for identity in sorted(remote_entries):
            verify_remote(origin, tls, remote_entries[identity])

        payload.update(source_id="rigpanel", sequence=args.sequence)
        payload_path = scratch / "payload.json"
        payload_path.write_bytes(json_bytes(payload))
        candidate.write_bytes(run([
            args.cli, "plugin", "source", "sign", payload_path, args.index_url,
            args.key_id, args.signing_key,
        ]))
        inspect_index(args.cli, candidate, args.index_url, args.key_args)
        # A same-volume hard link publishes a complete file and cannot replace
        # work written by another release task, even if it races this process.
        os.link(candidate, out)
    print(f"Verified {len(remote_entries)} published artifacts; wrote signed index to {out}")


def validate_row(row):
    if not isinstance(row, dict) or set(row) - {"path", "min_rigpanel_version", "evidence_url"}:
        raise ValueError("unknown field in a [[plugin]] row")
    directory = row.get("path")
    if (not isinstance(directory, str) or not DIR.fullmatch(directory)
            or not isinstance(row.get("min_rigpanel_version"), str)):
        raise ValueError("each plugin needs a safe relative path and min_rigpanel_version")
    if "evidence_url" in row and not isinstance(row["evidence_url"], str):
        raise ValueError("evidence_url must be a public, model-level HTTPS address")
    return directory


def build(args):
    commit = Commit(args.repo, args.commit)
    rows = catalog(commit, args.config)
    candidate_ids = set(args.candidate_id)
    if any(not PLUGIN_ID.fullmatch(plugin_id) for plugin_id in candidate_ids):
        raise ValueError("--candidate-id must name a valid plugin ID")
    official = args.sequence is not None
    if official != (args.key_id is not None) or official != (args.signing_key is not None):
        raise ValueError("--sequence, --key-id and --signing-key must be supplied together")
    if official and not args.key_args:
        raise ValueError("official output requires --official or explicit --verify-key")
    if not official and args.key_args and not args.history:
        raise ValueError("--official or --verify-key without signing requires --history")
    requested = args.out.absolute()
    out = requested.parent.resolve(strict=True) / requested.name
    if out.exists() or out.is_symlink():
        raise ValueError("--out must be a new directory; existing publication files are never replaced")

    entries = {}
    known = {}
    with tempfile.TemporaryDirectory(prefix=".rigpanel-build-", dir=out.parent) as temp:
        scratch = Path(temp)
        tree = scratch / "tree"
        tree.mkdir()
        max_sequence = 0
        releases = {}
        for historical in args.history:
            if args.key_args:
                payload, stamp = inspect_index(
                    args.cli, historical / "index.json", args.index_url, args.key_args,
                    with_stamp=True,
                )
                sequence = stamp["sequence"]
                digest = stamp["message_sha256"]
                if releases.setdefault(sequence, digest) != digest:
                    raise ValueError("history has conflicting official payloads at the same sequence")
                max_sequence = max(max_sequence, sequence)
            else:
                payload = inspect_index(args.cli, historical / "index.json", args.index_url)
                max_sequence = max(max_sequence, payload.get("sequence", 0))
            for entry in payload["plugins"]:
                identity = (entry["plugin_id"], entry["version"])
                if identity in known and known[identity][0] != entry:
                    raise ValueError("history disagrees about a previously published plugin version")
                known[identity] = (entry, verify_package(args.cli, historical, entry))
        if official and args.sequence <= max_sequence:
            raise ValueError("official sequence must increase beyond all supplied publication history")
        retired = set(args.retire)
        if retired - {f"{plugin_id}@{version}" for plugin_id, version in known}:
            raise ValueError("--retire must name an exact previously published plugin_id@version")
        for identity, (entry, package) in known.items():
            if "@".join(identity) in retired:
                continue
            destination = tree.joinpath(*entry["download_url"].split("/"))
            destination.parent.mkdir(parents=True, exist_ok=True)
            shutil.copyfile(package, destination)
            entries[identity] = entry
            if len(entries) > ENTRY_LIMIT:
                raise ValueError("the active index exceeds 512 entries; retire old versions")

        for row in rows:
            directory = validate_row(row)
            package = scratch / (PurePosixPath(directory).name + ".rgp")
            fixture = scratch / "fixture.json"
            pack(commit, directory, package, fixture)
            metadata = json.loads(run([args.cli, "plugin", "source", "describe", package]))
            raw = hashlib.sha256(read_bounded(package, PACKAGE_LIMIT)).hexdigest()
            relative = f"artifacts/{commit.revision}/{raw}/{package.name}"
            status = "hardware_validated" if "evidence_url" in row else "offline_checked"
            entry = {
                **metadata, "download_url": relative, "min_rigpanel_version": row["min_rigpanel_version"],
                "verification_status": status,
            }
            if "evidence_url" in row:
                entry["evidence_url"] = row["evidence_url"]
            identity = (entry["plugin_id"], entry["version"])
            if identity in known:
                previous = known[identity][0]
                if all(value == previous.get(key) for key, value in entry.items()
                       if key != "download_url") and set(entry) == set(previous):
                    if identity not in entries:
                        raise ValueError("an active source row cannot also be retired")
                    destination = tree.joinpath(*previous["download_url"].split("/"))
                    check_final_package(
                        args.cli, destination, fixture,
                        candidate=entry["plugin_id"] in candidate_ids,
                    )
                    package.unlink()
                    continue
                raise ValueError("published plugin versions are immutable; bump the version")
            if identity in entries:
                raise ValueError("the current build repeats a plugin id and version")
            destination = tree.joinpath(*relative.split("/"))
            destination.parent.mkdir(parents=True, exist_ok=True)
            package.rename(destination)
            check_final_package(
                args.cli, destination, fixture,
                candidate=entry["plugin_id"] in candidate_ids,
            )
            entries[identity] = entry
            if len(entries) > ENTRY_LIMIT:
                raise ValueError("the new index including history exceeds 512 entries")

        payload = {"index_schema_version": 1, "plugins": [entries[key] for key in sorted(entries)]}
        index = tree / "index.json"
        if official:
            payload.update(source_id="rigpanel", sequence=args.sequence)
            input_path = scratch / "payload.json"
            input_path.write_bytes(json_bytes(payload))
            index.write_bytes(run([
                args.cli, "plugin", "source", "sign", input_path, args.index_url, args.key_id,
                args.signing_key,
            ]))
        else:
            index.write_bytes(json_bytes({"payload": payload}) + b"\n")
        inspect_index(args.cli, index, args.index_url, args.key_args if official else ())
        for plugin in payload["plugins"]:
            verify_package(args.cli, tree, plugin)
        if out.exists() or out.is_symlink():
            raise ValueError("--out appeared while building; will not replace it")
        tree.rename(out)
    print(f"Wrote {len(entries)} plugin entries to {out}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    actions = parser.add_subparsers(dest="action", required=True)
    compile_ = actions.add_parser("build", help="build a new, checked publication tree")
    compile_.add_argument("--repo", type=Path, default=Path("."))
    compile_.add_argument("--commit", required=True)
    compile_.add_argument("--config", default="source.toml")
    compile_.add_argument("--out", type=Path, required=True)
    compile_.add_argument("--history", type=Path, action="append", default=[])
    compile_.add_argument("--retire", metavar="PLUGIN_ID@VERSION", action="append", default=[])
    compile_.add_argument("--candidate-id", metavar="PLUGIN_ID", action="append", default=[])
    compile_.add_argument("--sequence", type=int)
    compile_.add_argument("--signing-key", type=Path)
    compile_.add_argument("--key-id")
    verify = actions.add_parser("verify-tree", help="check the exact indexed artifact files locally")
    verify.add_argument("tree", type=Path)
    publish = actions.add_parser("sign-published", help="verify served artifacts before signing an index")
    publish.add_argument("tree", type=Path)
    publish.add_argument("--out", type=Path, required=True)
    publish.add_argument("--sequence", type=int, required=True)
    publish.add_argument("--key-id", required=True)
    publish.add_argument("--signing-key", type=Path, required=True)
    publish.add_argument("--history", type=Path, action="append", default=[], metavar="INDEX_JSON")
    publish.add_argument("--retire", metavar="PLUGIN_ID@VERSION", action="append", default=[])
    publish.add_argument("--initial-release", action="store_true")
    for command in (compile_, verify, publish):
        command.add_argument("--cli", type=Path, required=True)
        command.add_argument("--index-url", required=True)
        trust = command.add_mutually_exclusive_group()
        trust.add_argument("--official", action="store_true")
        trust.add_argument("--verify-key", nargs=2, metavar=("KEY_ID", "PUBLIC_KEY_HEX"))
    args = parser.parse_args()
    try:
        args.cli = args.cli.resolve(strict=True)
        args.key_args = (
            ["--official"] if args.official else
            ["--verify-key", *args.verify_key] if args.verify_key else []
        )
        {"build": build, "verify-tree": verify_tree, "sign-published": sign_published}[args.action](args)
    except (OSError, ValueError, RuntimeError, http.client.HTTPException) as error:
        parser.exit(1, f"plugin-source: {error}\n")


if __name__ == "__main__":
    main()
