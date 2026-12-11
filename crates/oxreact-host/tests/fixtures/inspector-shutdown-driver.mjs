// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import { once } from "node:events";
import { OxreactDriver } from "../../../../tests/compat/src/oxreact-driver.mjs";

const [binaryPath, pack] = process.argv.slice(2);
const driver = await OxreactDriver.launch({ binaryPath, args: [pack, "--inspect-brk=0"], width: 120, height: 100 });
try {
  // Before the first frame, the startup wait still accepts lifecycle calls.
  const { windows: [page] } = await driver.request("window.list");
  assert.equal(page.ready, false);
  await assert.rejects(driver.eval("1"), /debugger paused/);
  const exit = once(driver._child, "exit");
  await driver.request("app.quit", {}, 3000);
  assert.deepEqual(await exit, [0, null], driver.stderrText());
} finally {
  await driver.close();
}
