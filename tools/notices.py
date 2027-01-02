"""Generate Windows x64 notices from an already populated Cargo cache.

Run on Windows x64 with Python 3.10+ and the same Cargo configuration as the
release build: python tools/notices.py checks/third-party.txt
"""

import argparse
from hashlib import sha256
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
    "luma-codec": "crates/luma-codec/Cargo.toml",
}
LOCAL_MANIFESTS = {**FIRST_PARTY, "miuix": "vendor/miuix/Cargo.toml"}
MIUIX_NOTICES = ("LICENSE", "NOTICE", "licenses/Apache-2.0.txt")
MPL_NOTICE = "tools/licenses/MPL-2.0.txt"
AC4_NOTICE = "crates/luma-codec/LICENSE-oxideav-ac4.txt"
# Upstream oxideav-ac4 0.0.11 LICENSE, normalized to UTF-8 with LF.
AC4_LICENSE_SHA256 = "4ecae6b086e0d2663c8629e7d3d7ab7d8b39958e8853f9e1371159499a0c3bf2"
FONT_FILES = (
    "resources/fonts/MiSans-Regular.ttf",
    "resources/fonts/MiSans-Medium.ttf",
    "resources/fonts/MiSans-Bold.ttf",
)
FONT_NOTICE = "resources/fonts/MiSans-LICENSE.txt"
CRATES_IO = "registry+https://github.com/rust-lang/crates.io-index"
QM_NOTICE = "docs/qm-api-notices.md"
QM_CRATE = "qqmusic-api"
QM_VERSION = "0.1.0"
QM_REPO = "https://github.com/YAQMC/qm-api-rs"
QM_REV = "0245f09606b559005835724e3af0a83b0afe5cb1"
QM_SOURCE = f"git+{QM_REPO}?rev={QM_REV}#{QM_REV}"
QM_LICENSE = "GPL-3.0-or-later"
# UTF-8 with LF line endings and a final newline, independent of Git autocrlf.
QM_TEXTS = {
    "LICENSE": "3972dc9744f6499f0f9b2dbf76696f2ae7ad8af9b23dde66d6af86c9dfb36986",
    "THIRD_PARTY_NOTICES.md": "42f3f0a8b443e1609bb1cd5aaf4f4116db22ddb79f52c6db42db5061ef110d9f",
}
ALLOC_REPO = "https://github.com/dropbox/rust-alloc-no-stdlib"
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


def check_qm_dependency(packages):
    # Cargo.lock and metadata both identify Git dependencies by resolved commit.
    matches = [(p["version"], p.get("source")) for p in packages if p["name"] == QM_CRATE]
    if matches != [(QM_VERSION, QM_SOURCE)]:
        raise ValueError(f"Expected exactly one {QM_CRATE} {QM_VERSION} at {QM_REPO}@{QM_REV}")


def check_origin(package):
    """Check selected packages before opening any dependency files."""
    name, source = package["name"], package["source"]
    if name in LOCAL_MANIFESTS:
        expected = ROOT / LOCAL_MANIFESTS[name]
        if source is not None or Path(package["manifest_path"]).resolve() != expected:
            raise ValueError(f"Unexpected local manifest for {name}")
    elif source != (QM_SOURCE if name == QM_CRATE else CRATES_IO):
        raise ValueError(f"Unexpected dependency source for {name}")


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
        check_origin(package)
        if name in FIRST_PARTY:
            if package["id"] not in members or package["license"] != "GPL-3.0-only":
                raise ValueError(f"Unexpected first-party package {name}")
            local[name] = package
        else:
            third_party.append(package)
    for name in FIRST_PARTY:
        if name not in local:
            raise ValueError(f"Missing workspace package {name} in {APP} dependency tree")
    if not any(package["name"] == "miuix" for package in third_party):
        raise ValueError(f"Missing miuix in {APP} dependency tree")
    check_qm_dependency(third_party)
    return local[APP], third_party


def read_text(path, source_files=None):
    if source_files is None:
        if path.is_relative_to(ROOT) and path.resolve() != path:
            raise ValueError(f"Redirected local notice: {path}")
        body = path.read_text(encoding="utf-8-sig")
    else:
        # Release builds must use the verified commit, including local licenses.
        relative = path.relative_to(ROOT).as_posix()
        if relative not in source_files:
            raise ValueError(f"Missing source notice: {relative}")
        body = source_files[relative].decode("utf-8-sig").replace("\r\n", "\n")
    body = body.rstrip("\n")
    if not body.strip() or "\0" in body:
        raise ValueError(f"Empty or binary notice: {path}")
    return body


def files_for(package, source_files=None):
    root = Path(package["manifest_path"]).parent
    if package["name"] == "miuix":
        # Never enumerate an installed working tree for local notices.
        if package["license_file"] and package["license_file"] not in MIUIX_NOTICES:
            raise ValueError("Review miuix license declaration")
        return {name: read_text(ROOT / "vendor/miuix" / name, source_files)
                for name in MIUIX_NOTICES}
    files = set()
    if package["license_file"]:
        files.add(root / package["license_file"])
    if package["name"] == QM_CRATE:
        if package["license"] != QM_LICENSE or package["repository"] != QM_REPO:
            raise ValueError(f"Review {QM_CRATE} upstream attribution and license")
        # Both files live at the root of the pinned Cargo Git dependency.
        files.update(root / filename for filename in QM_TEXTS)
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
    if package["name"] == QM_CRATE:
        for filename, expected in QM_TEXTS.items():
            if sha256((texts[filename] + "\n").encode("utf-8")).hexdigest() != expected:
                raise ValueError(f"Unexpected {QM_CRATE} {filename} at {QM_REV}")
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


