"""Offline checks for release inputs. Run python -B tools/test_release_boundary.py."""
import json
from hashlib import sha256
from pathlib import Path
import struct
import unittest
from unittest.mock import patch
import zlib

import notices
import package


class ReleaseBoundaryTests(unittest.TestCase):
    def test_public_sources(self):
        for path in (*package.PUBLIC_FILES, *package.VISUAL_SOURCES, *package.QQ_SOURCES,
                     *package.INSTALLER_SOURCES,
                     "crates/luma-codec/Cargo.toml", "crates/luma-codec/src/lib.rs",
                     "crates/luma-codec/src/ac4/toc.rs", "crates/luma-codec/src/dts/sync.rs",
                     "crates/luma-codec/src/ac4/acpl/huffman.rs", "crates/luma-codec/src/ac4/asf/layout.rs",
                     "crates/luma-codec/tests/ac4_ts.rs", "crates/luma-codec/src/ac4/swb.rs",
                     "crates/luma-codec/src/probe/wave.rs", "crates/luma-codec/src/source/raw_dts.rs",
                     "crates/luma-codec/src/ac4/aspx/tables.rs", "crates/luma-codec/tests/ac4_local.rs",
                     "crates/luma-codec/src/ac4/aspx/hf/noise.rs", "crates/luma-codec/src/probe_tests/ac4_pcm.rs",
                     "crates/luma-codec/src/container/mp4.rs", "crates/luma-codec/src/bin/luma-probe.rs",
                     "crates/luma-codec/src/dts/xll/frame.rs",
                     "src/session.rs", "crates/luma-core/src/lib.rs", "docs/verification-05.md",
                     "src/background.rs", "src/lyric_layer.rs", "docs/verification-08.md", "docs/verification-09.md", "docs/verification-10.md", "docs/verification-11.md",
                     "docs/verification-12.md", "docs/verification-13.md", "docs/verification-14.md", "docs/verification-15.md", "docs/verification-16.md", "docs/verification-17.md", "docs/verification-18.md", "docs/verification-19.md",
                     "build.rs", "DESIGN.md", "resources/luma.ico", "resources/luma-1024.png",
                     "src/update.rs", notices.FONT_NOTICE, *notices.FONT_FILES):
            package.check_source_path(package.ROOT, path)
        for path in package.INSTALLER_SOURCES:
            self.assertTrue((package.ROOT / path).is_file(), path)
        for path in ("tools/benchmark.py", "tools/compose-reference/test_compare.py",
                     "docs/home.png", "desktop/tauri.conf.json", "licenses/Apache-2.0.txt"):
            package.check_source_path(package.VENDOR, path)

    def test_committed_trees(self):
        # Only list committed paths and object IDs. No build or archive is needed.
        if not all((repo / ".git").exists() for repo in (package.ROOT, package.VENDOR)):
            self.skipTest("No Git checkout with submodule")
        tree = package.source_manifest(package.ROOT, "HEAD")
        self.assertIn("tools/package.py", tree)
        pinned = package.git(package.ROOT, "rev-parse", "HEAD:vendor/miuix").decode().strip()
        for revision in {pinned, "HEAD"}:
            tree = package.source_manifest(package.VENDOR, revision)
            self.assertTrue(set(notices.MIUIX_NOTICES) <= tree.keys())

    def test_reject_unapproved_sources(self):
        for path in ("other/src/lib.rs", "src/extra/README.md", "tools/unlisted.py",
                     "tools/subdir/package.py", "docs/other/README.md", "src/data.json",
                     "src/../tools/package.py", "tools/Package.py", "vendor/extra/Cargo.toml",
                     "crates/luma-installer/resources/luma.ico", "crates/luma-installer/notes.txt",
                     "crates/luma-installer/src/data.json", "crates/luma-installer/tools/build.rs",
                     "crates/luma-installer/uninstaller/build.log",
                     "crates/luma-codec/tests/audio.wav", "crates/luma-codec/tests/stream.mp4",
                     "crates/luma-codec/src/probe/sample.wav", "crates/luma-codec/src/source/input.dts",
                     "crates/luma-codec/src/source/input.dts.rs", "crates/luma-codec/src/probe/scan.py",
                     "crates/luma-codec/other.txt", "crates/luma-codec/src/ac4/aspx/input.bin",
                     "crates/luma-codec/src/ac4/acpl/etsi.zip", "crates/luma-codec/src/ac4/asf/input.ts",
                     "crates/luma-codec/src/dts/xll/input.bin", "crates/luma-codec/src/dts/xll/notes.txt",
                     "resources/luma-icon.py", "resources/other.png", "resources/notes.txt",
                     "resources/fonts/extra.ttf", "resources/fonts/notes.md"):
            with self.subTest(path=path), self.assertRaises(ValueError):
                package.check_source_path(package.ROOT, path)

    def test_reject_local_data_even_if_committed(self):
        for repo in (package.ROOT, package.VENDOR):
            for path in ("tools/pkg/__init__.py", "tools/pkg/pyproject.toml", "other/code.py",
                         ".venv/lib.rs", "LumaData/index.rs", "src/STATE.json", "library.json",
                         "docs/trace.LoG.md", "docs/debug.log.1", "docs/archive.TAR.GZ",
                         "pkg.whl", "pkg.pyz", "pkg.egg", "pkg.zip", "data.sqlite-wal"):
                with self.subTest(repo=repo.name, path=path), self.assertRaises(ValueError):
                    package.check_source_path(repo, path)

    def test_selected_dependency_origins(self):
        for name, path in notices.LOCAL_MANIFESTS.items():
            notices.check_origin({"name": name, "source": None, "manifest_path": notices.ROOT / path})
        notices.check_origin({"name": notices.QM_CRATE, "source": notices.QM_SOURCE})
        notices.check_origin({"name": "example", "source": notices.CRATES_IO})
        for name, source in (("unlisted", None), ("miuix", None), ("miuix", notices.CRATES_IO),
                             ("luma-core", None), ("unlisted", "git+file:///example")):
            with self.subTest(name=name, source=source), self.assertRaises(ValueError):
                notices.check_origin({"name": name, "source": source,
                                      "manifest_path": notices.ROOT / "Cargo.toml"})

    def test_unapproved_local_dependency_stops_notice_collection(self):
        metadata = {"workspace_members": [], "packages": [
            {"name": "extra", "version": "1", "source": None},
        ]}
        with patch.object(notices, "cargo", side_effect=[json.dumps(metadata), "extra v1"]), \
                patch.object(notices, "files_for") as collect, \
                self.assertRaisesRegex(ValueError, "Unexpected dependency source for extra"):
            notices.generate(qm_notice="YAQMC/qm-api-rs GPL-3.0-or-later")
        collect.assert_not_called()

    def test_local_notices_use_only_verified_files(self):
        miuix = dict(name="miuix", version="0.1.0", license="GPL-3.0-only", license_file=None,
                     source=None, repository=None, manifest_path=notices.ROOT / "vendor/miuix/Cargo.toml")
        files = {f"vendor/miuix/{path}": f"committed {path}".encode()
                 for path in notices.MIUIX_NOTICES}
        files[notices.QM_NOTICE] = b"YAQMC/qm-api-rs GPL-3.0-or-later"
        files[notices.AC4_NOTICE] = (notices.ROOT / notices.AC4_NOTICE).read_bytes()
        files[notices.FONT_NOTICE] = (notices.ROOT / notices.FONT_NOTICE).read_bytes()
        files["vendor/miuix/licenses/local.log"] = b"unapproved"
        with patch.object(notices, "dependencies", return_value=({"version": "1"}, [miuix])), \
                patch.object(Path, "read_text", side_effect=AssertionError("working tree read")):
            text, _, _, _, missing = notices.generate(source_files=files)
            self.assertFalse(missing)
            self.assertNotIn("unapproved", text)
            self.assertIn("OxideAV/oxideav-ac4", text)
            self.assertIn("oxideav-ac4 0.0.11", text)
            self.assertIn("ETSI TS 103 190-1 V1.4.1", text)
            self.assertIn("ts_10319001v010401p0.zip", text)
            self.assertIn("ETSI TS 102 114 V1.6.1", text)
            self.assertIn("ADPCM and HF VQ", text)
            self.assertIn(files[notices.AC4_NOTICE].decode().replace("\r\n", "\n").strip(), text)
            self.assertIn("MiSans 4.003", text)
            self.assertIn(files[notices.FONT_NOTICE].decode("utf-8-sig").replace("\r\n", "\n").strip(), text)
            for path in notices.MIUIX_NOTICES:
                self.assertIn(f"committed {path}", text)
            del files["vendor/miuix/LICENSE"]
            with self.assertRaisesRegex(ValueError, "Missing source notice"):
                notices.generate(source_files=files)

    def test_missing_or_modified_ac4_notice_stops_release(self):
        files = {notices.QM_NOTICE: b"YAQMC/qm-api-rs GPL-3.0-or-later"}
        with patch.object(notices, "dependencies", return_value=({"version": "1"}, [])):
            with self.assertRaisesRegex(ValueError, "Missing source notice"):
                notices.generate(source_files=files)
            files[notices.AC4_NOTICE] = b"MIT License\nCopyright (c) 2026\n"
            with self.assertRaisesRegex(ValueError, "oxideav-ac4"):
                notices.generate(source_files=files)

    @staticmethod
    def installer_payload(version="0.11.6", manifest=None):
        files = {"LumaMusic.exe": b"MZapp", "Uninstall.exe": b"MZuninstall",
                 "README.md": b"readme", "LICENSE": b"license",
                 "THIRD_PARTY_NOTICES.txt": b"notices"}
        if manifest is None:
            manifest = {"schema": 1, "name": "Luma Music", "version": version,
                        "files": [{"name": name, "size": len(data),
                                   "sha256": sha256(data).hexdigest()} for name, data in files.items()]}
        files[package.PAYLOAD_MANIFEST] = json.dumps(manifest, indent=2).encode()
        archive = bytearray(package.PAYLOAD_MAGIC + struct.pack("<II", 1, len(files)))
        for name, data in files.items():
            name = name.encode()
            compressed = zlib.compress(data, 9)
            archive += struct.pack("<H", len(name)) + name
            archive += struct.pack("<QQ", len(data), len(compressed)) + sha256(data).digest()
            archive += compressed
        return bytes(archive), files

    def test_installer_payload_parsing(self):
        archive, files = self.installer_payload()
        image = b"MZ" + b"LUMAINST\x01\x00\x00" + b"\0" * 64 + archive + b"trailer"
        self.assertEqual(package.read_installer_payload(image), files)
        corrupt = bytearray(image)
        corrupt[len(b"MZ") + len(b"LUMAINST") + 3 + 64 + len(archive) - 1] ^= 0xFF
        with self.assertRaisesRegex(ValueError, "Expected one embedded installer payload, found 0"):
            package.read_installer_payload(bytes(corrupt))
        with self.assertRaisesRegex(ValueError, "found 2"):
            package.read_installer_payload(image + archive)

    def test_installer_payload_manifest_checks(self):
        _, files = self.installer_payload()
        manifest = json.loads(files[package.PAYLOAD_MANIFEST])
        manifest["files"][0]["size"] += 1
        archive, _ = self.installer_payload(manifest=manifest)
        with self.assertRaisesRegex(ValueError, "does not match LumaMusic.exe"):
            package.read_installer_payload(b"MZ" + archive)
        manifest["schema"] = 2
        manifest["files"][0]["size"] -= 1
        archive, _ = self.installer_payload(manifest=manifest)
        with self.assertRaisesRegex(ValueError, "Unexpected installer payload manifest"):
            package.read_installer_payload(b"MZ" + archive)
        manifest["schema"] = 1
        manifest["files"].pop()
        archive, _ = self.installer_payload(manifest=manifest)
        with self.assertRaisesRegex(ValueError, "Unexpected installer payload manifest"):
            package.read_installer_payload(b"MZ" + archive)


if __name__ == "__main__":
    unittest.main()
