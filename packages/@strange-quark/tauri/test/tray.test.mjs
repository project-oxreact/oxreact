// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import test from "node:test";
import { TrayIcon } from "@tauri-apps/api/tray";
import { Image } from "@tauri-apps/api/image";
import { PhysicalPosition, PhysicalSize } from "@tauri-apps/api/dpi";
import { installTauri, fixtureTransport, NATIVE_API, nativeHost } from "@strange-quark/tauri";

test("official TrayIcon owns its action channel and native handle through removal", async () => {
  globalThis.window = globalThis;
  const calls = [], listeners = new Set(), events = [];
  let refuse = true;
  const native = {window: {}};
  installTauri(window, {transport: fixtureTransport(), host: nativeHost({[NATIVE_API]: native})});
  await assert.rejects(TrayIcon.new({}), /not available/);
  assert.equal(window.__TAURI_INTERNALS__.callbacks.size, 0);
  native.tray = {async create(opts) {
    calls.push(opts);
    return {
      onClick(fn) { listeners.add(fn); return () => listeners.delete(fn); },
      async update(patch) { calls.push(patch); },
      async remove() { if (refuse) throw new Error("busy"); calls.push("removed"); },
    };
  }};
  const tray = await TrayIcon.new({id: "sync", tooltip: "idle", icon: "/icons/a.png", action: e => events.push(e)});
  assert.equal(tray.id, "sync");
  await tray.setTooltip("working");
  await tray.setTooltip(null);
  await tray.setIcon("/icons/b.png");
  const rect = {position: {x: -31, y: 45}, size: {width: 16, height: 21}};
  for (const fn of listeners) {
    fn("primary", {position: {x: -20, y: 54}, rect});
    fn("context", {position: {x: 18, y: -5}, rect: null});
    fn("secondary", {position: null, rect: null});
  }
  assert.deepEqual(events.map(e => [e.type, e.id, e.button, e.buttonState]), [
    ["Click","sync","Left","Down"], ["Click","sync","Right","Down"], ["Click","sync","Middle","Down"]]);
  assert.deepEqual(events[0].position, new PhysicalPosition(-20, 54));
  assert.deepEqual(events[0].rect.position, new PhysicalPosition(-31, 45));
  assert.deepEqual(events[0].rect.size, new PhysicalSize(16, 21));
  assert.deepEqual(events[1].position, new PhysicalPosition(18, -5));
  assert.deepEqual(events[1].rect.size, new PhysicalSize(0, 0));
  assert.deepEqual(events[2].position, new PhysicalPosition(0, 0));
  for (const icon of [new Image(42), [1,2], "relative.png", null]) {
    await assert.rejects(tray.setIcon(icon), /packed PNG path/);
  }
  await assert.rejects(TrayIcon.new({title: "x"}), /Unsupported tray option/);
  await assert.rejects(tray.setMenu(null), /not available/);
  await assert.rejects(tray.close(), /busy/);
  assert.equal(listeners.size, 1);
  refuse = false;
  await Promise.all([tray.close(), tray.close()]);
  await assert.rejects(tray.setTooltip("late"), /Invalid tray resource/);
  assert.equal(listeners.size, 0);
  assert.equal(window.__TAURI_INTERNALS__.callbacks.size, 0);
  assert.deepEqual(calls, [{id:"sync", tooltip:"idle", icon:"/icons/a.png"}, {tooltip:"working"}, {tooltip:""}, {icon:"/icons/b.png"}, "removed"]);
  const generated = await TrayIcon.new();
  assert.ok(generated.id);
  await generated.close();
});
