# SPDX-License-Identifier: MIT
"""Check the release CLI and independently extract its SquashFS on native Linux."""
import json
import platform
import subprocess
import sys
import tempfile
from pathlib import Path


def run(*args, cwd=None):
    return subprocess.run(args, cwd=cwd, capture_output=True, check=True, timeout=60).stdout


cli = Path(sys.argv[1]).resolve(strict=True)
with tempfile.TemporaryDirectory(prefix="ox image ") as temp:
    root = Path(temp)
    runtime = root / "probe"
    run("rustc", Path(__file__).with_name("hook_probe.rs"), "--edition=2024", "-O", "-o", runtime)
    web = root / "web"
    web.mkdir()
    (web / "index.html").write_text("<title>Offline fixture</title>")
    (root / "oxreact.config.json").write_text(json.dumps({
        "name": "notes", "distribution": {"identifier": "org.example.notes", "version": "1.0.0"}
    }))
    out = root / "out" / "notes"
    build = [cli, "build", root, "--skip-app-build", "--dist", web, "--runtime", runtime, "--out", out]
    plan = json.loads(run(*build, "--dry-run"))
    assert plan["architectures"] == [platform.machine()] and plan["kind"] == "AppImage"
    image = Path(plan["path"])
    result = run(*build)
    assert f"{image.stat().st_size} bytes, linux-{platform.machine()}".encode() in result
    offset = run(image, "--appimage-offset").decode().strip()
    run("unsquashfs", "-offset", offset, "-dest", root / "external", image)
    assert (root / "external/AppRun").read_bytes() == out.read_bytes()
    assert (root / "external/org.example.notes.desktop").is_file()
    assert run(image, "--appimage-extract-and-run", cwd=root).strip() == b"Disabled"
