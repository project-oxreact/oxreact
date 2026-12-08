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
from unittest.mock import patch

from installer_process import run_captured, start


class InstallerProcessTests(unittest.TestCase):
    def test_windows_powershell_gets_native_module_paths(self):
        env = {"PsModulePath": "pwsh7-modules", "OX_TEST_SIGNED_FILE": "setup.exe"}
        with patch.dict(os.environ, env, clear=True), patch("subprocess.Popen") as spawn:
            for source in (None, env):
                start("Start Windows PowerShell", ["powershell.exe"], env=source)
                self.assertEqual(spawn.call_args.kwargs["env"], {"OX_TEST_SIGNED_FILE": "setup.exe"})
            start("Start PowerShell 7", ["pwsh"], env=env)
            self.assertEqual(spawn.call_args.kwargs["env"]["PsModulePath"], "pwsh7-modules")

    def run_fixture(self, tmp, script, step):
        sdk = Path(tmp) / "Windows Kits/10/bin/10.0.1/x64"
        sdk.mkdir(parents=True)
        (sdk / "signtool.exe").touch()
        env = dict(os.environ, RUNNER_TEMP=tmp, GITHUB_ACTIONS="true")
        env.pop("PROGRAMFILES(X86)", None)  # os.environ uppercases Windows keys.
        env["ProgramFiles(x86)"] = tmp
        script += """
try { & ./scripts/check-windows-installer.ps1 }
catch { [Console]::Error.WriteLine($_.Exception.Message); exit 1 }
"""
        return run_captured(["pwsh", "-NoProfile", "-NonInteractive", "-Command", script],
                            step=step, env=env, timeout=10)

    @unittest.skipUnless(shutil.which("pwsh"), "requires PowerShell")
    def test_failed_creation_keeps_original_error_during_cleanup(self):
        with tempfile.TemporaryDirectory() as tmp:
            # Stand in for the process supervisor. No signing or store commands run.
            script = """
function python {
    $global:LASTEXITCODE = switch ($args[2]) {
        'Create the current-user signing key' { 7 }
        'Remove current-user signing key' { 9 }
        'Remove fixture certificate from machine trust' { throw 'Touched unused trust store' }
        default { 0 }
    }
}
"""
            result = self.run_fixture(tmp, script, "Simulate failed creation and failed cleanup")
            self.assertEqual(result.returncode, 1)
            self.assertIn(b"Create the current-user signing key failed (7)", result.stderr)
            self.assertIn(b"Remove current-user signing key failed (9)", result.stdout)
            self.assertNotIn(b"Touched unused trust store", result.stdout)
            self.assertEqual(list(Path(tmp).glob("ox-sign-*")), [])

    @unittest.skipUnless(shutil.which("pwsh"), "requires PowerShell")
    def test_certutil_adds_and_removes_the_same_fixture_certificate(self):
        # Keep the test certificate in memory and record both store operations.
        script = """
$key = [Security.Cryptography.RSA]::Create(2048)
$request = [Security.Cryptography.X509Certificates.CertificateRequest]::new(
    'CN=Test', $key, 'SHA256', [Security.Cryptography.RSASignaturePadding]::Pkcs1)
$cert = $request.CreateSelfSigned([DateTimeOffset]::UtcNow.AddMinutes(-1), [DateTimeOffset]::UtcNow.AddMinutes(1))
function python {
    $global:LASTEXITCODE = 0
    if ($args[2] -eq 'Create the current-user signing key') {
        [IO.File]::WriteAllBytes($env:OX_TEST_PUBLIC_CERT, $cert.RawData)
    }
    if ($args[4] -eq 'certutil.exe') {
        $cmd = ($args[5..($args.Count - 1)] -join '|').Replace($env:OX_TEST_PUBLIC_CERT, '<file>')
        Write-Host ('store command ' + $cmd.Replace($cert.Thumbprint, '<thumbprint>'))
    }
}
"""
        with tempfile.TemporaryDirectory() as tmp:
            result = self.run_fixture(tmp, script, "Check certutil import and cleanup arguments")
        self.assertEqual(result.returncode, 0, result.stderr)
        commands = [line for line in result.stdout.splitlines() if line.startswith(b"store command ")]
        self.assertEqual(commands, [b"store command -f|-addstore|Root|<file>",
                                    b"store command -delstore|Root|<thumbprint>"])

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
