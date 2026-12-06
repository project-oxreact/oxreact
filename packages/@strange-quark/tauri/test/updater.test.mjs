// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";

import { NATIVE_API, fixtureTransport, installTauri, nativeHost } from "@strange-quark/tauri";

// The official plugin and @tauri-apps/api read `window.__TAURI_INTERNALS__` at
// call time, so the tests drive the real `@tauri-apps/plugin-updater`.
globalThis.window = globalThis;
const { check } = await import("@tauri-apps/plugin-updater");
const { invoke } = await import("@tauri-apps/api/core");

/** A native update that records what the shim asks of it. */
function fakeUpdate(calls, options = {}) {
  return {
    currentVersion: "1.0.0",
    version: "1.1.0",
    pubDate: "2026-12-06T00:00:00Z",
    notes: "Fixes",
    async download(onProgress) {
      calls.push("download");
      if (options.failDownload) throw Object.assign(new Error("signature does not verify"), { name: "SignatureInvalid" });
      onProgress({ event: "started", contentLength: 300 });
      onProgress({ event: "progress", chunkLength: 100 });
      onProgress({ event: "progress", chunkLength: 200 });
      onProgress({ event: "finished" });
    },
    async install(installOptions) {
      calls.push(["install", installOptions]);
    },
    async close() {
      calls.push("close");
    },
  };
}

function fresh(updater) {
  delete globalThis.__TAURI_INTERNALS__;
  delete globalThis.__TAURI_EVENT_PLUGIN_INTERNALS__;
  installTauri(globalThis, { transport: fixtureTransport(), host: { updater } });
  return globalThis.__TAURI_INTERNALS__.callbacks;
}

test("check resolves null when up to date and update metadata otherwise", async () => {
  const requests = [];
  let next = null;
  fresh({
    check: async options => {
      requests.push(options);
      return next;
    },
  });
  assert.equal(await check(), null);
  next = fakeUpdate([]);
  const update = await check({ timeout: 4000, headers: { "X-Channel": "beta" } });
  assert.ok(update);
  assert.deepEqual(
    [update.available, update.currentVersion, update.version, update.date, update.body],
    [true, "1.0.0", "1.1.0", "2026-12-06T00:00:00Z", "Fixes"],
  );
  assert.deepEqual(requests, [
    { headers: [] },
    { timeoutMs: 4000, headers: [["x-channel", "beta"]] },
  ]);
});

test("download reports Started, Progress and Finished in order, then install swaps without relaunching", async () => {
  const calls = [];
  const callbacks = fresh({ check: async () => fakeUpdate(calls) });
  const update = await check();
  const registered = callbacks.size;
  const events = [];
  await update.download(event => events.push(event));
  assert.deepEqual(events, [
    { event: "Started", data: { contentLength: 300 } },
    { event: "Progress", data: { chunkLength: 100 } },
    { event: "Progress", data: { chunkLength: 200 } },
    { event: "Finished" },
  ]);
  // The channel's callback goes away when the download ends.
  assert.equal(callbacks.size, registered);
  assert.deepEqual(calls, ["download"]);
  // Tauri leaves the restart to the app, as plugin-process does.
  await update.install();
  assert.deepEqual(calls, ["download", ["install", { relaunch: false }]]);
  await assert.rejects(update.install(), /called before Update\.download/);
});

test("downloadAndInstall downloads, streams progress and installs once", async () => {
  const calls = [];
  const callbacks = fresh({ check: async () => fakeUpdate(calls) });
  const update = await check();
  const registered = callbacks.size;
  const seen = [];
  await update.downloadAndInstall(event => seen.push(event.event));
  assert.deepEqual(seen, ["Started", "Progress", "Progress", "Finished"]);
  assert.deepEqual(calls, ["download", ["install", { relaunch: false }]]);
  assert.equal(callbacks.size, registered);
});

test("a failed download rejects with the host's message and still ends the channel", async () => {
  const calls = [];
  const callbacks = fresh({ check: async () => fakeUpdate(calls, { failDownload: true }) });
  const update = await check();
  const registered = callbacks.size;
  await assert.rejects(update.download(), error => error === "signature does not verify");
  assert.equal(callbacks.size, registered);
  // Nothing was downloaded, so there is nothing to install.
  await assert.rejects(update.install(), /called before Update\.download/);
  assert.deepEqual(calls, ["download"]);
});

test("close releases the native update and invalidates its resource ids", async () => {
  const calls = [];
  fresh({ check: async () => fakeUpdate(calls) });
  const update = await check();
  const rid = update.rid;
  await update.download();
  await update.close();
  assert.deepEqual(calls, ["download", "close"]);
  await assert.rejects(invoke("plugin:updater|download", { rid }), error => error === `resource id ${rid} is invalid`);
  await assert.rejects(invoke("plugin:resources|close", { rid }), error => error === `resource id ${rid} is invalid`);
});

test("install needs the bytes that this update downloaded", async () => {
  const calls = [];
  fresh({ check: async () => fakeUpdate(calls) });
  const first = await check();
  const second = await check();
  const bytes = await invoke("plugin:updater|download", { rid: first.rid });
  await assert.rejects(
    invoke("plugin:updater|install", { updateRid: second.rid, bytesRid: bytes }),
    error => error === `resource id ${bytes} is invalid`,
  );
  await assert.rejects(
    invoke("plugin:updater|install", { updateRid: first.rid, bytesRid: 9999 }),
    error => error === "resource id 9999 is invalid",
  );
  assert.deepEqual(calls, ["download"]);
  await invoke("plugin:updater|install", { updateRid: first.rid, bytesRid: bytes });
  assert.deepEqual(calls, ["download", ["install", { relaunch: false }]]);
});

test("options that would override the signed manifest are refused", async () => {
  const requests = [];
  fresh({ check: async options => (requests.push(options), null) });
  for (const option of [{ allowDowngrades: true }, { target: "windows-x86_64" }, { proxy: "http://proxy.invalid" }]) {
    await assert.rejects(check(option), error => /is not supported in Strange Quark/.test(error));
  }
  assert.deepEqual(requests, []);
  await assert.doesNotReject(check({ allowDowngrades: false }));
  const calls = [];
  fresh({ check: async () => fakeUpdate(calls) });
  const update = await check();
  await assert.rejects(update.download(undefined, { headers: { Authorization: "Bearer x" } }), /"headers" is not supported/);
  assert.deepEqual(calls, []);
});

test("every updater command rejects when the app configures no updater", async () => {
  fresh(undefined);
  await assert.rejects(check(), error => /updater is not configured/.test(error));
  await assert.rejects(
    invoke("plugin:updater|download_and_install", { rid: 1 }),
    error => /updater is not configured/.test(error),
  );
});

test("nativeHost hands the native updater to the shim and omits it when the pack has none", () => {
  const updater = { check: async () => null };
  const api = { window: {}, updater };
  assert.equal(nativeHost({ [NATIVE_API]: api }).updater, updater);
  assert.equal(nativeHost({ [NATIVE_API]: { window: {} } }).updater, undefined);
  assert.deepEqual(nativeHost({}), {});
});
