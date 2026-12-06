// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import test from "node:test";
import { installNative, NATIVE_API } from "../dist/native.js";

test("global shortcuts follow desktop availability and retire callbacks by registration", async () => {
  let present = false;
  let registered = false;
  let next = 0;
  const calls = [];
  const global = {};
  const dispatch = installNative(global, {
    nativeInvoke() {},
    shortcutAvailable: () => present,
    shortcutRequest(id, text) {
      const command = JSON.parse(text);
      calls.push(command);
      let result = null;
      let ok = true;
      if (command.op === "register") {
        if (registered) { result = "in use"; ok = false; }
        else {
          registered = true;
          result = { id: String(++next), accelerator: command.accelerator, triggerDescription: "Alt F9" };
        }
      } else if (command.op === "isRegistered") {
        result = registered;
      } else {
        registered = false;
        fire("closed");
      }
      queueMicrotask(() => dispatch(["reply", id, ok, JSON.stringify(result)]));
    },
  });
  function fire(state, id = String(next)) {
    dispatch(["shortcut", JSON.stringify({ id, state, accelerator: "Ctrl+F9", triggerDescription: "Alt F9" })]);
  }
  const api = global[NATIVE_API];
  assert.equal("globalShortcut" in api, false);
  present = true;
  dispatch(["shortcutAvailability"]);
  const shortcuts = api.globalShortcut;
  const events = [];
  await assert.rejects(shortcuts.register("Ctrl+F9", null), TypeError);
  const r = await shortcuts.register("Ctrl+F9", e => events.push(e.state), { description: "Palette" });
  assert.equal(calls[0].description, "Palette");
  assert.equal(r.triggerDescription, "Alt F9");
  await assert.rejects(shortcuts.register("Ctrl+F9", () => assert.fail()), e => e === "in use");
  assert.equal(await shortcuts.isRegistered("Ctrl+F9"), true);
  for (const kind of ["pressed", "released", "changed"]) fire(kind);
  await shortcuts.unregister("Ctrl+F9");
  assert.equal(await shortcuts.isRegistered("Ctrl+F9"), false);
  await shortcuts.register("Ctrl+F9", e => events.push("new " + e.state));
  fire("pressed", r.id);
  fire("pressed");
  assert.deepEqual(events, ["pressed", "released", "changed", "closed", "new pressed"]);
  present = false;
  dispatch(["shortcutAvailability"]);
  assert.equal("globalShortcut" in api, false);
});
