// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { setTimeout as sleep } from "node:timers/promises";
import { SquarkDriver } from "../../../../tests/compat/src/squark-driver.mjs";

const [runtime, pack] = process.argv.slice(2);
const driver = await SquarkDriver.launch({binaryPath: runtime, args: [pack], width: 420, height: 300, headless: false});
async function waitFor(expression) {
  for (let n = 0; n < 160; n++) {
    if (await driver.eval(expression)) return;
    await sleep(25);
  }
  assert.fail(`timed out waiting for ${expression}: ${JSON.stringify(await driver.eval("[log, errors]"))}\n${driver.stderrText()}`);
}

try {
  await waitFor("log.includes('menu-set')");
  await driver.eval(`(() => {
    const style = document.head.appendChild(document.createElement("style"));
    style.textContent = "[role=menubar], [role=menu] {display:none!important}";
    const frame = document.body.appendChild(document.createElement("iframe"));
    const field = frame.contentDocument.body.appendChild(frame.contentDocument.createElement("input"));
    field.id = "focus";
    field.onblur = () => log.push("blur");
    field.focus();
    return true;
  })()`);
  assert.equal(await driver.queryCount("[role=menubar]"), 0);
  assert.equal(await driver.eval("frames.length"), 1);
  await driver.press("F10"); await driver.press("ArrowDown"); await driver.press("Enter");
  await waitFor("log.includes('menu:file.open')");
  await driver.press("x");
  assert.equal(await driver.eval("frames[0].document.activeElement.value"), "x");
  assert.equal(await driver.eval("log.includes('blur')"), false);
  await driver.press("F10"); await driver.press("ArrowDown");
  await driver.eval(`globalThis[Symbol.for('strange-quark.native')].window.setMenu(null).then(() => log.push("clear")), true`);
  await waitFor("log.includes('clear')");
  await driver.press("Enter");
  assert.equal(await driver.eval("log.filter(x => x === 'menu:file.open').length"), 1);
} finally {
  await driver.close();
}
