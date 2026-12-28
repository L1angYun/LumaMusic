"""Generate Windows x64 notices from an already populated Cargo cache.

Run on Windows x64 with Python 3.10+ and the same Cargo configuration as the
release build: python tools/notices.py checks/third-party.txt
"""

import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys


ROOT = Path(__file__).resolve().parents[1]
TARGET = "x86_64-pc-windows-msvc"
APP = "luma-music"
FIRST_PARTY = {
    APP: "Cargo.toml",
    "luma-core": "crates/luma-core/Cargo.toml",
}
QM_NOTICE = "docs/qm-api-notices.md"
NOTICE = re.compile(
    r"(^|[-_.])(unlicen[cs]e|licen[cs]es?|notices?|copyright|copying|"
    r"patents|attribution|authors|ofl|ufl)([-_.]|$)", re.I
)


def cargo(command, *args):
    return subprocess.check_output(
        ["cargo", command, "--locked", "--offline", "--color", "never", *args],
        cwd=ROOT, encoding="utf-8",
        env={**os.environ, "CARGO_CACHE_RUSTC_INFO": "0"},
    )


def dependencies():
    # Metadata also contains inactive optional dependencies. Use the tree to
    # select the actual default-feature graph, including proc macros and builders.
    metadata = json.loads(cargo("metadata", "--format-version", "1",
                                "--filter-platform", TARGET))
    members = set(metadata["workspace_members"])
    index = {}
    for package in metadata["packages"]:
        key = (package["name"], package["version"])
        # An unrelated workspace member may introduce other sources. Fail
        # closed only if a package in the selected tree cannot be identified.
        index[key] = package if key not in index else None

    tree = cargo("tree", "--package", APP, "--target", TARGET, "--edges", "normal,build",
                 "--prefix", "none", "--format", "{p}")
    selected = set()
    for line in tree.splitlines():
        match = re.match(r"^(\S+) v(\S+)(?: |$)", line)
        if not match or match.groups() not in index:
            raise ValueError(f"Unrecognized cargo tree package: {line}")
        if index[match.groups()] is None:
            raise ValueError(f"Ambiguous package sources for {match.groups()}")
        selected.add(match.groups())

    # A path dependency (including vendor/miuix) can itself be a workspace
    # member. Only exclude our own packages, never their transitive dependencies.
    local = {}
    third_party = []
    for key in sorted(selected):
        package = index[key]
        name = package["name"]
        if (name in FIRST_PARTY and package["id"] in members
                and package["source"] is None
                and Path(package["manifest_path"]).resolve() == (ROOT / FIRST_PARTY[name]).resolve()):
            if package["license"] != "GPL-3.0-only":
                raise ValueError(f"Unexpected first-party license for {name}")
            local[name] = package
        else:
            third_party.append(package)
    for name in FIRST_PARTY:
        if name not in local:
            raise ValueError(f"Missing workspace package {name} in {APP} dependency tree")
    return local[APP], third_party


def read_text(path):
    body = path.read_text(encoding="utf-8-sig").rstrip("\n")
    if not body.strip() or "\0" in body:
        raise ValueError(f"Empty or binary notice: {path}")
    return body


def files_for(package):
    root = Path(package["manifest_path"]).parent
    files = set()
    if package["license_file"]:
        files.add(root / package["license_file"])
    if package["name"] == "miuix":
        # The vendor submodule also contains an independent desktop example.
        files.update([root / "LICENSE", root / "NOTICE"])
        files.update(p for p in (root / "licenses").rglob("*") if p.is_file())
        if root / "licenses/Apache-2.0.txt" not in files:
            raise ValueError("Missing miuix upstream Apache-2.0.txt")
    else:
        for folder, dirs, names in os.walk(root, onerror=raise_scan_error):
            dirs[:] = [d for d in dirs if d not in {
                ".git", "target", "tests", "examples", "benches", "docs"
            }]
            for name in names:
                path = Path(folder) / name
                if (NOTICE.search(name) and path.suffix.lower() != ".rs"
                        or path.parent.name.lower() == "licenses"
                        or path.parent.name == "fonts" and path.suffix == ".txt"):
                    files.add(path)

    texts = {}
    for path in sorted(files):
        if not path.resolve().is_relative_to(root.resolve()):
            raise ValueError(f"Notice outside crate directory: {path}")
        texts[path.relative_to(root).as_posix()] = read_text(path)
    return texts


def raise_scan_error(error):
    # os.walk otherwise silently drops folders it cannot read.
    raise error


def source_notice(package):
    """Preserve leading license comments when the crate omits a license file."""
    root = Path(package["manifest_path"]).parent
    for target in package["targets"]:
        if "lib" not in target["kind"]:
            continue
        source = Path(target["src_path"])
        if not source.resolve().is_relative_to(root.resolve()):
            raise ValueError(f"Library source outside crate directory: {source}")
        lines = []
        with source.open(encoding="utf-8-sig") as stream:
            for line in stream:
                if not line.startswith("//") or line.startswith(("//!", "///")):
                    break
                lines.append(line.rstrip("\r\n"))
        if "copyright" in " ".join(lines).lower():
            return {source.relative_to(root).as_posix() + " (header)": "\n".join(lines)}
    return {}


