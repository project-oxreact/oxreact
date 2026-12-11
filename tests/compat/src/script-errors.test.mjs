// SPDX-License-Identifier: MIT
// Uncaught errors and unhandled rejections reach `error`, `unhandledrejection`
// and `rejectionhandled` listeners in the same shape and count as Chromium,
// in the window, a same-origin iframe, a worker and the places a page's
// JavaScript runs from: scripts, timers, frames, microtasks, observers.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { ChromiumDriver } from "./chromium-driver.mjs";
import { OxreactDriver } from "./oxreact-driver.mjs";

const root = fileURLToPath(new URL("../../../", import.meta.url));
const fixture = path.join(root, "tests/fixtures/script-errors");

async function settled(driver) {
  const deadline = Date.now() + 15_000;
  while (!(await driver.eval("window.__done === true"))) {
    assert.ok(Date.now() < deadline, "the page never finished");
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  return JSON.parse(await driver.eval("JSON.stringify(window.__log)"));
}

const key = (row) => JSON.stringify(row);

test("script errors and unhandled rejections match Chromium", {
  skip: process.env.OXREACT_GPU_TESTS !== "1", timeout: 90_000,
}, async () => {
  const chromium = await ChromiumDriver.launch({ distDir: fixture });
  let expected;
  try {
    expected = await settled(chromium);
  } finally {
    await chromium.close();
  }
  const suffix = process.platform === "win32" ? ".exe" : "";
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "script-errors-"));
  let driver;
  try {
    const pack = path.join(work, "errors.oxpak");
    execFileSync(process.env.OXREACT_BIN ?? path.join(root, "target/debug/oxreact" + suffix),
      ["pack", fixture, "--out", pack], { timeout: 15_000 });
    driver = await OxreactDriver.launch({
      binaryPath: process.env.OXREACT_RUNTIME_BIN ?? path.join(root, "target/debug/oxreact-runtime" + suffix),
      args: [pack], width: 520, height: 400, gpuAdapter: process.env.OXREACT_GPU_ADAPTER,
    });
    const actual = await settled(driver);
    // Chromium orders some events differently across contexts; compare as sets.
    assert.deepEqual(actual.map(key).sort(), expected.map(key).sort());
  } finally {
    await driver?.close();
    fs.rmSync(work, { recursive: true, force: true });
  }
});
