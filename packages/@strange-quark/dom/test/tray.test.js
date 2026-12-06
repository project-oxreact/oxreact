// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import test from "node:test";
import { installNative, NATIVE_API } from "../dist/native.js";

test("tray follows panel availability and preserves handles and menu callbacks across updates", async () => {
  let available = false;
  let fail = false;
  const global = {};
  const calls = [];
  const log = [];
  const dispatch = installNative(global, {
    nativeInvoke() {},
    trayAvailable: () => available,
    trayRequest(id, text) {
      const command = JSON.parse(text);
      calls.push(command);
      const reply = command.op === "create" ? "33" : null;
      queueMicrotask(() => dispatch(["reply", id, !fail, JSON.stringify(fail ? "update failed" : reply)]));
    },
  });
  const api = global[NATIVE_API];
  function panel(present) {
    available = present;
    dispatch(["trayAvailability"]);
    assert.equal("tray" in api, present);
  }
  function click(revision, kind = "menu") {
    dispatch(["tray", JSON.stringify({ handle: "33", revision, command: "item", kind, position: {x: -5, y: 19}, rect: null })]);
  }
  function template(label) {
    return [{ label, id: "item", click: () => log.push(label) }];
  }

  assert.equal("tray" in api, false);
  panel(true);
  const item = await api.tray.create({ id: "notes", menu: template("old") });
  const off = item.onClick((kind, geometry) => {
    assert.deepEqual(geometry, {position: {x: -5, y: 19}, rect: null});
    log.push(kind);
  });
  item.onMenu(id => log.push(id));
  click(1, "primary");
  off();
  click(1, "secondary");

  fail = true;
  await assert.rejects(item.update({ menu: [] }), reason => reason === "update failed");
  click(1);
  fail = false;
  await item.update({ menu: template("new") });
  click(1);
  click(2);
  assert.deepEqual(log, ["primary", "old", "item", "new", "item"]);

  panel(false);
  panel(true);
  await item.update({ tooltip: "new" });
  await Promise.all([item.remove(), item.remove()]);
  assert.equal(calls.filter(command => command.op === "remove").length, 1);
  click(2);
  assert.equal(log.length, 5);
  await assert.rejects(item.update({ tooltip: "gone" }), /removed/);
});
