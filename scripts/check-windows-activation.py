# SPDX-License-Identifier: MIT
"""Open a real installed app through Windows Shell associations and inspect its window."""
import _winapi
import argparse
from contextlib import ExitStack, contextmanager
import ctypes as C
from ctypes import wintypes as W
import hashlib
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import time
import uuid
import winreg


class ShellExecuteInfo(C.Structure):
    _fields_ = [
        ("cbSize", W.DWORD), ("fMask", W.ULONG), ("hwnd", W.HWND),
        ("lpVerb", W.LPCWSTR), ("lpFile", W.LPCWSTR), ("lpParameters", W.LPCWSTR),
        ("lpDirectory", W.LPCWSTR), ("nShow", C.c_int), ("hInstApp", W.HINSTANCE),
        ("lpIDList", W.LPVOID), ("lpClass", W.LPCWSTR), ("hkeyClass", W.HKEY),
        ("dwHotKey", W.DWORD), ("hIcon", W.HANDLE), ("hProcess", W.HANDLE),
    ]


shell = C.windll.shell32
shell.ShellExecuteExW.argtypes = [C.POINTER(ShellExecuteInfo)]
kernel = C.windll.kernel32
kernel.GetProcessId.argtypes = [W.HANDLE]
kernel.GetProcessId.restype = W.DWORD
user = C.windll.user32
enum_proc = C.WINFUNCTYPE(W.BOOL, W.HWND, W.LPARAM)
user.EnumWindows.argtypes = [enum_proc, W.LPARAM]
user.GetWindowThreadProcessId.argtypes = [W.HWND, C.POINTER(W.DWORD)]
user.GetWindowTextLengthW.argtypes = [W.HWND]
user.GetWindowTextW.argtypes = [W.HWND, W.LPWSTR, C.c_int]
files = C.WinDLL("kernel32", use_last_error=True)
files.CreateFileW.argtypes = [W.LPCWSTR, W.DWORD, W.DWORD, W.LPVOID, W.DWORD, W.DWORD, W.HANDLE]
files.CreateFileW.restype = W.HANDLE


@contextmanager
def shell_open(operand, directory, progid=None):
    # A class selects the installed Open With handler without changing UserChoice.
    # NOCLOSEPROCESS, NOASYNC and FLAG_NO_UI return a waitable process or an error.
    info = ShellExecuteInfo(cbSize=C.sizeof(ShellExecuteInfo), lpVerb="open",
                            lpFile=str(operand), lpDirectory=str(directory), lpClass=progid,
                            fMask=0x40 | 0x100 | 0x400 | (1 if progid else 0), nShow=1)
    if not shell.ShellExecuteExW(C.byref(info)):
        raise C.WinError()
    assert info.hProcess, f"no process handle for {operand}"
    try:
        yield info.hProcess
    finally:
        try:
            if _winapi.WaitForSingleObject(info.hProcess, 0) == _winapi.WAIT_TIMEOUT:
                _winapi.TerminateProcess(info.hProcess, 1)
                assert _winapi.WaitForSingleObject(info.hProcess, 10000) == _winapi.WAIT_OBJECT_0
        finally:
            _winapi.CloseHandle(info.hProcess)


def wait_exit(handle, expected, seconds=20):
    assert _winapi.WaitForSingleObject(handle, seconds * 1000) == _winapi.WAIT_OBJECT_0, (
        f"PID {kernel.GetProcessId(handle)} stayed open after {seconds}s")
    code = _winapi.GetExitCodeProcess(handle)
    assert code == expected, (code, expected)


def read_state(pid):
    prefix = "SQ activation "
    title = ""

    @enum_proc
    def read_window(hwnd, _):
        nonlocal title
        owner = W.DWORD()
        user.GetWindowThreadProcessId(hwnd, C.byref(owner))
        if owner.value == pid:
            buf = C.create_unicode_buffer(user.GetWindowTextLengthW(hwnd) + 1)
            user.GetWindowTextW(hwnd, buf, len(buf))
            if buf.value.startswith(prefix):
                title = buf.value
                return False
        return True

    user.EnumWindows(read_window, 0)
    if title:
        try:
            return json.loads(title[len(prefix):])
        except json.JSONDecodeError:
            pass  # The title can grow between the length and text calls.
    return None


