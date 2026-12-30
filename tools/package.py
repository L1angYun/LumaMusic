"""Build both release archives from a clean git checkout on Windows x64.

Requires Python 3.11+, git and the populated Cargo cache for the target.
A new output directory is required. The user's installation is never traversed.
"""
import argparse
from hashlib import sha1, sha256
from io import BytesIO
import json
import os
from pathlib import Path, PurePosixPath
import re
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
    "src/water.rs", "src/window_drag.rs",
    *(f"src/scenes/{scene}.{ext}" for scene in SCENE_SHADERS for ext in ("glsl", "wgsl")),
)
QQ_SOURCES = (
    "src/qq_native.rs", "src/qq_native_phone.rs", "src/qq_phone.rs", "src/qq_phone_stream.rs",
    "src/qq_browse.rs", "src/qq_charts.rs", "src/qq_ranks.rs", "src/qq_song_menu.rs", "src/qq_transport.rs", "src/qq_catalog_native.rs", "src/qq_account.rs",
    "src/qq_native_words.rs", "src/qq_song_words.rs", "src/qq_word_timing.rs",
    "src/qq_catalog_port.rs", "src/qq_text_import.rs", "src/qq_format_labels.rs",
    "src/qq_public_list.rs", "src/qq_own_library.rs",
    "src/qq_match_dialog.rs", "src/qq_report.rs", "src/qq_report_date.rs",
    "src/qq_search_tests.rs", "src/qqmeta.rs",
    "src/qq_stream.rs", "src/qq_lineup.rs", "src/qq_grant.rs", "src/qq_assistant.rs",
    "src/qq_home.rs", "src/qq_discovery.rs", "src/qq_feed.rs", "src/qq_cover.rs",
    "src/qqview.rs", "src/qq_collection.rs", "src/qq_personal.rs", "src/qq_local_words.rs",
)
# New project directories, build tools and file types require an explicit
# release decision. The pinned upstream submodule has its own layout.
PUBLIC_FILES = {
    ".gitignore", ".gitmodules", "Cargo.lock", *notices.FIRST_PARTY.values(),
    "LICENSE", "PRODUCT.md", "README.md", notices.MPL_NOTICE,
    "tools/package.py", "tools/notices.py", "tools/test_release_boundary.py",
}
PUBLIC_DIRECTORIES = {
    "src": {".rs", ".glsl", ".wgsl"},
    "src/scenes": {".glsl", ".wgsl"},
    "crates/luma-core/src": {".rs"},
    "docs": {".md"},
}
PRIVATE_DIRS = {
    ".git", ".ssh", ".gnupg", "checks", "dist", "lumadata", "target",
    "qqmusicweb", "ebwebview", "webview2", "browsermetrics", "user data", "qqmusic-apk-reverse",
    ".venv", "venv", "__pycache__", ".pytest_cache", ".mypy_cache", ".ruff_cache",
}
PRIVATE_EXTENSIONS = set("""
    apk exe key pem pfx p12 pkcs12 pk8 p8 der ppk jks keystore kdbx keychain keychain-db
    nupkg dmp dpapi db db-wal db-shm sqlite sqlite-wal sqlite-shm sqlite3 sqlite3-wal sqlite3-shm zip har
    pyc pyo pyd pyz whl egg tar tgz txz tbz tbz2 gz bz2 xz zst 7z rar log bak tmp jsonl ndjson
    mp3 mp2 flac wav wave aac m4a m4b alac aif aiff ape ogg oga opus wma wv
    mka mpa mpc mid midi ac3 eac3 dts dsf dff caf amr m4s mp4 m4v mkv avi mov webm wmv mpg mpeg flv
    mflac mgg qmc qmc0 qmc2 qmc3 qmcogg qmcflac ncm kgm vpr lrc qrc krc ttml m3u m3u8 pls cue xspf
""".split())
PRIVATE_NAME = re.compile(
    r"(?:^|[._-])(?:credentials?|secrets?|cookies?|tokens?|passwords?|sessions?|accounts?|"
    r"(?:(?:api|private)[._-]?)?keys?)"
    r"(?:\.(?:txt|json|ini|conf|toml|yaml|yml|xml|dat|db|bak))?$"
)
IMAGE_EXTENSIONS = {".png", ".jpg", ".jpeg", ".webp", ".bmp", ".gif", ".heic", ".avif", ".ico"}
MIUIX_IMAGES = {
    "desktop/assets/blur_test.webp", "desktop/assets/logo.png",
    "desktop/icons/icon.png", "desktop/icons/icon.ico",
}


def git(root, *args):
    return subprocess.check_output(["git", *args], cwd=root)


def check_checkout(head, vendor):
    for repo, commit in ((ROOT, head), (VENDOR, vendor)):
        if git(repo, "rev-parse", "HEAD").strip().decode() != commit:
            raise SystemExit(f"Expected {repo.name} at {commit}")
        if git(repo, "status", "--porcelain", "--untracked-files=normal",
               "--ignore-submodules=none"):
            raise SystemExit(f"Commit or save changes before packaging {repo.name}")


def check_qm_source(manifest, lock):
    spec = manifest.get("dependencies", {}).get(notices.QM_CRATE)
    if (not isinstance(spec, dict) or spec.get("git") != notices.QM_REPO
            or spec.get("rev") != notices.QM_REV):
        raise ValueError(f"Unexpected {notices.QM_CRATE} origin or revision in Cargo.toml")
    notices.check_qm_dependency(lock["package"])


