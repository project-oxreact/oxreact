// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { SquarkDriver } from "../../../../tests/compat/src/squark-driver.mjs";

const [runtime, pack] = process.argv.slice(2);
const driver = await SquarkDriver.launch({
  binaryPath: runtime, args: [pack], headless: true, width: 230, height: 120,
});
const generation = "9007199254740993";
const model = { generation, items: [
  { label: "File", enabled: true, path: [0], mnemonic: { key: "F", offset: 0 }, submenu: [
    { label: "Recent", enabled: true, path: [0, 0], submenu: [
      { label: "<sample>", accelerator: "Ctrl+O", enabled: true, path: [0, 0, 0] },
    ] },
  ] },
] };

try {
  await driver.eval(`(() => {
    globalThis.actions = [];
    document.addEventListener("menuaction", event => actions.push(event.detail));
    document.dispatchEvent(new CustomEvent("menumodel", { detail: ${JSON.stringify(model)} }));
  })()`);
  const color = scheme => driver.eval(`(() => {
    document.documentElement.setAttribute("style", ${JSON.stringify("color-scheme: " + scheme)});
    const bar = getComputedStyle(document.querySelector("[role=menubar]"));
    return [bar.backgroundColor, bar.color];
  })()`);
  const light = await color("light");
  const dark = await color("dark");
  assert.notEqual(light[0], dark[0], "ButtonFace follows the document colour scheme");
  assert.notEqual(light[1], dark[1], "ButtonText follows the document colour scheme");
  await driver.press("F10");
  await driver.press("ArrowDown");
  await driver.press("ArrowRight");
  assert.equal(await driver.queryText("#popup-0-0 .label"), "<sample>");
  assert.equal(await driver.queryCount("sample"), 0);
  assert.equal(await driver.queryText("#popup-0-0 .shortcut"), "Ctrl+O");
  const nested = await driver.queryRect("#popup-0-0");
  assert.ok(nested.width > 0 && nested.x >= 0 && nested.x + nested.width <= 230);
  assert.ok(nested.height > 0 && nested.y >= 0 && nested.y + nested.height <= 120);
  await driver.press("Enter");
  // Use presented coordinates for the pointer path, including the nested row.
  await driver.waitForIdle();
  await driver.click("[role=menubar] .item");
  await driver.waitForIdle();
  const owner = await driver.queryRect("#popup-0 .item");
  await driver.move(owner.x + owner.width / 2, owner.y + owner.height / 2);
  await driver.waitForIdle();
  await driver.click("#popup-0-0 .item");
  const selection = [
    { type: "active", generation, active: true },
    { type: "active", generation, active: false },
    { type: "activate", generation, path: [0, 0, 0] },
  ];
  assert.deepEqual(await driver.eval("actions"), [...selection, ...selection]);
} finally {
  await driver.close();
}
