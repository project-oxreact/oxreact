// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import test from "node:test";
import { fixtureTransport, installTauri, nativeHost, NATIVE_API } from "@strange-quark/tauri";
import { getCurrent, onOpenUrl, register, unregister, isRegistered } from "@tauri-apps/plugin-deep-link";

test("official deep-link guest separates cold URLs from later opens and releases listeners", async () => {
  globalThis.window = globalThis;
  const handlers = new Set();
  const files = [{kind: "file", path: "/work/a"}];
  const links = [{kind: "url", url: "demo://a"}, ...files, {kind: "url", url: "demo://b"}];
  let targets = files;
  const activation = {
    getInitial: async () => ({source: "initial", targets}),
    onOpen(fn) { handlers.add(fn); return () => handlers.delete(fn); },
  };
  const host = nativeHost({[NATIVE_API]: {activation, window: {}}});
  installTauri(window, {transport: fixtureTransport(), host});
  assert.equal(await getCurrent(), null);
  targets = links;
  assert.deepEqual(await getCurrent(), ["demo://a", "demo://b"]);
  const log = [];
  const off = await onOpenUrl(urls => log.push(urls));
  for (const fn of handlers) {
    fn({source: "initial", targets: links});
    fn({source: "secondLaunch", targets: files});
    fn({source: "secondLaunch", targets: links});
    fn({source: "desktop", targets: links.slice(-1)});
  }
  assert.deepEqual(log, [["demo://a", "demo://b"], ["demo://b"]]);
  await off();
  assert.equal(handlers.size, 0);
  assert.equal(window.__TAURI_INTERNALS__.callbacks.size, 0);
  for (const operation of [register, unregister, isRegistered]) await assert.rejects(operation("demo"), /not available/);
  installTauri(window, {transport: fixtureTransport()});
  await assert.rejects(getCurrent(), /not available/);
  await assert.rejects(onOpenUrl(() => {}), /requires shell.urlSchemes/);
  assert.equal(window.__TAURI_INTERNALS__.callbacks.size, 0);
});
