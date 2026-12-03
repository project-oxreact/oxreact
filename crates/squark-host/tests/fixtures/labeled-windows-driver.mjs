// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import { setTimeout as delay } from "node:timers/promises";
import { SquarkDriver } from "../../../../tests/compat/src/squark-driver.mjs";

const [runtime, pack] = process.argv.slice(2);
const driver = await SquarkDriver.launch({binaryPath: runtime, args: [pack], width: 180, height: 160, headless: false});
try {
  const api = 'globalThis[Symbol.for("strange-quark.native")]';
  const evalIn = async (windowId, script) => (await driver.request("dom.eval", {script}, {windowId})).value;
  const [{windowId: main}] = (await driver.request("window.list")).windows;
  async function command(value) {
    await evalIn(main, `globalThis.result = null;
      ${api}.window.request(${JSON.stringify(value)}).then(
        data => result = {data}, error => result = {error: String(error)}); true`);
    for (let i = 0; i < 300; ++i) {
      const result = await evalIn(main, "result");
      if (result?.error) throw new Error(result.error);
      if (result) return result.data;
      await delay(15);
    }
    assert.fail("window command timed out: " + value.op);
  }
  const create = {op: "create", label: "editor", title: "Draft", url: "/edit", width: 160, height: 120};
  await command(create);
  const [{windowId: editor}] = (await driver.request("window.list")).windows.filter(w => w.label === "editor" && w.ready);
  assert.deepEqual(await evalIn(editor, `[${api}.window.label, location.pathname, window.opener === null]`), ["editor", "/edit", true]);
  await assert.rejects(command(create), /already in use/);
  await assert.rejects(command({...create, label: "outside", url: "https://example.org/"}), /app origin/);
  assert.deepEqual(await command({op: "list"}), ["main", "editor"]);
  const act = (action, label = "editor") => command({op: "window", label, action});
  assert.equal(await act("title"), "Draft");
  await act({setTitle: "Notes"});
  assert.equal(await act("title"), "Notes");
  assert.notEqual(await act("title", "main"), "Notes");
  await act({setZoom: 1.5});
  for (const id of [main, editor]) {
    await evalIn(id, `globalThis.seen = []; ${api}.listen("changed", value => seen.push(value)); true`);
  }
  await command({op: "emit", label: "editor", event: "changed", payload: {draft: 1}});
  await command({op: "emit", event: "changed", payload: "all"});
  for (const [id, expected] of [[main, ["all"]], [editor, [{draft: 1}, "all"]]]) {
    for (let i = 0; i < 200 && !(await evalIn(id, 'seen.includes("all")')); ++i) await delay(15);
    assert.deepEqual(await evalIn(id, "seen"), expected);
  }
  await act("close");
  await assert.rejects(act("title"), /unknown window/);
  await command(create);
  assert.notEqual((await driver.request("window.list")).windows[1].windowId, editor);
  await act("destroy");
  assert.deepEqual(await command({op: "list"}), ["main"]);
} finally {
  await driver.close();
}
