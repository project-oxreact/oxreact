// SPDX-License-Identifier: MIT
//
// Drives the real runtime's developer overlays through test control: a
// screenshot with them off, on, and off again must be byte-identical at the
// ends and different in the middle.

import assert from "node:assert/strict";
import path from "node:path";

import { PNG } from "pngjs";

import { OxreactDriver, controlSocketPath } from "../../../../tests/compat/src/oxreact-driver.mjs";

const [runtime, pack, output] = process.argv.slice(2);
const driver = await OxreactDriver.launch({
  binaryPath: runtime,
  args: [pack],
  socketPath:
    process.platform === "win32" ? controlSocketPath("overlays") : path.join(output, "oxreact.sock"),
  width: 80,
  height: 60,
  dpr: 1,
  headless: true,
});

async function shot() {
  await driver.waitForIdle();
  return PNG.sync.read(await driver.screenshot());
}
function differs(a, b) {
  return !a.data.equals(b.data);
}

try {
  const plain = await shot();
  assert.deepEqual(await driver.overlays(), []);

  // Every box outlined: the picture changes.
  assert.deepEqual(await driver.setOverlays("layout-all"), ["layout-all"]);
  assert.deepEqual(await driver.overlays(), ["layout-all"]);
  const outlined = await shot();
  assert.ok(differs(plain, outlined), "layout-all draws something");

  // The box under the pointer, with its margin, border and padding.
  assert.deepEqual(await driver.setOverlays(["layout"]), ["layout"]);
  const rect = await driver.queryRect("#clipped");
  await driver.move(rect.x + 2, rect.y + 2);
  const hovered = await shot();
  assert.ok(differs(plain, hovered), "layout draws the hovered element's box model");
  assert.ok(differs(outlined, hovered));

  // Several at once, then the order of names does not matter.
  assert.deepEqual(await driver.setOverlays("tiles,layout"), ["layout", "tiles"]);
  assert.deepEqual(await driver.setOverlays("all"), [
    "layout", "layout-all", "paint-flash", "layers", "tiles", "overdraw", "atlas",
  ]);
  await shot();

  // A bad name is an error and leaves the overlays as they were.
  await assert.rejects(driver.setOverlays("layuot"), /unknown overlay/);
  assert.equal((await driver.overlays()).length, 7);

  // Off again: nothing of them is left.
  assert.deepEqual(await driver.setOverlays("none"), []);
  await driver.move(1, 1);
  const off = await shot();
  assert.ok(off.data.equals(plain.data), "overlays off is byte-identical to before they were on");
} finally {
  await driver.close();
}
