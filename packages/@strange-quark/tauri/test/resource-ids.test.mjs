// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";

import { NATIVE_API, fixtureTransport, installTauri, nativeHost } from "@strange-quark/tauri";

// Tauri hands every plugin's resources ids from one table. The tray and the
// updater both keep resources, so these tests drive the real
// `@tauri-apps/api` tray and `@tauri-apps/plugin-updater` and check that their
// ids never collide and that closing one never reaches the other.
globalThis.window = globalThis;
const { check } = await import("@tauri-apps/plugin-updater");
const { TrayIcon } = await import("@tauri-apps/api/tray");
const { invoke } = await import("@tauri-apps/api/core");

/** A native tray and a native updater that record what they are asked to do. */
function rig() {
  const log = [];
  let updates = 0;
  const host = {
    tray: {
      async create(options) {
        log.push(["tray create", options.id]);
        return {
          onClick: () => () => {},
          async update(patch) { log.push(["tray update", options.id, patch]); },
          async remove() { log.push(["tray remove", options.id]); },
        };
      },
    },
    updater: {
      async check() {
        const n = ++updates;
        return {
          currentVersion: "1.0.0",
          version: `1.${n}.0`,
          pubDate: "2026-12-06T00:00:00Z",
          notes: "Fixes",
          async download() { log.push(["update download", n]); },
          async install() { log.push(["update install", n]); },
          async close() { log.push(["update close", n]); },
        };
      },
    },
  };
  delete globalThis.__TAURI_INTERNALS__;
  delete globalThis.__TAURI_EVENT_PLUGIN_INTERNALS__;
  installTauri(globalThis, { transport: fixtureTransport(), host: nativeHost({ [NATIVE_API]: { window: {}, ...host } }) });
  return { log, entries: () => log.map(entry => entry.join(" ")) };
}

test("trays and updates get distinct ids from one table, and ids are never reused", async () => {
  rig();
  const trayA = await TrayIcon.new({ id: "a" });
  const updateA = await check();
  const trayB = await TrayIcon.new({ id: "b" });
  const updateB = await check();
  const issued = [trayA.rid, updateA.rid, trayB.rid, updateB.rid];
  assert.ok(issued.every(Number.isInteger));
  assert.equal(new Set(issued).size, issued.length, `ids collide: ${issued}`);

  // An id that was closed is not handed out again, to either plugin.
  await updateA.close();
  await trayA.close();
  const later = [(await TrayIcon.new({ id: "c" })).rid, (await check()).rid];
  for (const rid of later) assert.ok(!issued.includes(rid), `id ${rid} was issued twice`);
  assert.notEqual(later[0], later[1]);
});

test("closing an update never closes a tray, and closing a tray never closes an update", async () => {
  const { log, entries } = rig();
  const tray = await TrayIcon.new({ id: "sync" });
  const update = await check();

  await update.close();
  assert.deepEqual(entries(), ["tray create sync", "update close 1"]);
  // The tray still answers, and the closed update no longer does.
  await tray.setTooltip("still here");
  assert.deepEqual(log.at(-1), ["tray update", "sync", { tooltip: "still here" }]);
  await assert.rejects(invoke("plugin:updater|download", { rid: update.rid }), new RegExp(`^resource id ${update.rid} is invalid$`));

  const second = await check();
  await tray.close();
  assert.equal(entries().at(-1), "tray remove sync");
  assert.ok(!entries().includes("update close 2"), "closing the tray closed an update");
  // The update the tray's id was never confused with still downloads and installs.
  await second.download();
  await second.install();
  assert.deepEqual(entries().slice(-2), ["update download 2", "update install 2"]);
  await assert.rejects(tray.setTooltip("late"), /Invalid tray resource/);
});

test("an id from one plugin is invalid for the other plugin's commands", async () => {
  const { entries } = rig();
  const tray = await TrayIcon.new({ id: "sync" });
  const update = await check();
  const invalid = rid => new RegExp(`^resource id ${rid} is invalid$`);

  // Update commands given the tray's id.
  await assert.rejects(invoke("plugin:updater|download", { rid: tray.rid }), invalid(tray.rid));
  await assert.rejects(invoke("plugin:updater|download_and_install", { rid: tray.rid }), invalid(tray.rid));
  await assert.rejects(invoke("plugin:updater|install", { updateRid: tray.rid, bytesRid: update.rid }), invalid(tray.rid));
  // Tray commands given the update's id.
  await assert.rejects(invoke("plugin:tray|set_tooltip", { rid: update.rid, tooltip: "x" }), /Invalid tray resource/);
  // Nothing reached the wrong native object.
  assert.deepEqual(entries(), ["tray create sync"]);

  // With a real download, neither the tray's id nor the update's own id is its bytes.
  const bytes = await invoke("plugin:updater|download", { rid: update.rid });
  assert.ok(![tray.rid, update.rid].includes(bytes));
  await assert.rejects(invoke("plugin:updater|install", { updateRid: update.rid, bytesRid: tray.rid }), invalid(tray.rid));
  await assert.rejects(invoke("plugin:updater|install", { updateRid: update.rid, bytesRid: update.rid }), invalid(update.rid));
  assert.deepEqual(entries(), ["tray create sync", "update download 1"]);
});

test("plugin:resources|close closes only the id it is given, and an unknown or closed id is invalid", async () => {
  const { entries } = rig();
  const tray = await TrayIcon.new({ id: "sync" });
  const update = await check();

  await invoke("plugin:resources|close", { rid: tray.rid });
  assert.deepEqual(entries(), ["tray create sync", "tray remove sync"]);
  await invoke("plugin:resources|close", { rid: update.rid });
  assert.deepEqual(entries().slice(-1), ["update close 1"]);

  for (const rid of [tray.rid, update.rid, 999, 0]) {
    await assert.rejects(invoke("plugin:resources|close", { rid }), new RegExp(`^resource id ${rid} is invalid$`));
  }
  // Rejected closes ran nothing.
  assert.deepEqual(entries().slice(-1), ["update close 1"]);
});
