// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { once } from "node:events";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { OxreactDriver } from "../../../../tests/compat/src/oxreact-driver.mjs";

const [binary, pack] = process.argv.slice(2);
const temp = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-menu-"));
const name = "runtime-menu-pack";
const bundle = path.join(temp, name + ".app");
const contents = path.join(bundle, "Contents");
const runtime = path.join(contents, "MacOS", name);
let driver;
try {
  fs.mkdirSync(path.dirname(runtime), { recursive: true });
  fs.copyFileSync(binary, runtime);
  fs.writeFileSync(path.join(contents, "Info.plist"), `<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>test.oxreact.appkit-menu</string>
<key>CFBundleName</key><string>${name}</string>
<key>CFBundleDisplayName</key><string>${name}</string>
<key>CFBundleExecutable</key><string>${name}</string>
<key>CFBundlePackageType</key><string>APPL</string></dict></plist>`);
  execFileSync("/usr/bin/codesign", ["--force", "--sign", "-", bundle]);
  driver = await OxreactDriver.launch({
    binaryPath: runtime, args: [pack], width: 300, height: 200, headless: false,
    env: { OXREACT_APPKIT_FIXTURE: "1" },
  });
  const request = (windowId, method, params = {}) => driver.request(method, params, { windowId });
  const evaluate = async (id, script) => (await request(id, "dom.eval", { script })).value;
  async function until(fn, description) {
    const end = performance.now() + 6500;
    while (performance.now() < end) {
      const value = await fn();
      if (value) return value;
      await sleep(25);
    }
    assert.fail(`timed out waiting for ${description}: ${driver.stderrText()}`);
  }
  const api = 'globalThis[Symbol.for("oxreact.native")]';
  async function invoke(id, cmd, args = {}) {
    await evaluate(id, `globalThis.result = null, ${api}.invoke("fixture", ${JSON.stringify(cmd)}, ${JSON.stringify(args)})
      .then(value => result = {value}, error => result = {error: String(error)}), true`);
    const result = await until(() => evaluate(id, "globalThis.result"), cmd);
    assert.ok(!result.error, result.error);
    return result.value;
  }
  const bar = (id, args) => invoke(id, "appkit", args);
  const list = async () => (await driver.request("window.list")).windows;
  const [main] = await list();
  const child = String(await invoke(main.windowId, "create", {label:"editor"}));
  for (const [id, title] of [[main.windowId, "First"], [child, "Second"]]) {
    await evaluate(id, `${api}.window.setTitle("${title}"), ${api}.window.setMenu([
      {label:"&${title}", submenu:[
        {id:"save", label:"Save", accelerator:"CmdOrCtrl+S"},
        {id:"checked", label:"Visible", type:"checkbox", checked:true},
        {id:"disabled", label:"Disabled", enabled:false}
      ]}]), true`);
  }
  await bar(main.windowId, {focus:"First"});
  const firstBar = await until(async () => {
    const items = await bar(main.windowId);
    return items[1]?.title === "First" && items;
  }, "first window menu");
  assert.equal(firstBar[0].title, name);
  const appMenu = firstBar[0].items;
  for (const title of [`About ${name}`, "Hide Others", "Show All", `Hide ${name}`, "New Window", `Quit ${name}`]) {
    assert.ok(appMenu.some(item => item.title === title), title);
  }
  assert.equal(appMenu.find(item => item.title === `Quit ${name}`).key, "");
  assert.equal(firstBar[1].items[0].key, "");
  assert.equal(firstBar[1].items[1].checked, true);
  assert.equal(firstBar[1].items[2].enabled, false);
  await bar(child, {click:[1, 1]});
  const checked = async id => (await request(id, "menu.get")).menu[0].submenu[1].checked;
  await until(async () => !(await checked(main.windowId)), "checkbox click");
  assert.equal(await checked(child), true);
  await bar(child, {focus:"Second"});
  await until(async () => (await bar(child))[1]?.title === "Second", "second window menu");
  await bar(main.windowId, {focus:"First"});
  await until(async () => (await bar(main.windowId))[1]?.title === "First", "first window menu");
  assert.equal((await bar(main.windowId))[1].items[1].checked, false);
  await request(main.windowId, "menu.activate", {id:"checked"});
  await until(async () => (await bar(main.windowId))[1].items[1].checked, "checkbox activation");
  // AppKit performs the real item's action. The page and Rust module both
  // receive the click on First even though Second issues the test command.
  await bar(child, {click:[1, 0]});
  await until(() => evaluate(main.windowId, "log.includes('menu:save')"), "First callback");
  assert.equal(await evaluate(child, "log.includes('menu:save')"), false);
  assert.match(driver.stderrText(), /native-fixture menu 1 save/);
  await bar(child, {focus:"Second"});
  await until(async () => (await bar(child))[1]?.title === "Second", "second window menu");
  await bar(main.windowId, {click:[1, 0]});
  await until(() => evaluate(child, "log.includes('menu:save')"), "Second callback");
  const quit = appMenu.findIndex(item => item.title === `Quit ${name}`);
  await bar(child, {click:[0, quit]});
  await until(() => driver.stderrText().includes("native-fixture veto 2"), "editor Quit veto");
  assert.equal((await list()).length, 2, "the editor vetoed Quit");
  // Force-close the editor and arm the surviving page before its last close.
  await evaluate(child, `setTimeout(() => ${api}.window.close(), 0), true`);
  await until(async () => (await list()).length === 1, "editor close");
  await bar(main.windowId, {atZero:"n"});
  await request(main.windowId, "window.requestClose");
  const reopened = await until(async () => (await list()).find(w => w.windowId !== main.windowId && w.ready), "Cmd+N after last close");
  await bar(reopened.windowId, {atZero:"q"});
  const exit = once(driver._child, "exit", { signal: AbortSignal.timeout(8000) });
  await request(reopened.windowId, "window.requestClose");
  assert.deepEqual(await exit, [0, null]);
} finally {
  await driver?.close();
  fs.rmSync(temp, {recursive:true, force:true});
}
