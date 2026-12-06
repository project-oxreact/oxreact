// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import {
  bootstrapDocument,
  dispatchUpdaterEvent,
  installNative,
  installPlatform,
  NATIVE_API,
} from "@strange-quark/dom";
import { Journal } from "@strange-quark/dom/journal";

function makeRuntime(extraHost = {}) {
  const errors = [];
  const global = {
    Blob,
    File,
    reportError(err) {
      errors.push(err);
    },
  };
  const document = bootstrapDocument(new Journal(), 1, 0, []);
  const complete = installPlatform(global, document, {
    utf8Encode: text => new TextEncoder().encode(text),
    utf8Decode: bytes => new TextDecoder().decode(bytes),
    postTask() {},
    windowOp() {},
    ...extraHost,
  });
  installNative(global, {});
  return { global, native: global[NATIVE_API], complete, errors };
}

test("updater is absent from NATIVE_API when not configured by the host", () => {
  const { native } = makeRuntime();
  assert.ok(native !== undefined);
  assert.equal("updater" in native, false);
  assert.equal(native.updater, undefined);
});

test("updater check, streaming progress download, install, and close work end-to-end", async () => {
  const calls = [];
  const { global, native, complete } = makeRuntime({
    updaterCheck(id, timeoutMs, headers) {
      calls.push({ op: "check", id, timeoutMs, headers });
      queueMicrotask(() => {
        complete(id, true, {
          handle: 7,
          currentVersion: "1.0.0",
          version: "1.2.0",
          pubDate: "2026-12-06T00:00:00Z",
          notes: "Bug fixes",
          size: 2048,
        });
      });
    },
    updaterDownload(id, handle) {
      calls.push({ op: "download", id, handle });
      queueMicrotask(() => {
        dispatchUpdaterEvent(global, id, { event: "started", contentLength: 2048 });
        dispatchUpdaterEvent(global, id, {
          event: "progress",
          chunkLength: 1024,
          downloaded: 1024,
          total: 2048,
        });
        dispatchUpdaterEvent(global, id, {
          event: "progress",
          chunkLength: 1024,
          downloaded: 2048,
          total: 2048,
        });
        dispatchUpdaterEvent(global, id, { event: "finished" });
        complete(id, true, undefined);
      });
    },
    updaterInstall(id, handle, relaunch) {
      calls.push({ op: "install", id, handle, relaunch });
      queueMicrotask(() => complete(id, true, undefined));
    },
    updaterClose(id, handle) {
      calls.push({ op: "close", id, handle });
      queueMicrotask(() => complete(id, true, undefined));
    },
  });

  assert.ok(native.updater !== undefined);

  const update = await native.updater.check({
    timeoutMs: 15_000,
    headers: { "X-Channel": "stable" },
  });
  assert.ok(update !== null);
  assert.equal(update.handle, 7);
  assert.equal(update.currentVersion, "1.0.0");
  assert.equal(update.version, "1.2.0");
  assert.equal(update.pubDate, "2026-12-06T00:00:00Z");
  assert.equal(update.notes, "Bug fixes");
  assert.equal(update.size, 2048);

  const events = [];
  await update.downloadAndInstall(ev => events.push(ev), { relaunch: false });
  assert.deepEqual(events, [
    { event: "started", contentLength: 2048 },
    { event: "progress", chunkLength: 1024, downloaded: 1024, total: 2048 },
    { event: "progress", chunkLength: 1024, downloaded: 2048, total: 2048 },
    { event: "finished" },
  ]);

  assert.equal(calls.length, 3);
  assert.deepEqual(calls[0], {
    op: "check",
    id: 1,
    timeoutMs: 15_000,
    headers: [["X-Channel", "stable"]],
  });
  assert.deepEqual(calls[1], { op: "download", id: 2, handle: 7 });
  assert.deepEqual(calls[2], { op: "install", id: 3, handle: 7, relaunch: false });

  await update.close();
  assert.deepEqual(calls[3], { op: "close", id: 4, handle: 7 });
});

test("updater rejects download/install before check and cleans up listener on failure", async () => {
  let downloadId = 0;
  const { global, native, complete } = makeRuntime({
    updaterCheck(id) {
      queueMicrotask(() => {
        complete(id, true, {
          handle: 9,
          currentVersion: "1.0.0",
          version: "2.0.0",
          size: 512,
        });
      });
    },
    updaterDownload(id) {
      downloadId = id;
      queueMicrotask(() => {
        complete(id, false, ["HashMismatch", "sha256 mismatch"]);
      });
    },
    updaterInstall() {},
    updaterClose() {},
  });

  await assert.rejects(() => native.updater.download(), { name: "InvalidStateError" });
  await assert.rejects(() => native.updater.install(), { name: "InvalidStateError" });

  await native.updater.check();
  const seen = [];
  await assert.rejects(
    () => native.updater.download(ev => seen.push(ev)),
    { name: "HashMismatch", message: "sha256 mismatch" },
  );

  // Late progress events after rejection must be ignored (listener removed).
  dispatchUpdaterEvent(global, downloadId, { event: "finished" });
  assert.deepEqual(seen, []);
});
