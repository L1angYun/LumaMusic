"""Build the release archives and installer from a clean git checkout on Windows x64.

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
import struct
import subprocess
import sys
import tempfile
from time import gmtime
import tomllib
import zlib
from zipfile import ZipFile, ZipInfo, ZIP_DEFLATED

sys.dont_write_bytecode = True
import notices

ROOT = Path(__file__).resolve().parents[1]
VENDOR = ROOT / "vendor/miuix"
BINARY_FILES = {"LumaMusic.exe", "README.md", "LICENSE", "THIRD_PARTY_NOTICES.txt"}
PAYLOAD_MAGIC = b"LUMAINST"
PAYLOAD_FORMAT_VERSION = 1
PAYLOAD_MANIFEST = "install-manifest.json"
PAYLOAD_FILES = ("LumaMusic.exe", "Uninstall.exe", "README.md", "LICENSE", "THIRD_PARTY_NOTICES.txt")
PAYLOAD_NAMES = (*PAYLOAD_FILES, PAYLOAD_MANIFEST)
INSTALLER_SOURCES = (
    "crates/luma-installer/Cargo.toml", "crates/luma-installer/app.manifest",
    "crates/luma-installer/build.rs", "crates/luma-installer/build_support.rs",
    "crates/luma-installer/src/bin/luma-setup.rs", "crates/luma-installer/src/common/uninstall_core.rs",
    "crates/luma-installer/src/engine.rs", "crates/luma-installer/src/gui.rs",
    "crates/luma-installer/src/lib.rs", "crates/luma-installer/src/payload.rs",
    "crates/luma-installer/src/shell.rs", "crates/luma-installer/src/sys.rs",
    "crates/luma-installer/uninstaller/Cargo.toml", "crates/luma-installer/uninstaller/build.rs",
    "crates/luma-installer/uninstaller/src/main.rs",
)
# Keep the two backends paired even when a whole scene is absent from the ZIP.
SCENE_SHADERS = (
    "aurora", "cover_field", "ink", "kaleido", "lens", "prism", "ripple", "spectrum_city",
)
VISUAL_SOURCES = (
    "src/app.rs", "src/catalog.rs", "src/immersive.rs", "src/player.rs", "src/shell.rs",
    "src/scenes.rs", "src/visuals.rs", "src/dxvisuals.rs", "src/visuals.glsl", "src/visuals.wgsl",
    "src/appearance.rs", "src/glass.rs", "src/glass_gpu.rs", "src/glass.wgsl", "src/glass.glsl",
    "src/reactive.rs", "src/scene_picker.rs", "src/vinyl.rs",
    "src/water.rs", "src/window_drag.rs",
    *(f"src/scenes/{scene}.{ext}" for scene in SCENE_SHADERS for ext in ("glsl", "wgsl")),
)
QQ_SOURCES = (
    "src/qq_native.rs", "src/qq_native_phone.rs", "src/qq_phone.rs", "src/qq_phone_stream.rs",
    "src/qq_browse.rs", "src/qq_charts.rs", "src/qq_ranks.rs", "src/qq_song_menu.rs", "src/qq_transport.rs", "src/qq_catalog_native.rs", "src/qq_account.rs",
    "src/qq_native_words.rs", "src/qq_song_words.rs", "src/qq_word_timing.rs",
    "src/qq_catalog_port.rs", "src/qq_text_import.rs", "src/qq_format_labels.rs",
    "src/qq_public_list.rs", "src/qq_own_library.rs",
    "src/qq_match_dialog.rs",
    "src/qq_search_tests.rs", "src/qqmeta.rs",
    "src/qq_stream.rs", "src/qq_lineup.rs", "src/qq_grant.rs", "src/qq_download.rs",
    "src/qq_home.rs", "src/qq_discovery.rs", "src/qq_feed.rs", "src/qq_cover.rs",
    "src/qqview.rs", "src/qq_collection.rs", "src/qq_local_words.rs",
)
# New project directories, build tools and file types require an explicit
# release decision. The pinned upstream submodule has its own layout.
PUBLIC_FILES = {
    ".gitignore", ".gitmodules", "Cargo.lock", *notices.FIRST_PARTY.values(),
    "LICENSE", "PRODUCT.md", "README.md", notices.MPL_NOTICE, notices.AC4_NOTICE,
    "build.rs", "DESIGN.md",
    "tools/package.py", "tools/notices.py", "tools/test_release_boundary.py",
}
PUBLIC_DIRECTORIES = {
    "src": {".rs", ".glsl", ".wgsl"},
    "src/scenes": {".glsl", ".wgsl"},
    "crates/luma-core/src": {".rs"},
    "crates/luma-codec/src": {".rs"},
    "crates/luma-codec/src/bin": {".rs"},
    "crates/luma-codec/src/container": {".rs"},
    "crates/luma-codec/src/ac4": {".rs"},
    "crates/luma-codec/src/ac4/acpl": {".rs"},
    "crates/luma-codec/src/ac4/asf": {".rs"},
    "crates/luma-codec/src/ac4/aspx": {".rs"},
    "crates/luma-codec/src/ac4/aspx/hf": {".rs"},
    "crates/luma-codec/src/dts": {".rs"},
    "crates/luma-codec/src/dts/xll": {".rs"},
    "crates/luma-codec/src/probe": {".rs"},
    "crates/luma-codec/src/probe_tests": {".rs"},
    "crates/luma-codec/src/source": {".rs"},
    "crates/luma-codec/tests": {".rs"},
    "crates/luma-installer": {".rs", ".toml", ".manifest"},
    "crates/luma-installer/src": {".rs"},
    "crates/luma-installer/src/bin": {".rs"},
    "crates/luma-installer/src/common": {".rs"},
    "crates/luma-installer/uninstaller": {".rs", ".toml"},
    "crates/luma-installer/uninstaller/src": {".rs"},
    "docs": {".md"},
    "resources": {".ico", ".png"},
    "resources/fonts": {".ttf", ".txt"},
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
APP_IMAGES = {"resources/luma.ico", "resources/luma-1024.png", "resources/luma-256.png"}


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
    if repo == ROOT and rel.parent.as_posix() == "resources/fonts":
        if path not in {notices.FONT_NOTICE, *notices.FONT_FILES}:
            raise ValueError(f"Unexpected font entry {path}")
    if repo == VENDOR and rel.suffix.casefold() == ".py":
        if rel.parent.as_posix() not in {"tools", "tools/compose-reference"}:
            raise ValueError(f"Unexpected upstream Python entry {path}")
    if repo == VENDOR and rel.is_relative_to("licenses") and path not in notices.MIUIX_NOTICES:
        raise ValueError(f"Review new upstream notice {path}")
    # The application ships its own icon; miuix ships screenshots and icons.
    if rel.suffix.casefold() in IMAGE_EXTENSIONS:
        if repo == ROOT:
            if path not in APP_IMAGES:
                raise ValueError(f"Unexpected image in source archive: {path}")
        else:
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


def parse_installer_payload(image, start):
    """Parse one LUMAINST archive at `start`; return {name: bytes} or None."""
    position = start + len(PAYLOAD_MAGIC)
    try:
        version, count = struct.unpack_from("<II", image, position)
        position += 8
        if version != PAYLOAD_FORMAT_VERSION or not 0 < count <= len(PAYLOAD_NAMES):
            return None
        entries = {}
        for _ in range(count):
            (length,) = struct.unpack_from("<H", image, position)
            position += 2
            name = image[position:position + length].decode("utf-8")
            position += length
            raw_size, compressed_size = struct.unpack_from("<QQ", image, position)
            position += 16
            digest = image[position:position + 32]
            position += 32
            if (name in entries or name not in PAYLOAD_NAMES or raw_size == 0
                    or raw_size > 1 << 30 or compressed_size > raw_size + (1 << 16)):
                return None
            blob = image[position:position + compressed_size]
            if len(blob) != compressed_size:
                return None
            position += compressed_size
            decoder = zlib.decompressobj()
            data = decoder.decompress(blob, raw_size + 1)
            if (len(data) != raw_size or decoder.unconsumed_tail
                    or not decoder.eof or decoder.unused_data):
                return None
            if sha256(data).digest() != digest:
                return None
            entries[name] = data
        return entries
    except (struct.error, UnicodeDecodeError, zlib.error):
        return None


def read_installer_payload(image):
    """Return the verified embedded payload entries of a setup executable."""
    matches = []
    start = 0
    while True:
        index = image.find(PAYLOAD_MAGIC, start)
        if index < 0:
            break
        entries = parse_installer_payload(image, index)
        if entries is not None:
            matches.append(entries)
        start = index + 1
    if len(matches) != 1:
        raise ValueError(f"Expected one embedded installer payload, found {len(matches)}")
    entries = matches[0]
    if set(entries) != set(PAYLOAD_NAMES):
        raise ValueError(f"Unexpected installer payload entries: {sorted(entries)}")
    manifest = json.loads(entries[PAYLOAD_MANIFEST])
    files = manifest.get("files")
    if (manifest.get("schema") != 1 or manifest.get("name") != "Luma Music"
            or not isinstance(files, list)
            or [file.get("name") for file in files] != list(PAYLOAD_FILES)):
        raise ValueError("Unexpected installer payload manifest")
    for file in files:
        data = entries[file["name"]]
        if file.get("size") != len(data) or file.get("sha256") != sha256(data).hexdigest():
            raise ValueError(f"Installer payload manifest does not match {file['name']}")
    return entries


def release_installer(env, version, payload):
    """Build luma-setup.exe with `payload` embedded and compare the archive."""
    target = ROOT / "target"
    with tempfile.TemporaryDirectory(prefix="luma-installer-payload-") as directory:
        for name, data in payload.items():
            (Path(directory) / name).write_bytes(data)
        installer_env = {**env, "LUMA_PAYLOAD_DIR": directory}
        messages = subprocess.check_output(
            ["cargo", "build", "--locked", "--offline", "--release",
             "--manifest-path", str(ROOT / "crates/luma-installer/Cargo.toml"),
             "--package", "luma-installer", "--bin", "luma-setup",
             "--target-dir", str(target), "--message-format=json-render-diagnostics"],
            cwd=ROOT, env=installer_env, encoding="utf-8",
        )
    executables = []
    for line in messages.splitlines():
        event = json.loads(line)
        if (event.get("reason") == "compiler-artifact"
                and event["target"]["name"] == "luma-setup" and event.get("executable")):
            executables.append(Path(event["executable"]))
    if len(executables) != 1 or executables[0] not in {
        target / "release/luma-setup.exe",
        target / notices.TARGET / "release/luma-setup.exe",
    }:
        raise ValueError(f"Unexpected Cargo installer executable(s): {executables}")
    installer = executables[0].read_bytes()
    if not installer.startswith(b"MZ"):
        raise ValueError("Installer executable is not a PE image")
    entries = read_installer_payload(installer)
    for name, data in payload.items():
        if entries.get(name) != data:
            raise ValueError(f"Installer payload {name} does not match release data")
    manifest = json.loads(entries[PAYLOAD_MANIFEST])
    if manifest.get("version") != version:
        raise ValueError("Installer payload version does not match the release")
    if not entries["Uninstall.exe"].startswith(b"MZ"):
        raise ValueError("Embedded uninstaller is not a PE image")
    return installer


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
                     "crates/luma-codec/src/lib.rs", "crates/luma-codec/src/bin/luma-probe.rs",
                     "crates/luma-core/src/qm_catalog.rs", notices.QM_NOTICE, "tools/notices.py",
                     "tools/package.py", notices.MPL_NOTICE, notices.AC4_NOTICE, *QQ_SOURCES,
                     *INSTALLER_SOURCES,
                     "docs/qqmusic.md", "docs/qq-access.md", "docs/catalog.md",
                     "docs/verification-05.md", "docs/verification-06.md", "docs/verification-07.md",
                     "docs/verification-08.md", "docs/verification-09.md", "docs/verification-10.md", "docs/verification-11.md",
                     "docs/verification-12.md", "docs/verification-13.md", "docs/verification-14.md", "docs/verification-15.md", "docs/verification-16.md", "docs/verification-17.md", "docs/verification-18.md", "docs/verification-19.md", "build.rs", "DESIGN.md", "resources/luma.ico",
                     "src/update.rs", notices.FONT_NOTICE, *notices.FONT_FILES,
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
    installer = release_installer(env, version, binary)
    check_checkout(head, vendor)
    output.mkdir(parents=True)
    sums = []
    for suffix, entries in [("windows-x64", binary.items()), ("source", source)]:
        file = output / f"{name}-{suffix}.zip"
        digest = package(file, entries, timestamp)
        sums.append(f"{digest}  {file.name}\n")
    setup_name = f"{name}-windows-x64-setup.exe"
    (output / setup_name).write_bytes(installer)
    sums.insert(1, f"{sha256(installer).hexdigest()}  {setup_name}\n")
    (output / "SHA256SUMS.txt").write_text("".join(sums), encoding="ascii", newline="\n")
    print(f"Build {head} with miuix {vendor}, {count} dependencies")
    print("".join(sums), end="")


if __name__ == "__main__":
    main()
