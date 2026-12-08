# SPDX-License-Identifier: MIT
"""Exercise the Windows CLI and per-user installer in a disposable test app."""
from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import uuid

from installer_process import process_list, progress, run_captured, start, wait

cli, probe = (Path(p).resolve() for p in sys.argv[1:])
wine = os.environ.get("OX_TEST_WINE")
prefix = Path(os.environ["WINEPREFIX"]) if wine else None
launcher = [wine] if wine else []


def win(path):
    return "Z:" + str(path.resolve()).replace("/", "\\") if wine else str(path.resolve())


def launch(exe, *args):
    program = win(exe) if isinstance(exe, Path) else exe
    return [*launcher, program, *(win(a) if isinstance(a, Path) else a for a in args)]


def run(exe, *args, expect=0, **kwargs):
    res = run_captured(launch(exe, *args), **kwargs)
    if expect is not None and res.returncode != expect:
        raise AssertionError((exe, args, res.returncode, res.stdout[-3000:], res.stderr[-3000:]))
    return res.stdout.decode(errors="replace").strip()


def envdir(key):
    if not wine:
        return Path(os.environ[key])
    path = run("cmd.exe", "/d", "/c", f"echo %{key}%")
    assert path[:3].lower() == "c:\\", path
    return prefix / "drive_c" / path[3:].replace("\\", "/")


def wait_for(step, test, seconds=12):
    progress(step)
    end = time.monotonic() + seconds
    while not test():
        if time.monotonic() > end:
            process_list(step)
            raise TimeoutError(f"{step} exceeded {seconds}s")
        time.sleep(0.1)


