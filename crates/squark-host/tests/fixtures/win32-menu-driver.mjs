// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { setTimeout as sleep } from "node:timers/promises";
import { SquarkDriver } from "../../../../tests/compat/src/squark-driver.mjs";

const [binary, pack] = process.argv.slice(2);
const driver = await SquarkDriver.launch({ binaryPath: binary, args: [pack], headless: false });
const request = (windowId, method, params = {}) => driver.request(method, params, { windowId });
const evaluate = async (id, script) => (await request(id, "dom.eval", { script })).value;
const ps = fileURLToPath(new URL("./win32-menu.ps1", import.meta.url));
const api = 'globalThis[Symbol.for("strange-quark.native")].window';
async function until(fn) {
  for (let i = 0; i < 150; i++) {
    if (await fn()) return;
    await sleep(20);
  }
  assert.fail(driver.stderrText());
}

try {
  const [primary] = (await driver.request("window.list")).windows;
  const { windowId: child } = await driver.request("window.open");
  for (const id of [primary.windowId, child]) {
    const title = `squark-menu-${driver._child.pid}-${id}`;
    await evaluate(id, `${api}.setTitle(${JSON.stringify(title)}), ${api}.setMenu([{label:"&File",submenu:[
      {label:"Save",id:"save",accelerator:"Ctrl+S"}, {label:"Checked",id:"check",type:"checkbox",checked:true},
      {label:"Disabled",id:"disabled",enabled:false}]}]), true`);
    await until(async () => (await request(id, "menu.get")).menu[0]?.submenu?.[0]?.id === "save");
  }
  function inspect(id, action) {
    execFileSync("powershell.exe", ["-NoProfile", "-NonInteractive",
      "-File", ps, String(driver._child.pid), `squark-menu-${driver._child.pid}-${id}`, action], { timeout: 8000 });
  }
  inspect(child, "select");
  await until(() => evaluate(child, 'log.includes("menu:save")'));
  assert.equal(await evaluate(primary.windowId, 'log.includes("menu:save")'), false);
  await evaluate(child, `${api}.setMenu(null), true`);
  await until(async () => (await request(child, "menu.get")).menu === null);
  inspect(child, "absent");
  inspect(primary.windowId, "select");
  await until(() => evaluate(primary.windowId, 'log.includes("menu:save")'));
  assert.match(driver.stderrText(), /native-fixture menu 1 save/);
  assert.match(driver.stderrText(), /native-fixture menu 2 save/);
} finally {
  await driver.close();
}
