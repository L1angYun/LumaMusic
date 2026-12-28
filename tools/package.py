"""Build both release archives from a clean git checkout on Windows x64.

Requires Python 3.11+, git and the populated Cargo cache for the target.
A new output directory is required. The user's installation is never traversed.
"""
import argparse
from hashlib import sha256
from io import BytesIO
import json
import os
from pathlib import Path, PurePosixPath
import subprocess
import sys
from time import gmtime
import tomllib
from zipfile import ZipFile, ZipInfo, ZIP_DEFLATED

sys.dont_write_bytecode = True
import notices

ROOT = Path(__file__).resolve().parents[1]
VENDOR = ROOT / "vendor/miuix"
BINARY_FILES = {"LumaMusic.exe", "README.md", "LICENSE", "THIRD_PARTY_NOTICES.txt"}
# Keep the two backends paired even when a whole scene is absent from the ZIP.
SCENE_SHADERS = (
    "aurora", "cover_field", "ink", "kaleido", "lens", "prism", "ripple", "spectrum_city",
)
VISUAL_SOURCES = (
    "src/app.rs", "src/catalog.rs", "src/immersive.rs", "src/player.rs", "src/shell.rs",
    "src/scenes.rs", "src/visuals.rs", "src/dxvisuals.rs", "src/visuals.glsl", "src/visuals.wgsl",
    "src/appearance.rs", "src/glass.rs", "src/reactive.rs", "src/scene_picker.rs", "src/vinyl.rs",
    "src/water.rs",
    *(f"src/scenes/{scene}.{ext}" for scene in SCENE_SHADERS for ext in ("glsl", "wgsl")),
)


def git(root, *args):
    return subprocess.check_output(["git", *args], cwd=root)


def check_checkout(head, vendor):
    for repo, commit in ((ROOT, head), (VENDOR, vendor)):
        if git(repo, "rev-parse", "HEAD").strip().decode() != commit:
            raise SystemExit(f"Expected {repo.name} at {commit}")
        if git(repo, "status", "--porcelain", "--untracked-files=normal",
               "--ignore-submodules=none"):
            raise SystemExit(f"Commit or save changes before packaging {repo.name}")


def source_entries(repo, commit, prefix):
    # Read the commit, never the working directory, to exclude local data.
    data = git(repo, "-c", "core.autocrlf=false", "-c", "core.eol=lf",
               "archive", "--format=zip", commit)
    with ZipFile(BytesIO(data)) as archive:
        for f in archive.infolist():
            if f.is_dir():
                continue
            rel = PurePosixPath(f.filename)
            parts = {v.lower() for v in rel.parts}
            if (rel.is_absolute() or "\\" in f.filename or ":" in f.filename
                    or parts & {"..", ".git", "lumadata", "target", "checks", "dist"}
                    or rel.suffix.lower() in {".apk", ".exe", ".key", ".pfx", ".mp3", ".flac"}):
                raise ValueError(f"Unexpected source entry {rel}")
            yield prefix + f.filename, archive.read(f)


def release_binary(env):
    # Cargo configuration may redirect a build into a target-specific folder.
    # Never pick up a stale executable left over from a different invocation.
    target = ROOT / "target"
    messages = subprocess.check_output(
        ["cargo", "build", "--locked", "--offline", "--release",
         "--package", notices.APP, "--bin", notices.APP,
         "--target-dir", str(target), "--message-format=json-render-diagnostics"],
        cwd=ROOT, env=env, encoding="utf-8",
    )
    executables = []
    for line in messages.splitlines():
        event = json.loads(line)
        if (event.get("reason") == "compiler-artifact"
                and event["target"]["name"] == notices.APP and event.get("executable")):
            executables.append(Path(event["executable"]))
    if len(executables) != 1 or executables[0] not in {
        target / "release/luma-music.exe",
        target / notices.TARGET / "release/luma-music.exe",
    }:
        raise ValueError(f"Unexpected Cargo release executable(s): {executables}")
    return executables[0].read_bytes()