def wait_state(primary, ready, seconds=45):
    pid = kernel.GetProcessId(primary)
    end = time.monotonic() + seconds
    state = {}
    while time.monotonic() < end:
        assert _winapi.WaitForSingleObject(primary, 0) == _winapi.WAIT_TIMEOUT, (
            "primary exited", pid, _winapi.GetExitCodeProcess(primary))
        current = read_state(pid)
        if current is not None:
            state = current
            if ready(state):
                return state
        time.sleep(0.05)
    raise AssertionError(f"timed out waiting for activation in PID {pid}, last state {state}")


def registry_value(key, name=""):
    access = winreg.KEY_READ | winreg.KEY_WOW64_64KEY
    with winreg.OpenKey(winreg.HKEY_CURRENT_USER, "Software\\Classes\\" + key, 0, access) as entry:
        return winreg.QueryValueEx(entry, name)[0]


def verify_pipe(endpoint):
    record = endpoint.read_bytes()
    assert record[:4] == b"SQI1" and len(record) == 20, "invalid instance record"
    pipe = "strange-quark-launch-" + hashlib.sha256(record[4:]).hexdigest()[:32]
    # Windows PowerShell uses the .NET Framework PipeStream security API.
    command = """
$ErrorActionPreference = 'Stop'
$client = [IO.Pipes.NamedPipeClientStream]::new('.', $env:SQ_TEST_PIPE, [IO.Pipes.PipeDirection]::InOut)
try {
    $client.Connect(5000)
    $acl = $client.GetAccessControl()
    $sid = [Security.Principal.WindowsIdentity]::GetCurrent().User
    $rules = @($acl.GetAccessRules($true, $true, [Security.Principal.SecurityIdentifier]))
    if (!$acl.AreAccessRulesProtected -or $rules.Count -ne 1 -or
        $rules[0].AccessControlType -ne 'Allow' -or !$sid.Equals($rules[0].IdentityReference)) {
        throw "Unexpected pipe ACL: $($acl.Sddl)"
    }
} finally { $client.Dispose() }
"""
    subprocess.run(["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", command],
                   env=dict(os.environ, SQ_TEST_PIPE=pipe), timeout=15, check=True)
    print("Live pipe ACL grants access only to the current user.", flush=True)
    return record


def check_events(state, cold, warm=None):
    initial = state["initial"]
    assert initial["source"] == "initial" and initial["kind"] == cold and initial["cwd"] == 0, state
    if warm is None:
        assert state["opens"] == [initial] and state["seconds"] == state["focused"] == [], state
        return
    second, = state["seconds"]
    assert second["source"] == "secondLaunch" and second["kind"] == warm and second["cwd"] == 1, state
    assert second["id"] != initial["id"] and state["opens"] == [initial, second], state
    assert state["focused"] == [second["id"]], state


class FinishReceipt(BaseHTTPRequestHandler):
    timeout = 5

    def do_POST(self):
        if self.path != "/finish":
            self.send_error(404)
            return
        self.server.receipt = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        print(f"Recovered primary page received {self.server.receipt!a}", flush=True)
        self.send_response(204)
        self.end_headers()


def exclusive_open_error(path):
    """Open a file as the uninstaller's idle check does. Return 0 or the Windows error."""
    handle = files.CreateFileW(str(path), 0x40000000, 0, None, 3, 0, None)
    if handle == W.HANDLE(-1).value:
        return C.get_last_error()
    _winapi.CloseHandle(handle)
    return 0


