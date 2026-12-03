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

try {
  const [main] = (await driver.request("window.list")).windows;
  const { windowId: child } = await driver.request("window.open");
  await assert.rejects(driver.request("window.open"), /fixture child startup failed/);
  for (const id of [main.windowId, child]) {
    await evaluate(id, "globalThis[Symbol.for('strange-quark.native')].invoke('fixture', 'owner').then(value => globalThis.owner = value), true");
    await waitFor(id, `globalThis.owner === ${Number(id)} && log.includes('menu-set')`);
  }
  await request(child, "menu.activate", { id: "file.save" });
  await waitFor(child, "log.includes('menu:file.save')");
  assert.equal((await request(child, "menu.get")).menu[0].label, `Saved in ${child}`);
  assert.equal((await request(main.windowId, "menu.get")).menu[0].label, "&File");
  assert.deepEqual(await evaluate(main.windowId, "log"), ["menu-set"]);
  assert.deepEqual(await request(child, "window.requestClose"), { closed: false });
  assert.deepEqual(await request(main.windowId, "window.requestClose"), { closed: true });
  await request(child, "menu.activate", { id: "file.save" });
  await waitFor(child, "log.filter(item => item === 'menu:file.save').length === 2");
} finally {
  await driver.close();
}
const lifecycle = [...driver.stderrText().matchAll(/native-fixture (start|attach|detach|exit) (\d+)/g)]
  .map(([, operation, id]) => `${operation} ${id}`);
assert.deepEqual(lifecycle, ["start 1", "attach 1", "attach 2", "detach 1", "detach 2", "exit 1"]);
