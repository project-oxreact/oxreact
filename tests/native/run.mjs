// SPDX-License-Identifier: MIT
// End-to-end check of native modules: `oxreact build` links module/ into an
// app runtime, then the packed binary runs headless under test control and
// the page's results are read back. Needs a GPU adapter (lavapipe works).
//
//   node tests/native/run.mjs [--skip-build]

import { execFileSync, spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";
import assert from "node:assert/strict";

import { OxreactDriver } from "../compat/src/oxreact-driver.mjs";
import { launchable } from "../excalidraw/src/build.mjs";

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, "../..");
const oxreact = path.join(root, `target/debug/oxreact${process.platform === "win32" ? ".exe" : ""}`);
const output = path.join(here, "dist/native-fixture");

if (!process.argv.includes("--skip-build")) {
  execFileSync(oxreact, ["build", "--no-installer", "--developer-hooks"], { cwd: here, stdio: "inherit", timeout: 3_600_000 });
}

const { bundle, executable } = launchable(output);
if (process.platform === "darwin") {
  assert.ok(bundle, "oxreact build produced a macOS app bundle");
  execFileSync("codesign", ["--verify", "--deep", "--strict", bundle], { timeout: 10_000 });
  const signature = spawnSync("codesign", ["-dv", bundle], { encoding: "utf8", timeout: 10_000 });
  assert.equal(signature.status, 0, signature.error?.message ?? signature.stderr);
  assert.match(signature.stderr, /^Signature=adhoc$/m);
}
const driver = await OxreactDriver.launch({ binaryPath: executable, headless: true, width: 640, height: 480, timeoutMs: 60_000 });
try {
  const deadline = Date.now() + 30_000;
  while ((await driver.queryText("#status")) !== "ready") {
    if (Date.now() > deadline) throw new Error(`page did not finish: ${driver.stderrText()}`);
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
  const results = await driver.eval("results");
  assert.deepEqual(results.modules, ["fixture", "tauri-fixture"], "only enabled modules are callable");
  assert.deepEqual(results.echo, { ok: { label: "x", value: [1, "two", { three: 3 }] } });
  assert.deepEqual(results.fail, { err: "No such file" });
  assert.deepEqual(results.count, [1, 2]);
  assert.match(results.unlisted.err, /not available/);
  assert.match(results.badArgs.err, /missing field `value`/);
  assert.deepEqual(results.delayed, { ok: 5 });
  assert.equal(results.tauri, "Tauri says hello");
  assert.equal(results.burst.count, 10000);
  assert.equal(results.burst.ticks, 10000, "every event arrives");
  assert.equal(results.burst.ordered, true, "events arrive in emission order");
  console.log(`native modules: ok (10000 events in ${results.burst.ms} ms)`);
} finally {
  await driver.close();
}
