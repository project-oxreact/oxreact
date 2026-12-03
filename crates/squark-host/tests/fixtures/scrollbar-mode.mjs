// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { SquarkDriver } from "../../../../tests/compat/src/squark-driver.mjs";

const [binaryPath, pack] = process.argv.slice(2);
for (const [flag, expected] of [[null, [100, 80]], ["1", [77, 69]]]) {
  const driver = await SquarkDriver.launch({
    binaryPath, args: [pack], headless: true,
    env: { SQUARK_VISIBLE_SCROLLBARS: flag },
  });
  try {
    const size = await driver.eval(`(() => {
      const sheet = document.head.appendChild(document.createElement("style"));
      sheet.textContent = "#port::-webkit-scrollbar {width:23px;height:11px}";
      const port = document.body.appendChild(document.createElement("div"));
      port.id = "port";
      port.style.cssText = "width:100px;height:80px;overflow:scroll";
      return [port.clientWidth, port.clientHeight];
    })()`);
    assert.deepEqual(size, expected);
  } finally {
    await driver.close();
  }
}