def report_failed_uninstall(installed, scheme):
    """Print what could have stopped the silent uninstaller, which reports no exit code."""
    command = """
$found = @(Get-CimInstance Win32_Process | Where-Object { $_.ExecutablePath -and (
    $_.ExecutablePath.StartsWith($env:SQ_TEST_ROOT, [StringComparison]::OrdinalIgnoreCase) -or
    $_.ExecutablePath -like '*\\~nsu*') })
"Processes from the install directory or an NSIS uninstaller copy: $($found.Count)"
$found | ForEach-Object {
    "  PID $($_.ProcessId) parent $($_.ParentProcessId): $($_.ExecutablePath) | $($_.CommandLine)" }
"""
    try:
        subprocess.run(["powershell.exe", "-NoProfile", "-NonInteractive", "-Command", command],
                       env=dict(os.environ, SQ_TEST_ROOT=str(installed.parent) + os.sep), timeout=30)
    except (OSError, subprocess.TimeoutExpired) as error:
        print(f"Could not list processes: {error}", flush=True)
    left = sorted(str(path.relative_to(installed.parent)) for path in installed.parent.rglob("*"))
    print(f"Files left in the install directory: {left!a}", flush=True)
    # The uninstaller removes registrations only after its idle check passes.
    try:
        registry_value(scheme + r"\shell\open\command")
        print("The URL scheme is still registered.", flush=True)
    except FileNotFoundError:
        print("The URL scheme was unregistered.", flush=True)
    app = installed / "app.exe"
    start = time.monotonic()
    while True:
        error = exclusive_open_error(app)
        waited = time.monotonic() - start
        if error in (0, 2, 3) or waited >= 30:
            break
        time.sleep(0.1)
    result = {0: "opens exclusively", 2: "is gone", 3: "is gone"}.get(error, f"is held (error {error})")
    print(f"app.exe {result} after {waited:.1f}s of polling.", flush=True)


