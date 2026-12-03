// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import { SquarkDriver } from "../../../../tests/compat/src/squark-driver.mjs";

const [runtime, pack] = process.argv.slice(2);
const driver = await SquarkDriver.launch({
  binaryPath: runtime,
  args: [pack],
  width: 160,
  height: 120,
  headless: false,
});
try {
  const child = await driver.request("window.open");
  assert.equal(typeof child.windowId, "string");
  assert.deepEqual(await driver.request("window.requestClose"), { closed: true });
  await assert.rejects(driver.eval("document.title"), /primary window closed/);
  const another = await driver.request("window.open");
  assert.notEqual(another.windowId, child.windowId);
  assert.equal(driver.stderrText().match(/squark-startup device /g)?.length, 1);
} finally {
  await driver.close();
}
