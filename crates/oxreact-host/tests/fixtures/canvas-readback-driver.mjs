// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import { setTimeout as sleep } from "node:timers/promises";

import { OxreactDriver } from "../../../../tests/compat/src/oxreact-driver.mjs";

const [binaryPath, pack, mode] = process.argv.slice(2);
const driver = await OxreactDriver.launch({
  binaryPath,
  args: [pack],
  headless: mode === "headless",
  width: 90,
  height: 60,
});
try {
  await driver.waitForIdle();
  assert.equal(await driver.eval("document.documentElement.style.backgroundColor"), "#2468ac");
  assert.equal(await driver.eval("window.canvasAfterPaint()"), "19,87,155,255");
  assert.deepEqual(await driver.eval(`(() => {
    const frames = ["#ff0000", "#0000ff"].map(color => {
      const owner = document.body.appendChild(document.createElement("iframe"));
      const doc = owner.contentDocument;
      const canvas = doc.body.appendChild(doc.createElement("canvas"));
      canvas.width = canvas.height = 2;
      const ctx = canvas.getContext("2d");
      ctx.fillStyle = color;
      ctx.fillRect(0, 0, 2, 2);
      return { owner, ctx };
    });
    const pixel = ctx => [...ctx.getImageData(0, 0, 1, 1).data];
    const values = frames.map(f => pixel(f.ctx));
    frames[0].owner.remove();
    values.push(pixel(frames[1].ctx));
    return values;
  })()`), [[255, 0, 0, 255], [0, 0, 255, 255], [0, 0, 255, 255]]);
  let blob;
  for (let attempt = 0; attempt < 100 && !blob; attempt++) {
    blob = await driver.eval("window.canvasBlob ?? null");
    if (!blob) await sleep(20);
  }
  assert.equal(blob?.[0], "image/webp");
  assert.ok(blob[1] > 20);
} finally {
  await driver.close();
}
