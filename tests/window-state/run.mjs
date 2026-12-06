// SPDX-License-Identifier: MIT
// Live check of persisted window state. Builds an app whose config opts in,
// drives the real windows through test control, and inspects the store the
// runtime writes under a disposable XDG_DATA_HOME.
//
//   node scripts/with-timeout.mjs 600 node tests/window-state/run.mjs
//   node tests/window-state/run.mjs --skip-build
//   node tests/window-state/run.mjs --x11        (no WAYLAND_DISPLAY)
//
// Needs a visible desktop and a GPU adapter. Not part of `npm test`.

import { execFileSync } from "node:child_process";
import assert from "node:assert/strict";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { SquarkDriver } from "../compat/src/squark-driver.mjs";
import { launchable } from "../excalidraw/src/build.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, "../..");
const fixture = path.join(root, "tests/fixtures/window-state-app");
const buildDir = path.join(root, "target/window-state");
const squark = path.join(root, `target/debug/squark${process.platform === "win32" ? ".exe" : ""}`);
const runtime = path.join(root, `target/debug/squark-runtime${process.platform === "win32" ? ".exe" : ""}`);
const identifier = "app.strange-quark.window-state-fixture";
const xdg = fs.mkdtempSync(path.join(os.tmpdir(), "squark-window-state-"));

const skipBuild = process.argv.includes("--skip-build");
const x11 = process.argv.includes("--x11");

function build(config, out) {
  const args = ["build", "--no-installer", "--developer-hooks", "--config", config, "--out", out, fixture];
  if (fs.existsSync(runtime)) args.splice(1, 0, "--runtime", runtime);
  execFileSync(squark, args, { stdio: "inherit", timeout: 900_000 });
  return launchable(out).executable;
}

function snapshotPath(label) {
  const app = path.join(xdg, "strange-quark", `app-${Buffer.from(identifier).toString("hex")}`);
  const file = crypto.createHash("sha256").update(label).digest("hex");
  return path.join(app, "window-state", `${file}.json`);
}