# These unmodified standard texts are already present in the selected graph.
# Only use a reference if Cargo explicitly declares that same license option.
SHARED = {
    "Apache-2.0": ("miuix", "licenses/Apache-2.0.txt", "Apache License"),
    "BSL-1.0": ("error-code", "LICENSE", "Boost Software License - Version 1.0"),
    "CC0-1.0": ("dunce", "LICENSE", "CC0 1.0 Universal"),
}


def generate(*, qm_notice=None):
    # The catalog models were adapted in-tree, so Cargo cannot list them.
    # Release packaging supplies the exact notice from the source archive.
    if qm_notice is None:
        qm_notice = read_text(ROOT / QM_NOTICE)
    if "YAQMC/qm-api-rs" not in qm_notice or "GPL-3.0-or-later" not in qm_notice:
        raise ValueError(f"Missing qm-api-rs origin or license in {QM_NOTICE}")
    app, packages = dependencies()
    texts = {}
    entries = []
    references = {}
    for package in packages:
        name, version = package["name"], package["version"]
        files = files_for(package)
        standalone = any("/" not in path and path.lower().startswith(
            ("license", "licence", "unlicense", "copying")) for path in files)
        if not standalone and not package["license_file"]:
            files.update(source_notice(package))
        links = []
        for path, body in files.items():
            number = texts.setdefault(body, len(texts) + 1)
            links.append(f"  [{number}] {path}")
            for license_id, (crate, filename, marker) in SHARED.items():
                if (name, path) == (crate, filename) and marker in body:
                    references[license_id] = f"[{number}] {name} {version}/{path}"
        entries.append((package, links, standalone or bool(package["license_file"])))

    # Symphonia crates include individual source headers and refer to the
    # standard Mozilla license. Bundle that text for offline distributions.
    if any(pkg["license"] == "MPL-2.0" for pkg in packages):
        mpl = (ROOT / "tools/licenses/MPL-2.0.txt").read_text(encoding="utf-8").strip()
        if "Mozilla Public License Version 2.0" not in mpl or "Exhibit B" not in mpl:
            raise ValueError("Invalid MPL-2.0 license text")
        number = texts.setdefault(mpl, len(texts) + 1)
        references["MPL-2.0"] = f"[{number}] https://www.mozilla.org/en-US/MPL/2.0/"

    lines = [
        f"Luma Music {app['version']} | Third-party notices",
        f"{TARGET} | {len(packages)} third-party normal and build dependencies",
        f"First-party packages | {', '.join(FIRST_PARTY)} | GPL-3.0-only (see LICENSE)",
        "",
        f"Adapted source | {QM_NOTICE}",
        qm_notice,
        "",
        "Cargo packages",
        "License declarations are reproduced from Cargo metadata.",
        "Numbers refer to the full texts or source notices collected below.",
        "Identical texts are printed once. Shared texts are explicitly labeled.",
        "",
    ]
    shared = 0
    missing = []
    for package, links, standalone in entries:
        name, version = package["name"], package["version"]
        license_id = package["license"]
        label = f"{name} {version}"
        lines.append(f"{label} | {license_id or package['license_file'] or 'UNDECLARED'}")
        if package["source"] == "registry+https://github.com/rust-lang/crates.io-index":
            lines.append(f"  https://crates.io/crates/{name}/{version}")
        if package["repository"]:
            lines.append(f"  {package['repository']}")
        lines.extend(links)
        if not standalone:
            options = re.split(r"[\s()/]+", license_id or "")
            ref = next((key for key in references if key in options), None)
            if ref:
                lines.append(f"  Shared {ref} text: {references[ref]}")
                shared += 1
            else:
                lines.append("  No standalone license text in the local package.")
                missing.append(label)
        if not license_id and not package["license_file"]:
            raise ValueError(f"No license declaration: {label}")
        lines.append("")

    lines.append("License and notice texts")
    for body, number in texts.items():
        lines.extend(["", f"----- [{number}] -----", body])
    return "\n".join(lines) + "\n", len(entries), len(texts), shared, missing


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    args = parser.parse_args()
    try:
        data, count, texts, shared, missing = generate()
        args.output.write_text(data, encoding="utf-8", newline="\n")
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.error(str(error))
    print(f"{count} crates, {texts} distinct texts, {shared} shared references.")
    if missing:
        print(f"No standalone license text for {len(missing)} crates "
              f"(including {missing[0]}). See the marked entries in {args.output}.",
              file=sys.stderr)


if __name__ == "__main__":
    main()
