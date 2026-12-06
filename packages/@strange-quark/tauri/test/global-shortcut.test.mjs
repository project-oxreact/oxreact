// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import test from "node:test";
import { NATIVE_API, fixtureTransport, installTauri, nativeHost } from "@strange-quark/tauri";
import { register, unregister, unregisterAll, isRegistered } from "@tauri-apps/plugin-global-shortcut";

function realm() {
  const grabs = new Map();
  let next = 0;
  const service = {
    async register(key, handler) {
      if (grabs.has(key) || key === "busy") throw new Error("already registered");
      const registration = {accelerator: key, id: String(++next)};
      grabs.set(key, state => handler({...registration, state}));
      return registration;
    },
    async unregister(key) {
      grabs.get(key)?.("closed");
      grabs.delete(key);
    },
    async isRegistered(key) { return grabs.has(key); },
  };
  const page = globalThis.window = new EventTarget();
  page[NATIVE_API] = {window: {}, globalShortcut: service};
  installTauri(page, {transport: fixtureTransport(), host: nativeHost(page)});
  return {grabs, page, callbacks: page.__TAURI_INTERNALS__.callbacks};
}

test("real guest Channels share array registrations and stop after the last close", async () => {
  const {grabs, callbacks} = realm();
  const events = [];
  await register(["Ctrl+A", "Ctrl+B"], event => events.push(event));
  assert.equal(await isRegistered("Ctrl+A"), true);
  const stale = grabs.get("Ctrl+A");
  stale("pressed"); stale("released"); stale("changed");
  assert.deepEqual(events, [
    {shortcut: "Ctrl+A", id: 1, state: "Pressed"},
    {shortcut: "Ctrl+A", id: 1, state: "Released"},
  ]);
  await unregister("Ctrl+A");
  assert.equal(callbacks.size, 1);
  stale("pressed");
  assert.equal(events.length, 2);
  grabs.get("Ctrl+B")("pressed");
  assert.equal(events.at(-1).id, 2);
  await unregisterAll();
  assert.equal(callbacks.size, 0);
  assert.equal(await isRegistered("Ctrl+B"), false);
});

test("failed batches roll back only their grabs and release the guest callback", async () => {
  const {grabs, page, callbacks} = realm();
  await register("existing", () => {});
  await assert.rejects(register(["new", "existing"], () => {}), /registered/);
  assert.deepEqual([...grabs.keys()], ["existing"]);
  assert.equal(callbacks.size, 1);
  await Promise.all([register(["A", "B"], () => {}), unregisterAll()]);
  assert.equal(grabs.size, 0);
  delete page[NATIVE_API].globalShortcut;
  await assert.rejects(register("absent", () => {}), /unavailable/);
  assert.equal(callbacks.size, 0);
});

test("a retiring page ends Channels, ignores stale events, and releases a pending grab", async () => {
  const {grabs, callbacks, page} = realm();
  await register("A", assert.fail);
  const stale = grabs.get("A");
  const service = page[NATIVE_API].globalShortcut;
  const original = service.register.bind(service);
  const entered = Promise.withResolvers();
  const resume = Promise.withResolvers();
  service.register = async (...args) => { entered.resolve(); await resume.promise; return original(...args); };
  const pending = register("B", assert.fail);
  await entered.promise;
  page.dispatchEvent(new Event("pagehide"));
  assert.equal(callbacks.size, 0);
  stale("pressed");
  resume.resolve();
  await assert.rejects(pending, /closed/);
  await new Promise(resolve => setImmediate(resolve));
  assert.equal(grabs.size, 0);
  await assert.rejects(register("C", assert.fail), /unavailable/);
  assert.equal(callbacks.size, 0);
});

test("a failed rollback silences the guest and lets unregisterAll retry", async () => {
  const {grabs, callbacks, page} = realm();
  const service = page[NATIVE_API].globalShortcut;
  const original = service.unregister.bind(service);
  service.unregister = async () => { throw new Error("temporary removal failure"); };
  await assert.rejects(register(["A", "busy"], assert.fail), /removal failure/);
  assert.equal(callbacks.size, 0);
  grabs.get("A")("pressed");
  service.unregister = original;
  await unregisterAll();
  assert.equal(grabs.size, 0);
});
