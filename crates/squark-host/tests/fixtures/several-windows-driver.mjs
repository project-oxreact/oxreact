// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import { PNG } from "pngjs";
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
  const list = async () => (await driver.request("window.list")).windows;
  const [main] = await list();
  assert.equal(main.label, "main");
  await assert.rejects(driver.request("window.open", {url: "https://example.org/"}), /app origin/);
  await assert.rejects(driver.request("window.open", {url: "/other%2ehtml"}), /cannot open this document/);
  const { windowId: child } = await driver.request("window.open", {url: "/draw/board?mode=edit#top"});
  const target = (windowId, method, params = {}) => driver.request(method, params, { windowId });
  const evaluate = async (windowId, script) => (await target(windowId, "dom.eval", { script })).value;
  const fill = color => `(() => {
    const cover = document.createElement("div");
    cover.style.cssText = "position:fixed;inset:0;background:${color};z-index:100";
    document.body.appendChild(cover);
    globalThis.marker = "${color}";
    return globalThis.marker;
  })()`;
  const pixel = async windowId => {
    await target(windowId, "frame.waitIdle", { frames: 2 });
    const { pngBase64 } = await target(windowId, "frame.screenshot");
    const { data } = PNG.sync.read(Buffer.from(pngBase64, "base64"));
    return [...data.subarray(0, 4)];
  };

  assert.deepEqual((await list()).map(w => [w.windowId, w.ready]), [[main.windowId, true], [child, true]]);
  assert.equal(await evaluate(child, "location.pathname + location.search + location.hash"), "/draw/board?mode=edit#top");
  await evaluate(main.windowId, "Array.prototype.squarkOwner = 1, document.body.id = 'primary', true");
  assert.deepEqual(await evaluate(child, "[[].squarkOwner ?? null, document.body.id, new URL('next', location.href).pathname]"),
    [null, "", "/draw/next"]);
  await evaluate(main.windowId, fill("red"));
  assert.equal(await evaluate(child, "typeof globalThis.marker"), "undefined");
  await evaluate(child, fill("blue"));
  assert.equal(await driver.eval("globalThis.marker"), "red");
  assert.deepEqual(await pixel(main.windowId), [255, 0, 0, 255]);
  assert.deepEqual(await pixel(child), [0, 0, 255, 255]);
  assert.equal((await target(child, "frame.nextPresented")).windowId, child);
  await assert.rejects(target("9999", "dom.eval", { script: "1" }), /unknown windowId/);

  assert.deepEqual(await driver.request("window.requestClose"), { closed: true });
  await assert.rejects(driver.eval("document.title"), /primary window closed/);
  await assert.rejects(target(main.windowId, "frame.nextPresented"), /window closed/);
  assert.deepEqual(await pixel(child), [0, 0, 255, 255]);
  const another = await driver.request("window.open");
  assert.notEqual(another.windowId, child);
  await target(another.windowId, "window.requestClose");
  assert.deepEqual((await list()).map(w => w.windowId), [child]);
  assert.equal(driver.stderrText().match(/squark-startup device /g)?.length, 1);
} finally {
  await driver.close();
}
