"""Offline checks for release inputs. Run python -B tools/test_release_boundary.py."""
import json
from pathlib import Path
import unittest
from unittest.mock import patch

import notices
import package


class ReleaseBoundaryTests(unittest.TestCase):
    def test_public_sources(self):
        for path in (*package.PUBLIC_FILES, *package.VISUAL_SOURCES, *package.QQ_SOURCES,
                     "src/session.rs", "crates/luma-core/src/lib.rs", "docs/verification-05.md"):
            package.check_source_path(package.ROOT, path)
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
                     "src/../tools/package.py", "tools/Package.py", "vendor/extra/Cargo.toml"):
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
        files["vendor/miuix/licenses/local.log"] = b"unapproved"
        with patch.object(notices, "dependencies", return_value=({"version": "1"}, [miuix])), \
                patch.object(Path, "read_text", side_effect=AssertionError("working tree read")):
            text, _, _, _, missing = notices.generate(source_files=files)
            self.assertFalse(missing)
            self.assertNotIn("unapproved", text)
            for path in notices.MIUIX_NOTICES:
                self.assertIn(f"committed {path}", text)
            del files["vendor/miuix/LICENSE"]
            with self.assertRaisesRegex(ValueError, "Missing source notice"):
                notices.generate(source_files=files)


if __name__ == "__main__":
    unittest.main()
