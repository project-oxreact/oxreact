// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import { setTimeout as sleep } from "node:timers/promises";
import { SquarkDriver } from "../../../../tests/compat/src/squark-driver.mjs";

const [runtime, pack] = process.argv.slice(2);
const driver = await SquarkDriver.launch({
  binaryPath: runtime, args: [pack], width: 160, height: 100, headless: false,
});
const request = (windowId, method, params = {}) => driver.request(method, params, { windowId });
const evaluate = async (windowId, script) => (await request(windowId, "dom.eval", { script })).value;
async function waitFor(windowId, expression) {
  for (let i = 0; i < 100; i++) {
    if (await evaluate(windowId, expression)) return;
    await sleep(20);
  }
  assert.fail(`window ${windowId} timed out waiting for ${expression}`);
}

async function create(owner, label) {
  await evaluate(owner, `globalThis.opened = null,
    globalThis[Symbol.for('strange-quark.native')].invoke('fixture', 'create', {label: ${JSON.stringify(label)}})
      .then(id => globalThis.opened = {id: String(id)}, error => globalThis.opened = {error: String(error)}), true`);
  await waitFor(owner, "globalThis.opened !== null");
  return evaluate(owner, "globalThis.opened");
}

let child;
try {
  const [main] = (await driver.request("window.list")).windows;
  child = (await create(main.windowId, "editor")).id;
  assert.equal((await driver.request("window.list")).windows.find(w => w.label === "editor").windowId, child);
  assert.match((await create(main.windowId, "editor")).error, /already in use/);
  assert.match((await create(child, "preview")).error, /fixture child startup failed/);
  const { id: preview } = await create(child, "preview");
  assert.equal((await driver.request("window.list")).windows.find(w => w.label === "preview").windowId, preview);
  assert.deepEqual(await request(preview, "window.requestClose"), { closed: true });
  const { id: replacement } = await create(child, "preview");
  assert.notEqual(replacement, preview);
  await assert.rejects(request(preview, "menu.get"), /window closed/);
  assert.deepEqual(await request(replacement, "window.requestClose"), { closed: true });
  for (const id of [main.windowId, child]) {
    await evaluate(id, "globalThis[Symbol.for('strange-quark.native')].invoke('fixture', 'owner').then(value => globalThis.owner = value), true");
    await waitFor(id, `globalThis.owner === ${Number(id)} && log.includes('menu-set')`);
  }
  const view = async id => (await request(id, "menu.get", { presentation: true })).menu;
  const mainMenu = await view(main.windowId);
  const childMenu = await view(child);
  const save = childMenu.items[0].submenu[1];
  assert.equal(save.label, "Save");
  const click = { path: save.path, generation: childMenu.generation };
  await assert.rejects(request(main.windowId, "menu.select", click), /no enabled menu item/);
  await request(child, "menu.select", click);
  await waitFor(child, "log.includes('menu:file.save')");
  assert.equal((await request(child, "menu.get")).menu[0].label, `Saved in ${child}`);
  assert.equal((await request(main.windowId, "menu.get")).menu[0].label, "&File");
  assert.deepEqual(await evaluate(main.windowId, "log"), ["menu-set"]);
  assert.equal((await view(main.windowId)).generation, mainMenu.generation);
  assert.deepEqual(await request(child, "window.requestClose"), { closed: false });
  assert.deepEqual(await request(main.windowId, "window.requestClose"), { closed: true });
  await assert.rejects(request(child, "menu.select", click), /no enabled menu item/);
  await request(child, "menu.activate", { id: "file.save" });
  await waitFor(child, "log.filter(item => item === 'menu:file.save').length === 2");
} finally {
  await driver.close();
}
const routed = [...driver.stderrText().matchAll(/native-fixture menu (\d+) file\.save\b/g)].map(match => match[1]);
assert.deepEqual(routed, [child, child]);
const lifecycle = [...driver.stderrText().matchAll(/native-fixture (start|attach|detach|exit) (\d+)/g)]
  .map(([, operation, id]) => `${operation} ${id}`);
assert.deepEqual(lifecycle, ["start 1", "attach 1", "attach 2", "attach 4", "detach 4", "attach 5", "detach 5", "detach 1", "detach 2", "exit 1"]);