def check_source_path(repo, path):
    rel = PurePosixPath(path)
    parts = {part.casefold() for part in rel.parts}
    name = rel.name.casefold()
    if (not parts or rel.is_absolute() or rel.as_posix() != path or "\\" in path or ":" in path
            or any(part.endswith((" ", ".")) for part in parts)
            or parts & PRIVATE_DIRS
            or any(part.endswith((".egg-info", ".dist-info")) for part in parts)
            or name in {"library.json", "settings.json", "state.json", "pyproject.toml", "setup.py",
                        "setup.cfg", "__init__.py", ".netrc", "_netrc", ".npmrc", ".pypirc", ".git-credentials",
                        "id_rsa", "id_dsa", "id_ecdsa", "id_ed25519", ".envrc"}
            or name.endswith(".env")
            or (name.startswith(".env.") and name not in {".env.example", ".env.sample"})
            or PRIVATE_NAME.search(name)
            or any(ext in PRIVATE_EXTENSIONS for ext in name.split(".")[1:])):
        raise ValueError(f"Unexpected source entry {path}")
    if repo == ROOT and path not in PUBLIC_FILES:
        if rel.suffix not in PUBLIC_DIRECTORIES.get(rel.parent.as_posix(), ()):
            raise ValueError(f"Unexpected source entry {path}")
    if repo == VENDOR and rel.suffix.casefold() == ".py":
        if rel.parent.as_posix() not in {"tools", "tools/compose-reference"}:
            raise ValueError(f"Unexpected upstream Python entry {path}")
    if repo == VENDOR and rel.is_relative_to("licenses") and path not in notices.MIUIX_NOTICES:
        raise ValueError(f"Review new upstream notice {path}")
    # miuix ships documentation screenshots, an example texture and app icons.
    if rel.suffix.casefold() in IMAGE_EXTENSIONS:
        screenshot = rel.parent == PurePosixPath("docs") and rel.suffix == ".png"
        if repo != VENDOR or not (path in MIUIX_IMAGES or screenshot):
            raise ValueError(f"Unexpected image in source archive: {path}")


def source_manifest(repo, commit):
    # git archive can silently omit export-ignored files. Compare with the full
    # committed tree, including nested crates, shaders and documentation.
    blobs = {}
    tree = git(repo, "ls-tree", "-rz", "--full-tree", commit)
    for record in tree.split(b"\0"):
        if not record:
            continue
        header, raw_path = record.split(b"\t", 1)
        mode, kind, oid = header.split()
        path = raw_path.decode("utf-8")
        if repo == ROOT and path == "vendor/miuix" and mode == b"160000":
            continue  # Independently checked using the pinned submodule commit.
        if kind != b"blob" or mode not in (b"100644", b"100755"):
            raise ValueError(f"Unsupported source entry {path}")
        check_source_path(repo, path)
        blobs[path] = oid.decode("ascii")
    return blobs


def source_entries(repo, commit, prefix):
    # Read the commit, never the working directory, to exclude local data.
    remaining = source_manifest(repo, commit)
    data = git(repo, "-c", "core.autocrlf=false", "-c", "core.eol=lf",
               "archive", "--format=zip", commit)
    with ZipFile(BytesIO(data)) as archive:
        for f in archive.infolist():
            if f.is_dir():
                continue
            oid = remaining.pop(f.filename, None)
            if not oid:
                raise ValueError(f"Unexpected source entry {prefix}{f.filename}")
            content = archive.read(f)
            # Git identifies a blob by hashing its type, byte length and contents.
            digest = sha256() if len(oid) == 64 else sha1(usedforsecurity=False)
            digest.update(f"blob {len(content)}\0".encode("ascii"))
            digest.update(content)
            if digest.hexdigest() != oid:
                raise ValueError(f"Changed source entry {prefix}{f.filename}")
            if re.search(rb"(?m)^-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----", content):
                raise ValueError(f"Private key in source entry {prefix}{f.filename}")
            yield prefix + f.filename, content
    if remaining:
        raise ValueError(f"Missing source entry {prefix}{min(remaining)}")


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
    manifest = tomllib.loads(git(ROOT, "show", f"{head}:Cargo.toml").decode())
    version = manifest["package"]["version"]
    name = f"LumaMusic-{version}"
    source = list(source_entries(ROOT, head, f"{name}/"))
    source.extend(source_entries(VENDOR, vendor, f"{name}/vendor/miuix/"))
    files = {path.removeprefix(f"{name}/"): data for path, data in source}
    for required in ("Cargo.lock", *notices.FIRST_PARTY.values(), "LICENSE",
                     "README.md", "src/main.rs", *VISUAL_SOURCES, "crates/luma-core/src/lib.rs",
                     "crates/luma-core/src/qm_catalog.rs", notices.QM_NOTICE, "tools/notices.py",
                     "tools/package.py", notices.MPL_NOTICE, *QQ_SOURCES,
                     "docs/qqmusic.md", "docs/qq-access.md", "docs/catalog.md",
                     "docs/verification-05.md", "docs/verification-06.md",
                     "vendor/miuix/Cargo.toml", "vendor/miuix/src/lib.rs",
                     *(f"vendor/miuix/{filename}" for filename in notices.MIUIX_NOTICES)):
        if not files.get(required):
            raise ValueError(f"Missing source entry {required}")
    check_qm_source(manifest, tomllib.loads(files["Cargo.lock"].decode("utf-8-sig")))
    license_file = files["LICENSE"]
    if (b"GNU GENERAL PUBLIC LICENSE" not in license_file
            or b"Version 3, 29 June 2007" not in license_file
            or b"END OF TERMS AND CONDITIONS" not in license_file):
        raise ValueError("Missing or incomplete GPL v3 license text")
    license_text, count, _, _, missing = notices.generate(source_files=files)
    if missing:
        raise SystemExit(f"Missing third-party notices: {missing}")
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
    binary = {
        "LumaMusic.exe": executable,
        "README.md": files["README.md"],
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
