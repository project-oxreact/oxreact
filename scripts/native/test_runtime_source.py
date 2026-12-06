# SPDX-License-Identifier: MIT
"""Run with python3 -B scripts/native/test_runtime_source.py."""
import json
from pathlib import Path
import tarfile
import tempfile
import unittest

import runtime_source as release


class RuntimeSourceTest(unittest.TestCase):
    def test_archive_is_reproducible_and_checks_its_generated_files(self):
        with tempfile.TemporaryDirectory() as workdir:
            work = Path(workdir)
            first, second = work / "a", work / "b"
            commit = release.git("rev-parse", "HEAD").decode().strip()
            release.build(commit, first)
            release.build(commit, second)
            archive, = first.glob("*.tar.gz")
            pin = json.loads((first / "runtime-source.json").read_text())
            self.assertEqual(archive.read_bytes(), (second / archive.name).read_bytes())
            self.assertEqual(release.sha256(archive), pin["sha256"])
            self.assertEqual(archive.stat().st_size, pin["size"])
            self.assertTrue(pin["url"].endswith(f"/v{pin['version']}/{archive.name}"))
            self.assertEqual((first / (archive.name + ".sha256")).read_text(),
                             f"{pin['sha256']}  {archive.name}\n")
            with tarfile.open(archive) as tar:
                files = {name.split("/", 1)[1] for name in tar.getnames() if "/" in name}
            for required in ("Cargo.lock", ".cargo/config.toml", "rust-toolchain.toml",
                             "THIRD_PARTY_NOTICES.txt", "crates/squark-host/build.rs",
                             "crates/squark-host/tests/native_windows.rs",
                             "vendor/rav1d/Cargo.toml", "vendor/avif-parse/Cargo.toml",
                             "vendor/stylo/PATCHES.md", "vendor/parley_engine/PATCHES.md",
                             "packages/@strange-quark/dom/dist/linux-menu.js"):
                self.assertIn(required, files)
            self.assertFalse(any(name.split("/")[0] in {"apps", "tests", "target", ".git"}
                                 or name.startswith("vendor/excalidraw/")
                                 or "node_modules" in name.split("/") for name in files))
            release.check(archive)

            extracted = work / "unpacked"
            release.extract(archive, extracted)
            source, = extracted.iterdir()
            properties = source / release.STYLO / "pregenerated/properties.rs"
            properties.write_text("// stale\n")
            bad = work / "stale.tar.gz"
            release.pack(source, bad)
            with self.assertRaisesRegex(ValueError, "stale pregenerated Stylo file: properties.rs"):
                release.check(bad)


if __name__ == "__main__":
    unittest.main()