def package(file, entries, timestamp):
    expected = {}
    with ZipFile(file, "x") as out:
        for name, data in sorted(entries):
            if name in expected:
                raise ValueError(f"Repeated path {name}")
            info = ZipInfo(name, timestamp)
            info.create_system = 3
            info.external_attr = 0o100644 << 16
            out.writestr(info, data, compress_type=ZIP_DEFLATED, compresslevel=9)
            expected[name] = sha256(data).digest()
    with ZipFile(file) as check:
        if set(check.namelist()) != set(expected):
            raise ValueError(f"Unexpected ZIP entries in {file}")
        for name, digest in expected.items():
            if sha256(check.read(name)).digest() != digest:
                raise ValueError(f"Corrupt entry {name}")
    return sha256(file.read_bytes()).hexdigest()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("output", type=Path)
    output = parser.parse_args().output.resolve()
    if output.exists():
        raise SystemExit("Choose a new output directory")
    head = git(ROOT, "rev-parse", "HEAD").strip().decode()
    vendor = git(ROOT, "rev-parse", f"{head}:vendor/miuix").strip().decode()
    check_checkout(head, vendor)
    timestamp = gmtime(int(git(ROOT, "log", "-1", "--format=%ct", head)))[:6]
    version = tomllib.loads(git(ROOT, "show", f"{head}:Cargo.toml").decode())["package"]["version"]
    name = f"LumaMusic-{version}"
    source = list(source_entries(ROOT, head, f"{name}/"))
    source.extend(source_entries(VENDOR, vendor, f"{name}/vendor/miuix/"))
    files = dict(source)
    for required in ("Cargo.lock", *notices.FIRST_PARTY.values(), "LICENSE",
                     "README.md", "src/main.rs", *VISUAL_SOURCES, "crates/luma-core/src/lib.rs",
                     "crates/luma-core/src/qm_catalog.rs", notices.QM_NOTICE, "tools/notices.py",
                     "tools/package.py", "tools/licenses/MPL-2.0.txt",
                     "vendor/miuix/Cargo.toml", "vendor/miuix/src/lib.rs",
                     "vendor/miuix/LICENSE", "vendor/miuix/NOTICE",
                     "vendor/miuix/licenses/Apache-2.0.txt"):
        if not files.get(f"{name}/{required}"):
            raise ValueError(f"Missing source entry {required}")
    license_file = files[f"{name}/LICENSE"]
    if (b"GNU GENERAL PUBLIC LICENSE" not in license_file
            or b"Version 3, 29 June 2007" not in license_file
            or b"END OF TERMS AND CONDITIONS" not in license_file):
        raise ValueError("Missing or incomplete GPL v3 license text")
    qm_notice = files[f"{name}/{notices.QM_NOTICE}"].decode("utf-8-sig").rstrip("\r\n")
    # Keep local checkout names out of diagnostic strings in shipped builds.
    # A caller supplying their own toolchain flags controls remapping.
    env = os.environ.copy()
    if "CARGO_ENCODED_RUSTFLAGS" not in env and "RUSTFLAGS" not in env:
        env["CARGO_ENCODED_RUSTFLAGS"] = f"--remap-path-prefix={ROOT}=."
    if " " not in str(ROOT):
        for option in ("CFLAGS", "CXXFLAGS"):
            target_flags = f"{option}_x86_64_pc_windows_msvc"
            if option not in env and target_flags not in env:
                env[target_flags] = f"/experimental:deterministic /pathmap:{ROOT}=."
    executable = release_binary(env)
    license_text, count, _, _, missing = notices.generate(qm_notice=qm_notice)
    if missing:
        raise SystemExit(f"Missing third-party notices: {missing}")
    binary = {
        "LumaMusic.exe": executable,
        "README.md": files[f"{name}/README.md"],
        "LICENSE": license_file,
        "THIRD_PARTY_NOTICES.txt": license_text.encode("utf-8"),
    }
    if set(binary) != BINARY_FILES or not binary["LumaMusic.exe"].startswith(b"MZ"):
        raise ValueError("Unexpected binary release data")
    check_checkout(head, vendor)
    output.mkdir(parents=True)
    sums = []
    for suffix, entries in [("windows-x64", binary.items()), ("source", source)]:
        file = output / f"{name}-{suffix}.zip"
        digest = package(file, entries, timestamp)
        sums.append(f"{digest}  {file.name}\n")
    (output / "SHA256SUMS.txt").write_text("".join(sums), encoding="ascii", newline="\n")
    print(f"Build {head} with miuix {vendor}, {count} dependencies")
    print("".join(sums), end="")


if __name__ == "__main__":
    main()