async function waitFor(check, timeout, message) {
  const deadline = Date.now() + timeout;
  for (;;) {
    const value = await check();
    if (value) return value;
    if (Date.now() > deadline) throw new Error(message);
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
}

async function windowList(driver) {
  return (await driver.request("window.list", {})).windows;
}

async function evalIn(driver, windowId, script) {
  return (await driver.request("dom.eval", { script }, { windowId })).value;
}

async function ready(driver) {
  await waitFor(
    async () => (await driver.queryText("#status")) === "ready",
    30_000,
    `fixture did not finish loading:\n${driver.stderrText()}`,
  );
}

async function launch(executable) {
  const driver = await SquarkDriver.launch({
    binaryPath: executable,
    headless: false,
    env: {
      XDG_DATA_HOME: xdg,
      ...(x11 ? { WAYLAND_DISPLAY: null } : {}),
    },
    timeoutMs: 60_000,
  });
  await ready(driver);
  return driver;
}

let main;
let mainExecutable;
try {
  // 1. A live app opts in, saves both windows and leaves a snapshot per label.
  mainExecutable = skipBuild
    ? launchable(path.join(buildDir, "window-state-fixture")).executable
    : build(path.join(fixture, "squark.config.json"), path.join(buildDir, "window-state-fixture"));
  main = await launch(mainExecutable);
  const info = await main.eval("windowStateInfo");
  assert.equal(info.available, true, "native.windowState is present when shell.windowState is on");
  assert.equal(info.label, "main");
  assert.equal(info.path, "/");

  await main.eval("saveWindowState()");
  const mainFile = snapshotPath("main");
  await waitFor(() => fs.existsSync(mainFile), 10_000, "the primary window wrote no snapshot");
  let saved = JSON.parse(fs.readFileSync(mainFile, "utf8"));
  assert.equal(saved.version, 1);
  assert.equal(saved.label, "main");
  assert.ok(saved.normal.width > 0 && saved.normal.height > 0, "normal size was saved");
  assert.ok(saved.normal.scale > 0, "the scale hint was saved");
  assert.ok(saved.monitor, "the monitor hint was saved");
  const wayland = process.platform === "linux" && !x11;
  if (wayland) {
    // The compositor owns placement; the runtime never asks for a position.
    assert.equal(saved.normal.relative, undefined);
    assert.equal(saved.normal.absolute, undefined);
  } else {
    assert.ok(saved.normal.relative, "the monitor-relative position was saved");
    assert.ok(saved.normal.absolute, "the absolute position was saved");
  }

  await main.eval("openEditor()");
  const editor = await waitFor(
    async () => (await windowList(main)).find((window) => window.label === "editor" && window.ready),
    15_000,
    "the named editor window did not open",
  );
  const editorInfo = await evalIn(main, editor.windowId, "windowStateInfo");
  assert.equal(editorInfo.label, "editor");
  assert.equal(editorInfo.path, "/editor");
  assert.equal(editorInfo.available, true);
  await evalIn(main, editor.windowId, "saveWindowState()");
  const editorFile = snapshotPath("editor");
  await waitFor(() => fs.existsSync(editorFile), 10_000, "the editor window wrote no snapshot");
  assert.equal(JSON.parse(fs.readFileSync(editorFile, "utf8")).label, "editor");

  // Auto-named windows are ephemeral: opening one must not create a snapshot.
  await main.eval("openEphemeral()");
  const ephemeral = await waitFor(
    async () => (await windowList(main)).find((window) => window.label.startsWith("window-") && window.ready),
    15_000,
    "the ephemeral window did not open",
  );
  await new Promise((resolve) => setTimeout(resolve, 300));
  assert.equal(
    fs.existsSync(snapshotPath(ephemeral.label)),
    false,
    "an auto-named window must not persist its state",
  );

  await main.request("window.requestClose", {}, { windowId: editor.windowId });
  await waitFor(
    async () => !(await windowList(main)).some((window) => window.label === "editor"),
    10_000,
    "the editor window did not close",
  );
  await main.close();
  main = null;

  // 2. A hand-written snapshot is restored on the next launch.
  saved = JSON.parse(fs.readFileSync(mainFile, "utf8"));
  saved.normal.width = 520;
  saved.normal.height = 410;
  saved.normal.relative = [40, 32];
  if (saved.monitor) {
    saved.normal.absolute = [saved.monitor.x + 40, saved.monitor.y + 32];
  }
  fs.writeFileSync(mainFile, JSON.stringify(saved));
  const tiling = Boolean(process.env.HYPRLAND_INSTANCE_SIGNATURE || process.env.SWAYSOCK);
  const restored = await launch(mainExecutable);
  const close = (actual, expected) => Math.abs(actual - expected) <= 2;
  let restoredSize = false;
  try {
    const info = await restored.eval("windowStateInfo");
    restoredSize = close(info.width, 520) && close(info.height, 410);
    if (restoredSize) {
      assert.ok(close(info.width, 520), "the saved logical width is restored");
      assert.ok(close(info.height, 410), "the saved logical height is restored");
    } else if (tiling) {
      console.log(
        `window state: the tiling compositor overrode the restored size (${info.width}x${info.height})`,
      );
    } else {
      assert.ok(close(info.width, 520), "the saved logical width is restored");
      assert.ok(close(info.height, 410), "the saved logical height is restored");
    }
  } finally {
    await restored.close();
  }
  if (restoredSize && !tiling) {
    const after = JSON.parse(fs.readFileSync(mainFile, "utf8"));
    assert.ok(close(after.normal.width, 520), `closing rewrote ${after.normal.width}`);
    assert.ok(close(after.normal.height, 410), `closing rewrote ${after.normal.height}`);
  }

  // 3. Without the opt-in the page sees no API at all.
  const off = await launch(
    build(
      path.join(fixture, "squark.config.no-state.json"),
      path.join(buildDir, "window-state-fixture-off"),
    ),
  );
  try {
    assert.equal((await off.eval("windowStateInfo")).available, false);
  } finally {
    await off.close();
  }

  console.log(`window state: ok (${x11 ? "X11" : "Wayland"}; store ${xdg})`);
} catch (error) {
  console.error(main?.stderrText?.() ?? "");
  throw error;
} finally {
  if (main) await main.close().catch(() => {});
  fs.rmSync(xdg, { recursive: true, force: true });
}
