// SPDX-License-Identifier: MIT
// Run from a desktop session after building the debug CLI and runtime.
import { spawn } from "node:child_process";
import { once } from "node:events";
import { mkdtemp, rm } from "node:fs/promises";
import os from "node:os";
import { createInterface } from "node:readline";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { runWithTimeout } from "../../../scripts/with-timeout.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, "../../..");
const mac = process.platform === "darwin";

async function checked(tool, args, seconds, probe = false) {
  let status;
  try {
    status = await runWithTimeout(tool, args, seconds * 1000, { cwd: root });
  } catch (error) {
    if (probe && error.code === "ENOENT") {
      console.log("SKIP missing " + tool);
      return false;
    }
    throw error;
  }
  if (probe && status === 77) return false;
  if (probe && tool === "xcrun" && status === 1) {
    console.log("SKIP macOS Swift compiler unavailable");
    return false;
  }
  if (status !== 0) throw new Error(tool + " exited with status " + status);
  return true;
}

async function run() {
  if ((!mac && process.platform !== "win32") || process.env.OXREACT_WINDOW_TESTS !== "1") {
    console.log("SKIP native AX/UIA requires macOS or Windows and OXREACT_WINDOW_TESTS=1");
    return;
  }
  const tmp = await mkdtemp(path.join(os.tmpdir(), "oxreact-accessibility-"));
  try {
    const inspector = mac ? path.join(tmp, "ax-driver") : "powershell.exe";
    const args = mac ? [] : ["-NoLogo", "-NoProfile", "-NonInteractive", "-MTA", "-File", path.join(here, "windows.ps1")];
    if (mac) {
      if (!await checked("xcrun", ["--find", "swiftc"], 10, true)) return;
      await checked("xcrun", ["swiftc", path.join(here, "macos.swift"), "-o", inspector], 90);
    }
    if (!await checked(inspector, [...args, mac ? "--probe" : "-Probe"], 20, true)) return;

    const suffix = mac ? "" : ".exe";
    const bin = path.join(root, "target", "debug");
    const fixture = path.join(here, "fixture");
    const name = "accessibility-fixture";
    const output = path.join(tmp, name + (mac ? ".app" : suffix));
    await checked(path.join(bin, "oxreact" + suffix), ["build", "--no-installer", "--runtime",
      path.join(bin, "oxreact-runtime" + suffix), "--config", path.join(fixture, "oxreact.config.json"),
      "--out", output, fixture], 90);

    const app = spawn(mac ? path.join(output, "Contents", "MacOS", name) : output, [], {
      stdio: ["ignore", "inherit", "pipe"],
      env: { ...process.env, OXREACT_STARTUP_PROFILE: "1", OXREACT_ENGINE_TIMINGS: "1" },
    });
    const stopped = once(app, "exit");
    const lines = createInterface({ input: app.stderr });
    // On Windows the fixture HWND stays hidden until its first presentation.
    // Adapter selection alone does not mean a cold WARP device has drawn it.
    const presented = new Promise(resolve => lines.on("line", line => {
      console.error(line);
      if (line === "oxreact-runtime presented its first frame") resolve();
    }));
    // runWithTimeout forwards these signals to the inspector process. Also release the fixture.
    const stop = () => { if (app.exitCode === null && app.signalCode === null) app.kill("SIGKILL"); };
    process.on("SIGINT", stop);
    process.on("SIGTERM", stop);
    let timer;
    try {
      await Promise.race([presented, stopped.then(([code, signal]) => {
        throw new Error("Fixture exited before first presentation: " + (signal ?? code));
      }), new Promise((_, reject) => {
        timer = setTimeout(() => reject(new Error("Fixture did not present its first frame")), 90000);
      })]);
      clearTimeout(timer);
      await checked(inspector, [...args, String(app.pid)], 120);
    } finally {
      clearTimeout(timer);
      stop();
      lines.close();
      process.off("SIGINT", stop);
      process.off("SIGTERM", stop);
      await stopped;
    }
  } finally {
    await rm(tmp, { recursive: true, force: true, maxRetries: 5, retryDelay: 200 });
  }
}

await run();
