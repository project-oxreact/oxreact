# SPDX-License-Identifier: MIT
"""Regression checks for the installer fixture's process deadlines and CI guard."""
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time
import unittest

from installer_process import run_captured


class InstallerProcessTests(unittest.TestCase):
    @unittest.skipUnless(shutil.which("pwsh"), "requires PowerShell")
    def test_signing_fixture_refuses_to_start_outside_ci(self):
        env = os.environ.copy()
        env.pop("RUNNER_TEMP", None)  # The guard must run before fixture setup.
        env.pop("GITHUB_ACTIONS", None)
        for value in (None, "false", "TRUE"):
            with self.subTest(value=value):
                if value is not None:
                    env["GITHUB_ACTIONS"] = value
                result = run_captured(["pwsh", "-NoProfile", "-NonInteractive", "-Command",
                                       "try { & ./scripts/check-windows-installer.ps1 } "
                                       "catch { [Console]::Error.WriteLine($_.Exception.Message); exit 1 }"],
                                      step=f"Check CI guard with GITHUB_ACTIONS={value}", env=env, timeout=10)
                self.assertEqual(result.returncode, 1)
                self.assertIn(b"changes the machine trust store and runs only on CI runners", result.stderr)
                self.assertEqual(result.stdout, b"")

    def test_parent_exit_is_enough_even_if_descendant_keeps_output(self):
        with tempfile.TemporaryDirectory() as tmp:
            release = Path(tmp) / "release"
            done = Path(tmp) / "child-exited"
            child = """import pathlib, sys, time
release, done = map(pathlib.Path, sys.argv[1:])
deadline = time.monotonic() + 10
while not release.exists() and time.monotonic() < deadline:
    time.sleep(.05)
done.touch()
"""
            parent = ("import subprocess,sys; subprocess.Popen([sys.executable, '-c', "
                      f"{child!r}, *sys.argv[1:]], stdout=sys.stdout, stderr=sys.stderr); print('done')")
            try:
                result = run_captured([sys.executable, "-c", parent, str(release), str(done)],
                                      step="Run parent with a long-lived descendant", timeout=4)
                self.assertEqual((result.returncode, result.stdout.strip()), (0, b"done"))
                self.assertFalse(done.exists(), "capture waited for the descendant")
            finally:
                release.touch()
                deadline = time.monotonic() + 5
                while not done.exists() and time.monotonic() < deadline:
                    time.sleep(.05)
                self.assertTrue(done.exists(), "descendant did not exit")

    def test_timeout_names_step_and_lists_processes(self):
        helper = Path(__file__).with_name("installer_process.py")
        job = subprocess.run([sys.executable, str(helper), "stuck signing tool", "1",
                              sys.executable, "-c", "import time; time.sleep(30)"],
                             capture_output=True, text=True, timeout=20)
        self.assertNotEqual(job.returncode, 0)
        self.assertIn("stuck signing tool: timeout; running processes", job.stdout)
        self.assertIn("stuck signing tool exceeded 1s", job.stderr)
        self.assertIn("python", job.stdout.lower())


if __name__ == "__main__":
    unittest.main()
