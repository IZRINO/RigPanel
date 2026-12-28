"""Generate the offline notice and About summary for the Windows x64 release."""

import argparse
from collections import Counter
from hashlib import sha256
import json
from pathlib import Path
import re
import subprocess
import sys


ROOT = Path(__file__).resolve().parents[1]
TARGET = "x86_64-pc-windows-msvc"
PRODUCTS = ("rigpanel-desktop", "rigpanel-cli", "rigpanel-worker")
CRATES_IO_SOURCES = {
    "registry+https://github.com/rust-lang/crates.io-index",
    "sparse+https://index.crates.io/",
}
SUMMARY_CRATES = (
    "gpui-kit", "gpui-component", "gpui", "mlua", "serde", "ureq", "windows",
)
LEGAL_NAME = re.compile(
    r"^(?:licen[sc]es?|copying|copyright|notice|unlicense|legal|third[-_ ]party)"
    r"(?:[^a-z]|$)", re.IGNORECASE,
)
COPYRIGHT = re.compile(
    r"\b(?:SPDX-FileCopyrightText:|Copyright\s*(?:\([cC]\)|©)?)[ \t]+"
    r"(?:\d{4}|©|\(\w+\))[^\r\n]*", re.IGNORECASE,
)


def release_graph(offline):
    cargo = ["cargo"]

    def run(command):
        args = cargo + command + ["--locked"]
        if offline:
            args.append("--offline")
        return subprocess.check_output(args, cwd=ROOT, encoding="utf-8")

    meta = json.loads(run(["metadata", "--format-version", "1", "--filter-platform", TARGET]))
    packages = {package["id"]: package for package in meta["packages"]}
    nodes = {node["id"]: node for node in meta["resolve"]["nodes"]}
    roots = [package["id"] for package in packages.values()
             if package["id"] in meta["workspace_members"] and package["name"] in PRODUCTS]
    if len(roots) != len(PRODUCTS):
        raise ValueError("Expected the desktop, CLI, and worker workspace release packages")

    # Cargo metadata includes features selected by workspace development dependencies.
    # Cross-check the package identities using the same package selection and target
    # as the release build. A proc-macro's normal dependencies are host inputs.
    reachable = set()
    pending = roots.copy()
    while pending:
        package_id = pending.pop()
        if package_id in reachable:
            continue
        reachable.add(package_id)
        pending.extend(dep["pkg"] for dep in nodes[package_id]["deps"]
                       if any(kind["kind"] != "dev" for kind in dep["dep_kinds"]))
    identities = {}
    aliases = {}
    for package_id in reachable:
        package = packages[package_id]
        identity = package["name"], package["version"], package["source"] or ""
        if identity in identities:
            raise ValueError(f"Multiple Cargo packages share release identity {identity}")
        identities[identity] = package
        aliases.setdefault(identity[:2], []).append(identity)

    def resolve_tree_identity(display):
        name, version, *rest = display.split(maxsplit=2)
        candidates = aliases.get((name, version.removeprefix("v")), ())
        if len(candidates) == 1:
            return candidates[0]
        # Cargo displays nondefault sources in parentheses, with Git revisions
        # abbreviated. The default registry does not carry a source suffix.
        location = rest[0].removesuffix(" (proc-macro)") if rest else ""
        if location == "(proc-macro)":
            location = ""
        matches = []
        for key in candidates:
            source = key[2]
            if source.startswith("git+") and location.startswith("(") and location.endswith(")"):
                url, _, rev = location[1:-1].rpartition("#")
                base, full_rev = source.removeprefix("git+").rsplit("#", 1)
                if base == url and rev and full_rev.startswith(rev):
                    matches.append(key)
            elif source in CRATES_IO_SOURCES and not location:
                matches.append(key)
        if len(matches) != 1:
            raise ValueError(f"Cannot identify Cargo release source for {display}")
        return matches[0]

    def tree(edges):
        command = ["tree", "--target", TARGET, "--edges", edges,
                   "--prefix", "none", "--format", "{p}|{f}"]
        for product in PRODUCTS:
            command.extend(["-p", product])
        result = {}
        for line in filter(None, run(command).splitlines()):
            identity, features = line.split("|", 1)
            key = resolve_tree_identity(identity)
            result.setdefault(key, set()).update(filter(None, features.removesuffix(" (*)").split(",")))
        return result

    active = tree("normal,build")
    runtime = tree("normal,no-proc-macro")
    if not runtime.keys() <= active.keys():
        raise ValueError("Target-only dependency graph contains a non-release package")
    version = next(packages[root]["version"] for root in roots
                   if packages[root]["name"] == "rigpanel-desktop")
    workspace = set(meta["workspace_members"])
    return version, {
        key: (identities[key], "Target" if key in runtime else "Build / proc-macro", active[key])
        for key in sorted(active) if identities[key]["id"] not in workspace
    }