def generate(*, qm_notice=None, source_files=None):
    # In-tree adaptations are not separate Cargo dependencies. Release
    # packaging supplies the exact notices from the source archive.
    if qm_notice is None:
        qm_notice = read_text(ROOT / QM_NOTICE, source_files)
    if "YAQMC/qm-api-rs" not in qm_notice or QM_LICENSE not in qm_notice:
        raise ValueError(f"Missing qm-api-rs origin or license in {QM_NOTICE}")
    ac4_license = read_text(ROOT / AC4_NOTICE, source_files)
    if sha256((ac4_license + "\n").encode("utf-8")).hexdigest() != AC4_LICENSE_SHA256:
        raise ValueError(f"Unexpected oxideav-ac4 license in {AC4_NOTICE}")
    font_notice = read_text(ROOT / FONT_NOTICE, source_files)
    if "MiSans" not in font_notice or "Xiaomi" not in font_notice:
        raise ValueError(f"Invalid MiSans license in {FONT_NOTICE}")
    app, packages = dependencies()
    texts = {font_notice: 1}
    entries = []
    references = {}
    allocator_license = None
    for package in packages:
        name, version = package["name"], package["version"]
        files = files_for(package, source_files)
        standalone = any("/" not in path and path.lower().startswith(
            ("license", "licence", "unlicense", "copying")) for path in files)
        if not standalone and not package["license_file"]:
            files.update(source_notice(package))
        links = []
        for path, body in files.items():
            number = texts.setdefault(body, len(texts) + 1)
            links.append(f"  [{number}] {path}")
            # alloc-stdlib is a subcrate of this repository. Its published
            # archive omits the root license. BSD texts include named owners.
            if ((name, version, path) == ("alloc-no-stdlib", "3.0.0", "LICENSE")
                    and package["repository"] == ALLOC_REPO and package["license"] == "BSD-3-Clause"
                    and "Copyright (c) 2016 Dropbox, Inc." in body):
                allocator_license = f"[{number}] {name} {version}/{path}"
            for license_id, (crate, filename, marker) in SHARED.items():
                if (name, path) == (crate, filename) and marker in body:
                    references[license_id] = f"[{number}] {name} {version}/{path}"
        entries.append((package, links, standalone or bool(package["license_file"])))

    # Symphonia crates include individual source headers and refer to the
    # standard Mozilla license. Bundle that text for offline distributions.
    if any(pkg["license"] == "MPL-2.0" for pkg in packages):
        mpl = read_text(ROOT / MPL_NOTICE, source_files).strip()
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
        "Adapted source | oxideav-ac4 0.0.11 | MIT",
        "https://github.com/OxideAV/oxideav-ac4",
        "luma-codec uses ASF Huffman, scale-factor band and noise tables,",
        "QMF coefficients and A-SPX material adapted from this project.",
        ac4_license,
        "",
        "AC-4 | ETSI TS 103 190-1 V1.4.1 and TS 103 190-2 V1.3.1",
        "Additional scale-factor bands, coupling parameters and channel",
        "matrices follow the specification. A-CPL Huffman codewords use",
        "the normative electronic attachment ts_10319001v010401p0.zip.",
        "https://www.etsi.org/deliver/etsi_ts/103100_103199/10319001/01.04.01_60/",
        "",
        "DTS Core and DTS-HD | ETSI TS 102 114 V1.6.1",
        "Huffman and synthesis tables follow Annex D, with the D65 and",
        "D129 symbols cross-checked against V1.2.1. The ADPCM and HF VQ",
        "entries were measured from synthetic test signals using FFmpeg",
        "dca as a local reference. No FFmpeg code is bundled here.",
        "",
        "Bundled font | MiSans 4.003 (Regular, Medium, Bold) | Xiaomi MiSans Font License",
        "Copyright © 2020-2023 Beijing Xiaomi Mobile Software Co.,Ltd. All Rights Reserved.",
        "https://hyperos.mi.com/font/",
        "Unmodified font files are embedded in Luma Music for interface text.",
        f"License text | {FONT_NOTICE}",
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
        if package["source"] == CRATES_IO:
            lines.append(f"  https://crates.io/crates/{name}/{version}")
        if package["repository"]:
            lines.append(f"  {package['repository']}")
        if name == QM_CRATE:
            lines.extend([
                "  Copyright | YAQMC/qm-api-rs contributors",
                f"  Upstream source | {QM_REPO}/tree/{QM_REV}",
                f"  Upstream notices | {QM_REPO}/blob/{QM_REV}/THIRD_PARTY_NOTICES.md",
            ])
        lines.extend(links)
        if not standalone:
            options = re.split(r"[\s()/]+", license_id or "")
            ref = next((key for key in references if key in options), None)
            if ((name, version) == ("alloc-stdlib", "0.3.0") and allocator_license
                    and package["repository"] == ALLOC_REPO and license_id == "BSD-3-Clause"):
                lines.append(f"  Shared BSD-3-Clause text: {allocator_license}")
                shared += 1
            elif ref:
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
