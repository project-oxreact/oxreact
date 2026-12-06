// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import test from "node:test";
import { invoke, listen } from "strange-quark/native";

test("native bindings follow the runtime symbol and preserve its absence in browsers", async () => {
  const symbol = Symbol.for("strange-quark.native");
  assert.equal(globalThis[symbol], undefined);
  await assert.rejects(invoke("photos", "open"), /unavailable/);
  assert.throws(() => listen("ready", () => {}), /unavailable/);
  assert.equal(globalThis[symbol], undefined);

  const failure = { reason: "closed" };
  const unsubscribe = () => {};
  globalThis[symbol] = {
    async invoke(module, command, args) {
      assert.equal(module, "photos");
      if (command === "close") throw failure;
      return args.id;
    },
    listen(event, callback) {
      assert.equal(event, "ready");
      callback(42);
      return unsubscribe;
    },
  };
  try {
    assert.equal(await invoke("photos", "open", { id: 21 }), 21);
    await assert.rejects(invoke("photos", "close"), error => error === failure);
    let value;
    assert.equal(listen("ready", payload => { value = payload; }), unsubscribe);
    assert.equal(value, 42);
  } finally {
    delete globalThis[symbol];
  }
});