def md(value):
    return value.replace("|", r"\|").replace("\n", " ")


class Notices:
    def __init__(self, evidence, graph):
        self.evidence = evidence
        self.graph = graph
        self.texts = {}

    def source(self, key, filename):
        package = self.graph[key][0]
        source = package["source"]
        name, version, _ = key
        if source in CRATES_IO_SOURCES:
            return f"https://docs.rs/crate/{name}/{version}/source/{filename}"
        if source and source.startswith("git+"):
            repository, rev = source[4:].split("#", 1)
            directory = Path(package["manifest_path"]).parent
            root = Path(subprocess.check_output(
                ["git", "rev-parse", "--show-toplevel"], cwd=directory, encoding="utf-8"
            ).rstrip("\r\n"))
            actual_rev = subprocess.check_output(
                ["git", "rev-parse", "HEAD"], cwd=directory, encoding="utf-8"
            ).strip()
            if actual_rev != rev:
                raise ValueError(f"Git checkout differs from the locked source for {name} {version}")
            path = (directory.resolve().relative_to(root.resolve()) / filename).as_posix()
            return f"{repository.split('?')[0].removesuffix('.git')}/blob/{rev}/{path}"
        raise ValueError(f"Unreviewed source for {name} {version}: {source}")

    def text(self, name, url, data):
        original = data.decode("utf-8-sig")
        normalized = original.replace("\r\n", "\n").replace("\r", "\n")
        if not normalized.strip():
            raise ValueError(f"Empty license text: {url}")
        digest = sha256(normalized.encode("utf-8")).hexdigest()[:16]
        previous = self.texts.setdefault(digest, normalized)
        if previous != normalized:
            raise ValueError(f"Conflicting notice texts for {digest}")
        return f"[`{md(name)}`]({url}) [↗](#text-{digest})", normalized

    def crate_file(self, key, filename):
        root = Path(self.graph[key][0]["manifest_path"]).parent.resolve()
        path = (root / filename).resolve()
        if not path.is_relative_to(root):
            raise ValueError(f"License path escapes the package: {key}, {filename}")
        return self.text(filename, self.source(key, filename), path.read_bytes())

    def original(self, filename):
        source = self.evidence["originals"][filename]
        data = (ROOT / "third-party" / filename).read_bytes()
        if sha256(data).hexdigest() != source["sha256"]:
            raise ValueError(f"Original differs from reviewed source: {filename}")
        label = source.get("label", filename.rsplit("/", 1)[-1])
        return self.text(label, source["url"], data)

    def crate(self, key, package, use):
        name, version, _ = key
        folder = Path(package["manifest_path"]).parent
        supplemental = self.evidence["packages"].get(f"{name}@{version}", {})
        license_id = package["license"]
        if not license_id:
            raise ValueError(f"{name} {version}: missing SPDX expression; review the upstream license")
        files = {path.name for path in folder.iterdir() if path.is_file() and LEGAL_NAME.match(path.name)}
        if package["license_file"]:
            files.add(package["license_file"])
        files.update(supplemental.get("files", []))
        files.difference_update(supplemental.get("separate", []))
        texts = [self.crate_file(key, path) for path in sorted(files)]
        texts.extend(self.original(path) for path in supplemental.get("originals", []))
        if not texts:
            raise ValueError(f"{name} {version}: missing license text; pin the matching upstream evidence")
        source = f"[Published source]({self.source(key, 'Cargo.toml')})"
        if package["repository"]:
            source += f" · [Upstream]({package['repository']})"
        owners = {item.group().strip() for _, text in texts for item in COPYRIGHT.finditer(text)
                  if not any(placeholder in item.group().casefold()
                             for placeholder in ("<year>", "[yyyy]", "<copyright holders>",
                                                 "[name of copyright owner]"))}
        attribution = " · ".join(md(owner) for owner in sorted(owners) if len(owner) < 350)
        if not attribution:
            authors = [author.split(" <", 1)[0] for author in package["authors"]]
            attribution = "Declared authors: " + md(", ".join(authors)) if authors else "See source notices"
        legal = " · ".join(link for link, _ in texts)
        note = supplemental.get("note")
        if note:
            legal += f" · {md(note)}"
        return f"| `{name}` | `{version}` | `{md(license_id)}` | {use} | {source} | {attribution} | {legal} |"

    def component_package(self, reference):
        name, version = reference.split("@", 1)
        matches = [key for key in self.graph if key[:2] == (name, version)]
        if len(matches) != 1:
            raise ValueError(f"Review component source: {reference} is absent or ambiguous")
        return matches[0]

    def component(self, item):
        required = item.get("requires")
        if required:
            key = self.component_package(required["package"])
            _, _, features = self.graph[key]
            if not set(required.get("features", [])) <= features or set(required.get("forbidden", [])) & features:
                raise ValueError(f"Review component {item['name']}: release features changed for {key[0]}")
        if "version_file" in item:
            root = Path(self.graph[key][0]["manifest_path"]).parent
            version = json.loads((root / item["version_file"]).read_text(encoding="utf-8"))["version"]
            if version != item["version"]:
                raise ValueError(f"Review component {item['name']}: bundled version changed")
        texts = [self.original(path) for path in item.get("originals", [])]
        texts.extend(self.crate_file(self.component_package(ref["package"]), ref["path"])
                     for ref in item.get("files", []))
        links = " · ".join(link for link, _ in texts)
        label = " ".join(filter(None, (item["name"], item["version"])))
        return (f"### {label}\n\n"
                f"{item['license']} · {item['use']}\n\n{item['note']}\n\n{links}")

    def render(self, version):
        counts = Counter(use for _, use, _ in self.graph.values())
        lines = [
            "# Third-party notices",
            "",
            f"RigPanel {version} for Windows 10 / 11 x64",
            "",
            "The inventory covers the default-feature desktop and CLI release build on "
            f"`{TARGET}`. Cargo metadata supplies package and source identity. "
            "The locked, target-specific Cargo tree selects the active dependencies and excludes development dependencies.",
            "",
            f"Cargo dependencies: {len(self.graph)} total, {counts['Target']} target and "
            f"{counts['Build / proc-macro']} build or procedural macro only. "
            "Target records describe the dependency graph. Link optimization may omit unused code.",
            "",
            "License expressions retain the upstream spelling. References beside each source link locate the "
            "matching license or notice reproduced below. The texts retain their original wording.",
            "",
            "## Native code, bundled assets and installer",
            "",
        ]
        lines.extend(self.component(item) + "\n" for item in self.evidence["components"])
        lines.extend([
            "## Cargo dependency inventory",
            "",
            "| Package | Version | Manifest license | Use | Source | Copyright / attribution | License and notice texts |",
            "| --- | --- | --- | --- | --- | --- | --- |",
        ])
        lines.extend(self.crate(key, package, use)
                     for key, (package, use, _) in self.graph.items())
        lines.extend(["", "## License and notice texts", ""])
        for digest, text in sorted(self.texts.items()):
            runs = re.findall(r"~+", text)
            fence = "~" * max(3, 1 + max(map(len, runs), default=0))
            lines.extend([f"### Text `{digest}`", "", fence,
                          text.removesuffix("\n"), fence, ""])
        summary = []
        for crate in SUMMARY_CRATES:
            summary.extend(f"{name}\t{pkg_version}\t{package['license']}"
                           for (name, pkg_version, _), (package, use, _) in self.graph.items()
                           if name == crate and use == "Target")
        summary.extend(f"{item['name']}\t{item['version']}\t{item['license']}"
                       for item in self.evidence["components"] if item.get("summary"))
        print(f"Cargo: {len(self.graph)} third-party packages "
              f"({counts['Target']} target, {counts['Build / proc-macro']} build/proc-macro). "
              f"Original texts: {len(self.texts)}. About summary: {len(summary)} rows.")
        return {
            "THIRD_PARTY_NOTICES.md": "\n".join(lines),
            "THIRD_PARTY_SUMMARY.tsv": "\n".join(summary) + "\n",
        }


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="fail if the committed outputs are stale")
    parser.add_argument("--offline", action="store_true", help="use Cargo's offline mode")
    args = parser.parse_args()
    try:
        version, graph = release_graph(args.offline)
        evidence = json.loads((ROOT / "third-party" / "evidence.json").read_text(encoding="utf-8"))
        outputs = Notices(evidence, graph).render(version)
        stale = []
        for name, text in outputs.items():
            path = ROOT / name
            encoded = text.encode("utf-8")
            if not args.check:
                path.write_bytes(encoded)
            elif not path.is_file() or path.read_bytes() != encoded:
                stale.append(name)
        if stale:
            raise ValueError(f"Regenerate {', '.join(stale)} with python scripts/generate-third-party-notices.py")
    except (OSError, ValueError, KeyError, subprocess.CalledProcessError) as error:
        print(f"Third-party notices: {error}", file=sys.stderr)
        return 1
    return 0


if __name__ == "__main__":
    sys.exit(main())
