# SPDX-License-Identifier: MIT
"""Exercise squark build with Apple's real signing, volume and mount tools."""
import hashlib
import json
import os
from pathlib import Path
import plistlib
import platform
import subprocess
import sys
import tempfile

cli = Path(sys.argv[1]).resolve()
support = Path(__file__).resolve().parent


def run(*args, env=None, check=True):
    return subprocess.run(args, env=env, capture_output=True, timeout=60, check=check)


def digest(path):
    return hashlib.sha256(path.read_bytes()).digest()


with tempfile.TemporaryDirectory(prefix="sq dmg ") as temp:
    root = Path(temp)
    clean = dict(os.environ)
    for key in ("SQUARK_MAC_SIGN_IDENTITY", "SQUARK_MAC_NOTARY_PROFILE"):
        clean.pop(key, None)
    runtime = root / "probe"
    run("rustc", support / "hook_probe.rs", "--edition=2024", "-O", "-o", runtime)
    web = root / "web"
    web.mkdir()
    (web / "index.html").write_text("<!doctype html><title>Notes</title>")
    (root / "license.txt").write_text("Fixture licence")
    (root / "squark.config.json").write_text(json.dumps({
        "name": "notes", "distribution": {"identifier": "org.example.notes", "version": "1.2.0",
        "displayName": "Notes & sketches", "licenseFile": "license.txt"},
        "shell": {"urlSchemes": ["notes-test"], "fileAssociations": [
            {"name": "Sketch & notes", "extensions": ["sqnote"], "mimeType": "application/x-notes", "role": "Editor"},
            {"name": "Text", "extensions": ["txt"], "mimeType": "text/plain", "uti": "public.plain-text"}]}
    }))
    out = root / "out" / "Notes"
    build = [cli, "build", root, "--runtime", runtime, "--out", out, "--skip-app-build", "--dist", web]
    bundle = out.with_suffix(".app")
    plan = json.loads(run(*build, "--dry-run", env=clean).stdout)
    assert not out.parent.exists()
    disk = Path(plan["path"])
    assert plan["commands"][-1][0:2] == ["hdiutil", "verify"]
    result = run(*build, env=clean)
    assert str(disk.stat().st_size).encode() + b" bytes, darwin-" in result.stdout
    run("hdiutil", "verify", disk)
    run("codesign", "--verify", "--deep", "--strict", bundle)
    ent = run("codesign", "-d", "--xml", "--entitlements", "-", bundle).stdout
    arm_entitlements = {"com.apple.security.cs.allow-jit": True}
    intel_entitlements = dict(arm_entitlements, **{"com.apple.security.cs.allow-unsigned-executable-memory": True})
    assert plistlib.loads(ent) == (intel_entitlements if platform.machine() == "x86_64" else arm_entitlements)
    publisher = dict(clean, SQUARK_MAC_SIGN_IDENTITY="Fixture", LC_ALL="C")
    steps = json.loads(run(*build, "--dry-run", env=publisher).stdout)["commands"]
    verify = next(step for step in steps if step[:2] == ["codesign", "--verify"])
    rejected = run(*verify[:-1], bundle, env=publisher, check=False)
    assert rejected.returncode and b"failed to satisfy" in rejected.stderr, rejected.stderr
    assert "runtime" in run("codesign", "-dv", "--verbose=4", bundle).stderr.decode()
    mount = root / "mounted image"
    mount.mkdir()
    run("hdiutil", "attach", "-readonly", "-nobrowse", "-noautoopen", "-mountpoint", mount, disk)
    try:
        app = mount / bundle.name
        run("codesign", "--verify", "--strict", "--deep", app)
        assert os.readlink(mount / "Applications") == "/Applications"
        assert run(app / "Contents/MacOS/Notes").stdout.strip() == b"Disabled"
        contents = app / "Contents"
        run("plutil", "-lint", contents / "Info.plist")
        plist = plistlib.loads((contents / "Info.plist").read_bytes())
        assert plist["CFBundleDisplayName"] == "Notes & sketches"
        assert plist["CFBundleURLTypes"][0]["CFBundleURLSchemes"] == ["notes-test"]
        declared, = plist["UTExportedTypeDeclarations"]
        assert declared["UTTypeTagSpecification"]["public.filename-extension"] == ["sqnote"]
        docs = plist["CFBundleDocumentTypes"]
        assert docs[0]["LSItemContentTypes"] == [declared["UTTypeIdentifier"]]
        assert docs[0]["CFBundleTypeRole"] == "Editor" and docs[1]["LSItemContentTypes"] == ["public.plain-text"]
        for rel in ["Info.plist","MacOS/Notes","Resources/app.sqpak","Resources/AppIcon.icns","Resources/LICENSE","Resources/THIRD_PARTY_NOTICES.txt","_CodeSignature/CodeResources"]:
            assert digest(contents / rel) == digest(bundle / "Contents" / rel), rel
    finally:
        run("hdiutil", "detach", mount)
    saved = (digest(disk), digest(bundle / "Contents/Resources/app.sqpak"))
    (web / "index.html").write_text("<title>New version</title>")
    for conflict in [bundle / "Contents/Resources/app.sqpak", disk]:
        result = run(*build, "--sqpak-out", conflict, env=clean, check=False)
        assert result.returncode and b"standalone sqpak output" in result.stderr, result.stderr
        assert saved == (digest(disk), digest(bundle / "Contents/Resources/app.sqpak"))
    # Exercise the configured Developer ID and notary branches offline. Sign
    # with a real ad-hoc identity locally and simulate the service response.
    tools = root / "tools"
    tools.mkdir()
    (tools / "codesign").write_text("""#!/usr/bin/env python3
import os,sys
args=sys.argv[1:]
if '--sign' in args:
    args[args.index('--sign')+1]='-'
    args.remove('--timestamp')
if '-R' in args:
    i=args.index('-R'); del args[i:i+2]
os.execv('/usr/bin/codesign',['codesign',*args])
""")
    (tools / "xcrun").write_text("""#!/bin/sh
case "$2" in
  submit)
    case "$3" in
      *.zip) if [ "$FAIL_AT" = disk ]; then echo '{"status":"Accepted","id":"app"}'; exit 0; fi ;;
    esac
    if [ "$FAIL_AT" = timeout ]; then echo 'wait timed out' >&2; exit 1; fi
    echo '{"status":"Invalid","id":"rejected"}' ;;
  log) echo 'fixture rejection log' ;;
  staple|validate) exit 0 ;;
  *) exit 1 ;;
esac
""")
    for tool in tools.iterdir():
        tool.chmod(0o755)
    env = dict(clean, PATH=f"{tools}:{clean['PATH']}", SQUARK_MAC_SIGN_IDENTITY="Fixture", SQUARK_MAC_NOTARY_PROFILE="fixture")
    for stage in ["app", "disk", "timeout"]:
        result = run(*build, env=dict(env, FAIL_AT=stage), check=False)
        assert result.returncode and (b"wait timed out" if stage == "timeout" else b"fixture rejection log") in result.stderr, result.stderr
        assert saved == (digest(disk), digest(bundle / "Contents/Resources/app.sqpak"))
    # The native SDK can link both targets without a second Rust toolchain.
    swift = root / "Probe.swift"
    swift.write_text('print("StrangeQuark.RuntimeHooks/0001=T")')
    slices = []
    for arch in ("arm64", "x86_64"):
        thin = root / arch
        run("xcrun", "swiftc", "-O", "-module-cache-path", root / "swift-cache",
            "-target", f"{arch}-apple-macos12", swift, "-o", thin)
        slices.append(thin)
    run("lipo", "-create", *slices, "-output", runtime)
    result = run(*build, env=clean)
    universal = Path(json.loads(run(*build, "--dry-run", env=clean).stdout)["path"])
    for target in ("darwin-x86_64", "darwin-aarch64"):
        assert f"{universal} ({universal.stat().st_size} bytes, {target})".encode() in result.stdout
    run("hdiutil", "attach", "-readonly", "-nobrowse", "-noautoopen", "-mountpoint", mount, universal)
    try:
        app = mount / bundle.name
        run("codesign", "--verify", "--all-architectures", "--strict", "--deep", app)
        for arch, expected in [("x86_64", intel_entitlements), ("arm64", arm_entitlements)]:
            ent = run("codesign", "-d", "--arch", arch, "--entitlements", "-", "--xml", app).stdout
            assert plistlib.loads(ent) == expected
        assert run(app / "Contents/MacOS/Notes").stdout.strip() == b"StrangeQuark.RuntimeHooks/0001=0"
    finally:
        run("hdiutil", "detach", mount)
    print("verified universal update records and architecture-specific entitlements")
    print("verified sealed app, signature, handlers, read-only DMG, Applications link and failed-upgrade rollback")
