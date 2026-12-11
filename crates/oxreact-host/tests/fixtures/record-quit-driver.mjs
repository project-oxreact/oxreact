// SPDX-License-Identifier: MIT
// A recording that ends in `app.quit` is a complete file: the process exits
// cleanly, and replay plays it to its End event with no "cut short" report.

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";

import { OxreactDriver } from "../../../../tests/compat/src/oxreact-driver.mjs";

const [binaryPath, pack, tap] = process.argv.slice(2);
const driver = await OxreactDriver.launch({
  binaryPath,
  args: [pack, "--record-journal", tap],
  width: 120,
  height: 100,
  timeoutMs: 15_000,
});

try {
  await driver.waitForIdle(2);
  await driver.request("app.quit", {}, 5_000);
  const child = driver._child;
  const exit = child.exitCode === null
    ? await Promise.race([
        new Promise((resolve) => child.once("exit", (code, signal) => resolve({ code, signal }))),
        new Promise((_, reject) => setTimeout(() => reject(new Error("runtime did not exit within 10 seconds")), 10_000)),
      ])
    : { code: child.exitCode, signal: child.signalCode };
  assert.deepEqual(exit, { code: 0, signal: null }, `runtime exit: ${JSON.stringify(exit)}\n${driver.stderrText()}`);
  assert.ok(fs.existsSync(tap), "the recording was not written");

  const replay = spawnSync(binaryPath, ["--replay", tap], { encoding: "utf8", timeout: 30_000 });
  assert.match(replay.stdout, /frame 1: /, `replay output:\n${replay.stdout}\n${replay.stderr}`);
  assert.doesNotMatch(replay.stderr, /cut short/, "a clean quit left a recording that is cut short");
  assert.equal(replay.status, 0, `replay failed:\n${replay.stdout}\n${replay.stderr}`);
} finally {
  await driver.close();
}
