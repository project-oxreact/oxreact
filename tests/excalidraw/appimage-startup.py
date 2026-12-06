# SPDX-License-Identifier: MIT
"""Linux desktop check. Measure outer exec to the real runtime's first presented frame."""
import argparse
import json
import os
from pathlib import Path
import selectors
import subprocess
import tempfile
import time


def cold_file(path):
    with path.open("rb") as source:
        os.fsync(source.fileno())
        os.posix_fadvise(source.fileno(), 0, 0, os.POSIX_FADV_DONTNEED)
    resident = int(subprocess.check_output(
        ["fincore", "--bytes", "--noheadings", "-o", "RES", path], timeout=5))
    if resident:
        raise RuntimeError(f"{path} still has {resident} resident bytes")


def app_mount(pid):
    """Once the outer PID has exec'd AppRun, identify how its AppDir is served."""
    try:
        executable = Path(os.readlink(f"/proc/{pid}/exe"))
        if executable.parent.name != "bin" or executable.parent.parent.name != "usr":
            return None
        root = executable.parents[2]
        for line in Path(f"/proc/{pid}/mountinfo").read_text().splitlines():
            # Linux escapes spaces and backslashes in mountinfo paths.
            encoded = str(root).replace("\\", r"\134").replace(" ", r"\040").replace("\t", r"\011").replace("\n", r"\012")
            if line.split()[4] == encoded:
                return "fuser" if line.split(" - ")[1].startswith("fuse") else None
        return "extract"
    except (FileNotFoundError, ProcessLookupError):
        return None


def first_frame(args, start, mode):
    command = [*args, "--exit-after-first-frame"]
    env = os.environ.copy()
    env.pop("APPIMAGE_EXTRACT_AND_RUN", None)
    child = subprocess.Popen(command, env=env, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)
    observed = None
    output = bytearray()
    elapsed = None
    try:
        with selectors.DefaultSelector() as sel:
            sel.register(child.stderr, selectors.EVENT_READ)
            deadline = time.monotonic() + 15
            while time.monotonic() < deadline:
                if mode in ("fuser", "extract") and observed is None:
                    observed = app_mount(child.pid)
                if not sel.select(0.01):
                    continue
                chunk = os.read(child.stderr.fileno(), 65536)
                if not chunk:
                    break
                output.extend(chunk)
                if elapsed is None and b"presented its first frame" in output:
                    elapsed = (time.monotonic_ns() - start) / 1e6
        if child.wait(timeout=2) or elapsed is None:
            raise RuntimeError(f"{mode} failed: {output.decode(errors='replace')}")
        if mode in ("fuser", "extract") and observed != mode:
            raise RuntimeError(f"requested {mode}, observed {observed}")
        return round(elapsed, 1)
    finally:
        if child.poll() is None:
            child.kill()
        child.wait(timeout=3)
        child.stderr.close()


def measure(mode, binary, image, helper, offset):
    if mode != "squashfuse":
        file = binary if mode == "direct" else image
        cold_file(file)
        args = [file, "--appimage-extract-and-run"] if mode == "extract" else [file]
        return first_frame(args, time.monotonic_ns(), mode)
    with tempfile.TemporaryDirectory() as directory:
        cold_file(image)
        start = time.monotonic_ns()
        subprocess.run([helper, "-o", f"ro,offset={offset}", image, directory],
                       check=True, timeout=5)
        try:
            return first_frame([Path(directory) / "AppRun"], start, mode)
        finally:
            subprocess.run(["fusermount3", "-u", directory], check=True, timeout=5)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    parser.add_argument("image", type=Path)
    parser.add_argument("--squashfuse", help="also time this external squashfuse_ll executable")
    args = parser.parse_args()
    image = args.image.resolve(strict=True)
    binary = args.binary.resolve(strict=True)
    offset = int(subprocess.check_output([image, "--appimage-offset"], timeout=5))
    modes = ["direct", "fuser", "extract"]
    if args.squashfuse:
        modes.append("squashfuse")
    rows = []
    for round_no in range(5):
        index = round_no % len(modes)
        for mode in modes[index:] + modes[:index]:
            ms = measure(mode, binary, image, args.squashfuse, offset)
            rows.append({"run": round_no + 1, "mode": mode, "ms": ms, "resident_bytes": 0})
    print(json.dumps(rows, indent=2))


if __name__ == "__main__":
    main()
