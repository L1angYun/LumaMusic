"""Build both release archives from a clean git checkout on Windows x64.

Requires Python 3.11+, git and the populated Cargo cache for the target.
A new output directory is required. The user's installation is never traversed.
"""
import argparse
from hashlib import sha256
from io import BytesIO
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


def git(root, *args):
    return subprocess.check_output(["git", *args], cwd=root)


def source_entries(repo, commit, prefix):
    # Read the commit, never the working directory, to exclude local data.
    data = git(repo, "archive", "--format=zip", commit)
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
    for repo in (ROOT, VENDOR):
        if git(repo, "status", "--porcelain"):
            raise SystemExit(f"Commit or save changes before packaging {repo.name}")
    head = git(ROOT, "rev-parse", "HEAD").strip().decode()
    vendor = git(ROOT, "rev-parse", f"{head}:vendor/miuix").strip().decode()
    if git(VENDOR, "rev-parse", "HEAD").strip().decode() != vendor:
        raise SystemExit("The miuix submodule is at the wrong revision")
    timestamp = gmtime(int(git(ROOT, "log", "-1", "--format=%ct", head)))[:6]
    version = tomllib.loads(git(ROOT, "show", f"{head}:Cargo.toml").decode())["package"]["version"]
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
    subprocess.run(["cargo", "build", "--locked", "--offline", "--release",
                    "--target-dir", str(ROOT / "target")], cwd=ROOT, check=True, env=env)
    license_text, count, _, _, missing = notices.generate()
    if missing:
        raise SystemExit(f"Missing third-party notices: {missing}")
    binary = {
        "LumaMusic.exe": (ROOT / "target/release/luma-music.exe").read_bytes(),
        "README.md": git(ROOT, "show", f"{head}:README.md"),
        "LICENSE": git(ROOT, "show", f"{head}:LICENSE"),
        "THIRD_PARTY_NOTICES.txt": license_text.encode("utf-8"),
    }
    if set(binary) != BINARY_FILES or not binary["LumaMusic.exe"].startswith(b"MZ"):
        raise ValueError("Unexpected binary release data")
    name = f"LumaMusic-{version}"
    source = list(source_entries(ROOT, head, f"{name}/"))
    source.extend(source_entries(VENDOR, vendor, f"{name}/vendor/miuix/"))
    files = {entry for entry, _ in source}
    for required in ("Cargo.lock", "Cargo.toml", "LICENSE", "src/main.rs",
                     "vendor/miuix/Cargo.toml", "vendor/miuix/src/lib.rs"):
        if f"{name}/{required}" not in files:
            raise ValueError(f"Missing source entry {required}")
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