def exercise(root, receipts):
    token = uuid.uuid4().hex[:12]
    scheme, ext, app_id = "sq-open-" + token, "sq" + token, "org.strangequark.open" + token
    progid = app_id + ".File." + ext
    document = root / ("Open snow 雪." + ext)
    document.touch()
    secondary_dir = root / "second launch"
    secondary_dir.mkdir()
    installed = Path(os.environ["LOCALAPPDATA"]) / "Programs" / app_id / "current"
    uninstaller = installed / "uninstall.exe"
    instance_key = hashlib.sha256(("app\0" + app_id).encode()).hexdigest()[:32]
    endpoint = Path(os.environ["LOCALAPPDATA"]) / "StrangeQuark/instances" / (instance_key + ".endpoint")
    config = {"name": "open-test", "distribution": {"identifier": app_id, "displayName": "SQ Open " + token},
              "shell": {"urlSchemes": [scheme], "fileAssociations": [
                  {"name": "SQ document", "extensions": [ext], "mimeType": "application/x-" + ext}]}}
    web = root / "web"
    shutil.copytree(Path(__file__).resolve().parents[1] / "tests/fixtures/windows-activation", web)
    url = scheme + "://cold/path%20one?x=1&y=two"
    inputs = {"url": url, "file": str(document), "primaryDir": str(root), "secondaryDir": str(secondary_dir),
              "finish": scheme + "://finish"}
    if receipts is not None:
        origin = f"http://127.0.0.1:{receipts.server_port}"
        config["network"] = {"allow": [origin]}
        inputs["receipt"] = origin + "/finish"
    (root / "squark.config.json").write_text(json.dumps(config))
    (web / "inputs.js").write_text("const inputs = " + json.dumps(inputs) + ";")
    binaries = Path(os.environ.get("CARGO_TARGET_DIR", "target")).resolve() / "debug"
    subprocess.run([binaries / "squark.exe", "build", root, "--skip-app-build", "--dist", web,
                    "--out", root / "output/app.exe", "--runtime", binaries / "squark-runtime.exe"],
                   check=True, timeout=300)
    setup, = (root / "output/installers").glob("*-setup.exe")
    try:
        subprocess.run([setup, "/S"], check=True, timeout=120)
        assert registry_value(scheme, "URL Protocol") == ""
        assert registry_value("." + ext + r"\OpenWithProgids", progid) == ""
        for key in (scheme, progid):
            assert registry_value(key + r"\shell\open\command") == f'"{installed / "app.exe"}" -- "%1"'

        def launch(kind, directory):
            return shell_open(inputs[kind], directory, progid if kind == "file" else None)

        old_record = None
        for cold, warm in (("url", "file"), ("file", "url")):
            with launch(cold, root) as primary:
                check_events(wait_state(primary, lambda s: s["initial"] and s["opens"]), cold)
                record = verify_pipe(endpoint)
                assert record != old_record, "replacement reused the crashed primary's pipe"
                with launch(warm, secondary_dir) as secondary:
                    wait_exit(secondary, 0)
                state = wait_state(primary, lambda s: s["focused"] and len(s["opens"]) >= 2)
                check_events(state, cold, warm)
                print(f"PID {kernel.GetProcessId(primary)} received cold {cold} and warm {warm}", flush=True)
                if old_record is None:
                    _winapi.TerminateProcess(primary, 77)
                    wait_exit(primary, 77)
                    assert endpoint.read_bytes() == record, "expected a stale endpoint after the crash"
                    old_record = record
                    continue
                if receipts is None:
                    print(f"Open {document} in Explorer with SQ Open {token}.", flush=True)
                    state = wait_state(primary, lambda s: len(s["focused"]) >= 2, seconds=180)
                    assert state["seconds"][-1]["kind"] == "file", state
                    print("Check foreground focus and the document name, then close the probe window.", flush=True)
                    wait_exit(primary, 0, seconds=120)
                else:
                    pid = kernel.GetProcessId(primary)
                    with shell_open(inputs["finish"], root) as secondary:
                        wait_exit(secondary, 0)
                    print(f"Finish sender exited 0. Waiting for PID {pid}'s page receipt.", flush=True)
                    receipts.timeout = 20
                    receipts.receipt = None
                    receipts.handle_request()
                    receipt = receipts.receipt
                    if receipt is None:
                        print(f"PID {pid} last caption: {read_state(pid)!a}. Previous page state: {state!a}", flush=True)
                        raise AssertionError("Finish sender was acknowledged but the page receipt did not arrive")
                    assert receipt["opened"] and receipt["finish"], receipt
                    event = receipt["event"]
                    assert event["source"] == "secondLaunch" and event["id"] not in {
                        state["initial"]["id"], state["seconds"][0]["id"]}, receipt
                    assert event["argv"] in ([inputs["finish"]], [inputs["finish"] + "/"]), receipt
                    assert event["targets"] == [{"kind": "url", "url": event["argv"][0]}], receipt
                    wait_exit(primary, 0)
                assert not endpoint.exists(), "clean exit retained the pipe endpoint"
    finally:
        if uninstaller.exists():
            # One probe, without waiting: a delay here would hide a race with the
            # uninstaller's own check.
            held = exclusive_open_error(installed / "app.exe")
            if held:
                print(f"Before uninstall, app.exe could not be opened exclusively (error {held}).",
                      flush=True)
            subprocess.run([uninstaller, "/S"], check=True, timeout=120)
            end = time.monotonic() + 30
            while uninstaller.exists() and time.monotonic() < end:
                time.sleep(0.1)
            if uninstaller.exists():
                report_failed_uninstall(installed, scheme)
            assert not uninstaller.exists(), "uninstall did not finish"
        endpoint.unlink(missing_ok=True)
        endpoint.with_suffix(".lock").unlink(missing_ok=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--manual", action="store_true", help="also wait for an Explorer open")
    args = parser.parse_args()
    with ExitStack() as stack:
        if C.windll.ole32.OleInitialize(None) < 0:
            raise OSError("could not initialize the Shell COM apartment")
        stack.callback(C.windll.ole32.OleUninitialize)
        folder = stack.enter_context(tempfile.TemporaryDirectory(prefix="sq-open-"))
        receipts = None if args.manual else stack.enter_context(HTTPServer(("127.0.0.1", 0), FinishReceipt))
        exercise(Path(folder).resolve(), receipts)
