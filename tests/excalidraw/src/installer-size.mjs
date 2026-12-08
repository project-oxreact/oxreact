// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { repoRoot } from "./build.mjs";
import { repoRelative, scratchTempDir } from "./platform.mjs";

const run = (command, args, options = {}) =>
  execFileSync(command, args, { encoding: "utf8", timeout: 120_000, ...options });

// Logical regular-file bytes. Symlinks and directory metadata use filesystem-
// dependent space. In particular, never follow the /Applications link on a DMG.
export function payloadBytes(file) {
  const stat = fs.lstatSync(file);
  if (stat.isFile()) return stat.size;
  if (!stat.isDirectory()) return 0;
  return fs.readdirSync(file).reduce((sum, child) => sum + payloadBytes(path.join(file, child)), 0);
}

function startup(binary, image) {
  if (process.env.OXREACT_WINDOW_TESTS !== "1") {
    return { status: "not measured", reason: "set OXREACT_WINDOW_TESTS=1 on a Linux desktop with FUSE" };
  }
  const samples = JSON.parse(run("python3", [
    path.join(repoRoot, "tests/excalidraw/appimage-startup.py"), binary, image,
  ], { timeout: 300_000 }));
  const medianMs = {};
  for (const mode of ["direct", "fuser", "extract"]) {
    const times = samples.filter(sample => sample.mode === mode).map(sample => sample.ms).sort((a, b) => a - b);
    assert.equal(times.length, 5);
    medianMs[mode] = times[2];
  }
  return {
    samples, medianMs,
    mountOverheadMs: Number((medianMs.fuser - medianMs.direct).toFixed(1)),
    extractionOverheadMs: Number((medianMs.extract - medianMs.direct).toFixed(1)),
  };
}

async function windowsFootprint(installer, enabled) {
  if (!enabled) {
    return { installedBytes: null, temporaryPayloadBytes: null,
      note: "Use --windows-install in a disposable Windows user profile for a fresh install and uninstall." };
  }
  const folder = name => run("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command",
    `[Environment]::GetFolderPath('${name}')`]).trim();
  const root = path.join(folder("LocalApplicationData"), "Programs", installer.identifier);
  const links = path.join(folder("Programs"), installer.identifier);
  for (const entry of [root, links]) assert.ok(!fs.existsSync(entry), `Existing installation at ${entry}`);
  const key = `HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Uninstall\\${installer.identifier}`;
  assert.equal(run("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command",
    "Test-Path -LiteralPath $env:OX_BENCH_UNINSTALL_KEY"], {
    env: { ...process.env, OX_BENCH_UNINSTALL_KEY: key },
  }).trim(), "False", "Expected a fresh profile without an uninstall registration");
  run(installer.path, ["/S"]);
  try {
    const current = path.join(root, "current");
    const bytes = payloadBytes(current);
    return {
      installedBytes: bytes + payloadBytes(links), temporaryPayloadBytes: bytes,
      note: "Fresh install. Setup stages the current payload, then moves those files in place. Installed bytes include the Start shortcut.",
    };
  } finally {
    run(path.join(root, "current/uninstall.exe"), ["/S"]);
    const deadline = Date.now() + 30_000;
    while ((fs.existsSync(root) || fs.existsSync(links)) && Date.now() < deadline) await delay(100);
    assert.ok(!fs.existsSync(root) && !fs.existsSync(links), "Uninstall did not remove the benchmark installation");
  }
}

export async function measureInstaller(artifact, { windowsInstall = false } = {}) {
  const installer = artifact.installer;
  const downloadBytes = fs.statSync(installer.path).size;
  assert.ok(downloadBytes > 0);
  const result = {
    os: installer.os, architectures: installer.architectures, kind: installer.kind,
    path: repoRelative(repoRoot, installer.path), packedAppBytes: artifact.bytes, downloadBytes,
    launcher: { status: "not applicable", reason: "The installed app starts its executable directly." },
  };
  if (installer.kind === "Nsis") return { ...result, ...await windowsFootprint(installer, windowsInstall) };

  const scratch = scratchTempDir(repoRoot, "installer-size-");
  try {
    if (installer.kind === "AppImage") {
      run(installer.path, ["--appimage-extract"], { cwd: scratch });
      const extracted = payloadBytes(path.join(scratch, "squashfs-root"));
      return {
        ...result, installedBytes: downloadBytes, temporaryPayloadBytes: { mount: 0, extract: extracted },
        note: "The executable image stays in place. Extraction writes a private AppDir on each launch.",
        launcher: startup(artifact.binary, installer.path),
      };
    }
    assert.equal(installer.kind, "Dmg");
    run("hdiutil", ["attach", "-readonly", "-nobrowse", "-noautoopen", "-mountpoint", scratch, installer.path]);
    let installedBytes;
    try {
      installedBytes = payloadBytes(path.join(scratch, path.basename(artifact.bundle)));
      assert.equal(installedBytes, payloadBytes(artifact.bundle));
    } finally {
      run("hdiutil", ["detach", scratch]);
    }
    return {
      ...result, installedBytes, temporaryPayloadBytes: 0,
      note: "Drag copies the app from the read-only volume. No separate temporary app payload is extracted.",
    };
  } finally {
    // An unsuccessful detach can leave a read-only volume mounted here.
    if (installer.kind === "Dmg") fs.rmdirSync(scratch);
    else fs.rmSync(scratch, { recursive: true, force: true });
  }
}
