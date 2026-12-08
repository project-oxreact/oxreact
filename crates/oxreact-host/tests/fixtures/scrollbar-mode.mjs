// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { PNG } from "pngjs";
import { OxreactDriver } from "../../../../tests/compat/src/oxreact-driver.mjs";

const [binaryPath, pack] = process.argv.slice(2);
for (const [flag, expected] of [[null, [77, 69]], ["0", [100, 80]], ["1", [77, 69]]]) {
  const driver = await OxreactDriver.launch({
    binaryPath, args: [pack], headless: true,
    env: { OXREACT_VISIBLE_SCROLLBARS: flag },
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

if (process.platform === "darwin") {
  const driver = await OxreactDriver.launch({
    binaryPath, args: [pack], headless: true,
    env: { OXREACT_VISIBLE_SCROLLBARS: "1", OXREACT_TEST_CLASSIC_SCROLLBARS: "1" },
  });
  try {
    assert.deepEqual(await driver.eval(`(() => {
      const port = document.body.appendChild(document.createElement("div"));
      port.style.cssText = "width:100px;height:80px;overflow:scroll";
      return [port.clientWidth, port.clientHeight];
    })()`), [85, 65]);
  } finally {
    await driver.close();
  }
}

// Authored geometry is identical on all three platforms. Keep the pointer
// pressed across a present so the screenshot exercises compositor state.
const driver = await OxreactDriver.launch({
  binaryPath, args: [pack], headless: true, width: 400, height: 320,
  env: { OXREACT_VISIBLE_SCROLLBARS: "1" },
});
try {
  await driver.eval(`(() => {
    document.body.innerHTML = '<input id="field"><div id="port"><div id="content"></div></div>';
    const sheet = document.head.appendChild(document.createElement("style"));
    sheet.textContent = "#port{position:absolute;left:0;top:0;width:120px;height:120px;overflow:auto}" +
      "#content{width:250px;height:520px}#port::-webkit-scrollbar{width:23px;height:11px}" +
      "#port::-webkit-scrollbar-track{background:blue}#port::-webkit-scrollbar-thumb{background:red;height:23px}" +
      "#port::-webkit-scrollbar-thumb:hover{background:lime}#port::-webkit-scrollbar-thumb:active{background:yellow}";
    document.getElementById("field").focus();
    globalThis.events = [];
    for (const type of ["pointerdown", "mousedown", "pointerup", "mouseup", "click", "scroll"]) {
      document.addEventListener(type, event => events.push([type, event.target.id]), true);
    }
  })()`);
  await driver.waitForIdle(2);
  const mouse = (kind, x, y, buttons) => driver.request("input.pointer", {
    kind, x, y, button: 0, buttons, pointerId: 1, modifiers: 0,
  });
  const color = async () => {
    const { data, width } = PNG.sync.read(await driver.screenshot());
    const start = (8 * width + 110) * 4;
    return data.toString("hex", start, start + 3);
  };
  assert.equal(await color(), "ff0000");
  await mouse("move", 110, 8, 0);
  assert.equal(await color(), "00ff00");
  await mouse("down", 110, 8, 1);
  assert.equal(await color(), "ffff00");
  await mouse("move", 230, 75, 1);
  await driver.waitForIdle(2);
  await mouse("up", 230, 75, 0);
  await driver.waitForIdle(2);
  assert.equal(await driver.eval('document.getElementById("port").scrollTop'), 320);
  assert.equal(await driver.eval("document.activeElement.id"), "field");
  assert.deepEqual(await driver.eval("events"), [
    ["pointerdown", "port"], ["mousedown", "port"], ["scroll", "port"],
    ["pointerup", "port"], ["mouseup", "port"],
  ]);
} finally {
  await driver.close();
}
