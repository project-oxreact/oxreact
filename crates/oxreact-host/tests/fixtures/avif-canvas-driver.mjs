// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import { setTimeout as sleep } from "node:timers/promises";

import { OxreactDriver } from "../../../../tests/compat/src/oxreact-driver.mjs";

const [binaryPath, pack] = process.argv.slice(2);
const driver = await OxreactDriver.launch({
  binaryPath,
  args: [pack],
  headless: true,
  width: 80,
  height: 60,
});
try {
  await driver.waitForIdle();
  let ready = false;
  for (let attempt = 0; attempt < 100 && !ready; attempt++) {
    ready = await driver.eval("window.avifCanvasReady ?? false");
    if (!ready) await sleep(20);
  }
  assert.equal(await driver.eval("window.avifCanvasFailed ?? false"), false);
  assert.equal(ready, true, "createImageBitmap did not finish");
  assert.deepEqual(
    await driver.eval(`(() => {
      const canvas = document.getElementById("c");
      return Array.from(canvas.getContext("2d").getImageData(0, 0, 1, 1).data);
    })()`),
    [225, 29, 72, 255],
  );
} finally {
  await driver.close();
}