@contextmanager
def hold(executable, ready, milliseconds):
    ready.unlink(missing_ok=True)
    p = start("Launch the probe that holds the installed executable",
              launch(executable, "--hold", ready, str(milliseconds)),
              stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    try:
        wait_for("Wait for the installed probe PID", lambda: ready.exists() and ready.stat().st_size > 0)
        yield ready.read_text()
    finally:
        if p.poll() is None:
            # Under Wine the Unix launcher can differ from the Windows process.
            if wine and ready.exists() and ready.read_text().isdigit():
                run("taskkill.exe", "/PID", ready.read_text(), "/F", expect=None, timeout=10)
            else:
                p.kill()
        progress("Wait for held probe to exit")
        wait(p, "Wait for held probe to exit", 10)


def sha(path):
    return hashlib.sha256(path.read_bytes()).digest()


def lifecycle(project):
    progress("Prepare isolated app, registry names and payload")
    token = uuid.uuid4().hex[:12]
    appid = f"org.example.ox{token}"
    scheme, other, ext = "ox" + token, "other" + token, "ox" + token
    classes = "HKCU\\Software\\Classes\\"
    arp = "HKCU\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\" + appid
    root = envdir("LOCALAPPDATA") / "Programs" / appid
    linkdir = envdir("APPDATA") / "Microsoft/Windows/Start Menu/Programs" / appid
    link = linkdir / "Test $9.lnk"
    installed = root / "current/app.exe"
    uninstaller = root / "current/uninstall.exe"
    ready = project / "ready"
    receipt = project / "launched"
    env = dict(os.environ, OX_NSIS_RELAUNCH_RECEIPT=win(receipt))
    web = project / "web"
    web.mkdir()
    (project / "licence.txt").write_text("Example licence")
    out = project / "output/user app.exe"
    project_config = project / "oxreact.config.json"
    cli_args = ["build", project, "--out", out, "--runtime", probe, "--dist", web, "--skip-app-build"]
    config = {"name": "fixture", "distribution": {"identifier": appid, "displayName": "Test $9",
              "publisher": 'Company "${NSISDIR}"', "licenseFile": "licence.txt"},
              "shell": {"urlSchemes": [scheme, other], "fileAssociations": [
                  {"name": "Test document", "extensions": [ext], "mimeType": "text/plain"}]}}
    signed = bool(os.environ.get("OX_TEST_SIGNTOOL"))

    def version(v):
        progress(f"Build and sign version {v}")
        config["distribution"]["version"] = v
        project_config.write_text(json.dumps(config))
        (web / "index.html").write_text(f"<title>Version {v}</title>")
        plan = json.loads(run(cli, *cli_args, "--dry-run"))
        assert plan["kind"] == "Nsis" and any(step[0] == "makensis" for step in plan["commands"])
        summary = run(cli, *cli_args)
        image = next((out.parent / "installers").glob(f"fixture-{v}-*-setup.exe"))
        assert f"{image.stat().st_size} bytes, windows-" in summary
        assert ("Authenticode: verified" if signed else "Authenticode: unsigned") in summary
        return image

    def verify(path):
        if signed:
            run(os.environ["OX_TEST_SIGNTOOL"], "verify", "/pa", "/all", path)
            script = """$sig = Get-AuthenticodeSignature -LiteralPath $env:OX_TEST_SIGNED_FILE
if ($sig.Status -ne 'Valid' -or $sig.SignerCertificate.Thumbprint -ne $env:OXREACT_WINDOWS_SIGN_THUMBPRINT) { exit 1 }"""
            run("powershell.exe", "-NoProfile", "-NonInteractive", "-Command", script,
                step=f"Check Authenticode signer for {path.name}",
                env=dict(os.environ, OX_TEST_SIGNED_FILE=str(path)))

    def prop():
        if not wine:
            script = """$item = (New-Object -ComObject Shell.Application).NameSpace($env:OX_TEST_LINKDIR).ParseName($env:OX_TEST_LINK)
[Console]::Write($item.ExtendedProperty('System.AppUserModel.ID'))"""
            assert run("powershell.exe", "-NoProfile", "-NonInteractive", "-Command", script,
                       step="Read Start-menu shortcut AppUserModelID",
                       env=dict(os.environ, OX_TEST_LINKDIR=str(linkdir), OX_TEST_LINK=link.name)) == appid

    def reg(*args, expect=0):
        return run("reg.exe", *args, "/reg:64", expect=expect)

    try:
        v1 = version("1.0.0")
        verify(v1)
        preserved = (sha(out), sha(v1))
        missing = {k: v for k, v in os.environ.items() if not k.startswith("OXREACT_WINDOWS_")}
        if wine:
            missing["WINEPATH"] = "C:\\windows\\system32"
        else:
            missing["PATH"] = str(Path(os.environ["SystemRoot"]) / "System32")
        failure = run_captured(launch(cli, *cli_args), step="Reject missing makensis", env=missing, timeout=30)
        assert failure.returncode == 1 and b"makensis" in failure.stderr and b"--no-installer" in failure.stderr, failure.stderr
        assert (sha(out), sha(v1)) == preserved
        for target in [out, v1]:
            conflict = run_captured(launch(cli, *cli_args, "--oxpak-out", target), timeout=30)
            assert conflict.returncode == 1 and b"standalone oxpak" in conflict.stderr, conflict.stderr
        assert (sha(out), sha(v1)) == preserved
        run(v1, "/S", env=env)
        assert installed.is_file() and sha(out) == sha(installed) and link.is_file()
        prop()
        assert not receipt.exists() and run(installed) == "Disabled"
        assert (installed.parent / "LICENSE.txt").read_text() == "Example licence"
        verify(installed)
        verify(uninstaller)
        run(cli, "inspect", "--dump-pack", installed, "--json")
        if signed:
            original = installed.read_bytes()
            for marker in [b"Oxreact.RuntimeHookPolicy/0001=0", appid.encode()]:
                i = original.index(marker)
                bad = project / "altered.exe"
                bad.write_bytes(original[:i] + bytes([original[i] ^ 1]) + original[i + 1:])
                run(os.environ["OX_TEST_SIGNTOOL"], "verify", "/pa", bad, expect=1)
        raw = reg("query", classes + scheme + r"\shell\open\command", "/ve")
        assert '" -- "%1"' in raw and appid.lower() in raw.lower(), raw
        reg("query", classes + f".{ext}\\OpenWithProgids", "/v", f"{appid}.File.{ext}")
        assert 'Company "${NSISDIR}"' in reg("query", arp, "/v", "Publisher")
        reg("add", classes + "." + ext, "/ve", "/d", "Existing.User.Choice", "/f")
        reg("add", classes + scheme, "/v", "ThirdParty", "/d", "preserve", "/f")
        # Another handler takes over a previously installed scheme.
        reg("add", classes + other + r"\shell\open\command", "/ve", "/d", "other.exe", "/f")
        marker = root / "user data.txt"
        marker.write_text("preserve")
        extra = installed.parent / "user preferences.txt"
        extra.write_text("keep in place")
        config["distribution"]["displayName"] = "Second build"
        config["shell"] = {"urlSchemes": [scheme]}
        v2 = version("2.0.0")
        old = sha(installed)
        with hold(installed, ready, 30000) as pid:
            run(v2, "/S", expect=32)
            before = time.monotonic()
            run(v2, "/S", "/WAITPID=" + pid, "/RELAUNCH", env=env, expect=1460 % 256 if wine else 1460)
            assert 14 <= time.monotonic() - before < 25
            assert sha(installed) == old and link.exists() and not receipt.exists()
        run(v2, "/S", "/WAITPID=invalid", expect=87)
        progress("Force a Start-menu write failure and verify rollback")
        saved_links = linkdir.with_name(appid + ".saved")
        linkdir.rename(saved_links)
        try:
            linkdir.write_text("blocks the new shortcut directory")
            run(v2, "/S", "/RELAUNCH", env=env, expect=1)
            assert sha(installed) == old and not receipt.exists()
            assert "1.0.0" in reg("query", arp, "/v", "DisplayVersion")
            assert "other.exe" in reg("query", classes + other + r"\shell\open\command", "/ve")
            reg("query", classes + f".{ext}\\OpenWithProgids", "/v", f"{appid}.File.{ext}")
        finally:
            linkdir.unlink(missing_ok=True)
            saved_links.rename(linkdir)
        with hold(installed, ready, 2500) as pid:
            run(v2, "/S", "/WAITPID=" + pid, "/RELAUNCH", env=env)
        wait_for("Wait for relaunched app receipt", receipt.exists)
        assert receipt.read_text() == "Disabled" and sha(out) == sha(installed) != old
        assert not link.exists()
        link = linkdir / "Second build.lnk"
        assert link.is_file()
        prop()
        verify(installed)
        verify(uninstaller)
        reg("query", classes + f".{ext}\\OpenWithProgids", "/v", f"{appid}.File.{ext}", expect=1)
        assert "Existing.User.Choice" in reg("query", classes + "." + ext, "/ve")
        assert "other.exe" in reg("query", classes + other + r"\shell\open\command", "/ve")
        assert "2.0.0" in reg("query", arp, "/v", "DisplayVersion")
        receipt.unlink()
        run(v2, "/S", env=env)
        assert not receipt.exists()
        # A hold that ends within the idle check's retries does not refuse the
        # install, even with no /WAITPID.
        with hold(installed, ready, 3000):
            run(v2, "/S", env=env)
        assert not receipt.exists()
        dev_args = list(cli_args)
        dev_args[dev_args.index("--out") + 1] = project / "dev.exe"
        run(cli, *dev_args, "--no-installer", "--developer-hooks")
        assert run(project / "dev.exe") == "Enabled"
        # The uninstaller's own idle check outlasts a brief hold too.
        with hold(installed, ready, 3000):
            run(uninstaller, "/S")
            wait_for("Wait for uninstall and shortcut removal", lambda: not uninstaller.exists() and not link.exists())
        assert not installed.exists() and marker.read_text() == "preserve"
        assert extra.read_text() == "keep in place"
        reg("query", arp, expect=1)
        reg("query", classes + scheme + r"\shell\open\command", expect=1)
        assert "preserve" in reg("query", classes + scheme, "/v", "ThirdParty")
        assert "other.exe" in reg("query", classes + other + r"\shell\open\command", "/ve")
        print("verified install, hook modes, locked upgrade, brief holds, bounded PID wait, relaunch, ownership and uninstall")
        if signed:
            print("verified three Authenticode signatures, signed pack inspection, tamper rejection and shortcut AUMID")
    finally:
        if uninstaller.exists():
            run(uninstaller, "/S", expect=None, timeout=30)
        # Every path and registry name here belongs to this unique fixture.
        progress("Remove fixture files and registrations")
        import shutil
        shutil.rmtree(root, ignore_errors=True)
        shutil.rmtree(linkdir, ignore_errors=True)
        for key in [arp, classes + scheme, classes + other, classes + "." + ext,
                    classes + f"{appid}.File.{ext}"]:
            run("reg.exe", "delete", key, "/f", "/reg:64", expect=None, timeout=10)


with tempfile.TemporaryDirectory(prefix="ox nsis ") as directory:
    lifecycle(Path(directory))
