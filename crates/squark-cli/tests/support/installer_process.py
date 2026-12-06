# SPDX-License-Identifier: MIT
"""Bound the installer fixture's subprocesses, including child tools."""
import os
import signal
import subprocess
import sys
import tempfile


def progress(step):
    print(f"[NSIS] {step}", flush=True)


def process_list(step):
    progress(f"{step}: timeout; running processes")
    command = ["tasklist.exe"] if os.name == "nt" else ["ps", "-eo", "pid,ppid,comm"]
    try:
        subprocess.run(command, stdin=subprocess.DEVNULL, timeout=5, check=True)
    except (OSError, subprocess.SubprocessError) as error:
        progress(f"Could not list processes: {error}")


def wait(process, step, seconds):
    try:
        return process.wait(timeout=seconds)
    except subprocess.TimeoutExpired:
        process_list(step)
        try:
            if os.name == "nt":
                subprocess.run(["taskkill.exe", "/PID", str(process.pid), "/T", "/F"],
                               stdin=subprocess.DEVNULL, timeout=10, check=True)
            else:
                os.killpg(process.pid, signal.SIGKILL)
        except (OSError, subprocess.SubprocessError) as error:
            progress(f"Could not terminate process tree {process.pid}: {error}")
        try:
            if process.poll() is None:
                process.kill()
            process.wait(timeout=5)
        except (OSError, subprocess.SubprocessError) as error:
            progress(f"Could not reap process {process.pid}: {error}")
        raise TimeoutError(f"{step} exceeded {seconds}s (PID {process.pid})") from None


def start(step, command, *, env=None, **kwargs):
    progress(step)
    if os.path.basename(command[0]).lower() == "powershell.exe":
        # Python inherits pwsh's module paths. Let Windows PowerShell build
        # its own default search path before it loads the Certificate provider.
        source = os.environ if env is None else env
        env = {key: value for key, value in source.items() if key.upper() != "PSMODULEPATH"}
    return subprocess.Popen(command, stdin=subprocess.DEVNULL, start_new_session=os.name != "nt",
                            env=env, **kwargs)


def run_captured(command, *, step=None, timeout=90, env=None):
    step = step or subprocess.list2cmdline(command)
    # A relaunched app or nested signing tool can inherit stdio. Waiting on a
    # pipe's EOF would then wait for the descendant even after its parent exits.
    with tempfile.TemporaryFile() as stdout, tempfile.TemporaryFile() as stderr:
        process = start(step, command, stdout=stdout, stderr=stderr, env=env)
        code = wait(process, step, timeout)
        stdout.seek(0)
        stderr.seek(0)
        return subprocess.CompletedProcess(command, code, stdout.read(), stderr.read())


if __name__ == "__main__":
    name, deadline, *command = sys.argv[1:]
    sys.exit(wait(start(name, command), name, int(deadline)))
