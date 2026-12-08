# SPDX-License-Identifier: MIT
"""Exercise the actual outer executable and observe resources from outside it."""
import os
from pathlib import Path
import shutil
import signal
import subprocess
import sys
import time

image = Path(sys.argv[1])
base = image.parent
runtime = base / "runtime"
runtime.mkdir(mode=0o700)
env = dict(os.environ, XDG_RUNTIME_DIR=str(runtime))
env.pop("APPIMAGE_EXTRACT_AND_RUN", None)


def until(predicate):
    deadline = time.monotonic() + 5
    while not predicate():
        if time.monotonic() > deadline:
            raise AssertionError("timed out waiting for AppDir lifecycle")
        time.sleep(0.01)


def check_clean():
    until(lambda: not list(runtime.iterdir()))
    assert str(runtime) not in Path("/proc/self/mountinfo").read_text()


def mount_options(path):
    for line in Path("/proc/self/mountinfo").read_text().splitlines():
        fields = line.split()
        if fields[4] == str(path):
            return set(fields[5].split(",") + fields[-1].split(","))
    return set()


def contract(extra):
    p = subprocess.run(["./Test.AppImage", *extra, "--", "--operand", "two words"],
                       input=b"stdin works\n", cwd=base, env=env,
                       capture_output=True, timeout=10)
    assert p.returncode == 23, (p.returncode, p.stderr)
    outer, appdir, argv0, *args = p.stdout.decode().splitlines()
    assert Path(outer) == image and Path(appdir).parent == runtime
    assert argv0 == "./Test.AppImage" and args == ["--", "--operand", "two words", "stdin works"]
    assert b"app stderr" in p.stderr
    check_clean()


def terminate(sig, extract):
    ready = base / "ready"
    ready.unlink(missing_ok=True)
    mode = ["--appimage-extract-and-run"] if extract else []
    with subprocess.Popen([image, *mode, "wait"], env=dict(env, READY=str(ready))) as child:
        try:
            until(lambda: ready.exists() and ready.stat().st_size)
            directory = Path(ready.read_text().strip())
            assert directory.stat().st_mode & 0o777 == 0o700
            if not extract and require_mount:
                opts = mount_options(directory)
                assert "ro" in opts and not {"allow_other", "allow_root"} & opts, opts
            child.send_signal(sig)
            assert child.wait(timeout=3) == -sig
        finally:
            child.kill()
    check_clean()


require_mount = os.environ.get("OXREACT_FUSE_TESTS") == "1"
contract(["--appimage-extract-and-run"])
contract([])
for sig in [signal.SIGTERM, signal.SIGINT, signal.SIGHUP, signal.SIGKILL]:
    terminate(sig, True)
    terminate(sig, False)

# Kill the original PID while it is still the launcher. Delay the system
# helper's return after it mounts, before the AppDir worker reports readiness.
if require_mount:
    helper = shutil.which("fusermount3")
    tools = base / "tools"
    tools.mkdir()
    shim = tools / "fusermount3"
    mounted = base / "mounted"
    release = base / "release"
    shim.write_text('#!/bin/sh\ncase "$1" in -o) "$REAL_HELPER" "$@" || exit $?; '
                    'touch "$MOUNTED"; while [ ! -f "$RELEASE" ]; do sleep .02; done;; '
                    '*) exec "$REAL_HELPER" "$@";; esac\n')
    shim.chmod(0o755)
    shim_env = dict(env, REAL_HELPER=helper, MOUNTED=str(mounted), RELEASE=str(release),
                    PATH=f"{tools}:{env['PATH']}")
    with subprocess.Popen([image], env=shim_env) as launcher:
        try:
            until(mounted.exists)
            directory, = runtime.iterdir()
            assert mount_options(directory)
            assert Path(f"/proc/{launcher.pid}/exe").resolve() == image
            launcher.kill()
            launcher.wait(timeout=3)
        finally:
            release.touch()
            launcher.kill()
    check_clean()

# A system missing usable FUSE switches paths automatically.
bin_dir = base / "unavailable"
bin_dir.mkdir()
helper = bin_dir / "fusermount3"
helper.write_text("#!/bin/sh\nexit 1\n")
helper.chmod(0o755)
p = subprocess.run([image], input=b"", capture_output=True, timeout=10,
                   env=dict(env, PATH=f"{bin_dir}:{env['PATH']}"))
assert p.returncode == 23, p.stderr
check_clean()

if os.path.isdir("/dev/shm") and os.statvfs("/dev/shm").f_flag & os.ST_NOEXEC:
    import tempfile
    with tempfile.TemporaryDirectory(dir="/dev/shm") as noexec:
        p = subprocess.run([image, "--appimage-extract-and-run"], capture_output=True, timeout=10,
                           env=dict(env, XDG_RUNTIME_DIR=noexec, TMPDIR=noexec))
        assert p.returncode != 0 and b"noexec" in p.stderr and b"TMPDIR" in p.stderr
        assert not list(Path(noexec).iterdir())

offset = int(subprocess.check_output([image, "--appimage-offset"], timeout=3))
with image.open("rb") as source:
    source.seek(offset)
    assert source.read(4) == b"hsqs"
subprocess.run([image, "--appimage-extract"], cwd=base, check=True, timeout=5)
assert (base / "squashfs-root/AppRun").resolve() == base / "squashfs-root/bin/probe"
