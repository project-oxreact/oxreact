// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import test from "node:test";
import { fixtureTransport, installTauri } from "@strange-quark/tauri";
import { installNotifications } from "../../dom/dist/notification.js";
import { isPermissionGranted, requestPermission, sendNotification, registerActionTypes,
  createChannel, onAction } from "@tauri-apps/plugin-notification";

test("the official notification guest follows the native document's permission and sends", async () => {
  const page = globalThis.window = {URL, document: {baseURI: "http://app.invalid/"}};
  installTauri(page, {transport: fixtureTransport()});
  let state = null;
  const sent = [];
  const backend = installNotifications(page, () => state, async () => state = "granted",
    (id, json) => sent.push([id, JSON.parse(json)]), () => {}, assert.fail);
  await assert.rejects(isPermissionGranted());
  assert.equal("Notification" in page, false);
  state = "default";
  backend.refresh();
  assert.equal(await isPermissionGranted(), false);
  assert.equal(await requestPermission(), "granted");
  assert.equal(await isPermissionGranted(), true);
  sendNotification("One");
  sendNotification({title: "Two", body: "Details", icon: "./check.png", silent: true});
  assert.deepEqual(sent.map(([, options]) => options), [
    {title: "One", body: "", icon: "", tag: "", silent: false},
    {title: "Two", body: "Details", icon: "http://app.invalid/check.png", tag: "", silent: true},
  ]);
  for (const key of ["schedule", "channelId", "actionTypeId", "attachments", "ongoing", "sound"]) {
    assert.throws(() => sendNotification({title: "Unsupported", [key]: true}), new RegExp(key));
  }
  await assert.rejects(registerActionTypes([]), /register_action_types/);
  await assert.rejects(createChannel({id: "test"}), /create_channel/);
  await assert.rejects(onAction(() => {}), /registerListener/);
  assert.equal(page.__TAURI_INTERNALS__.callbacks.size, 0);
  assert.equal(sent.length, 2);
  const notify = () => page.__TAURI_INTERNALS__.invoke("plugin:notification|notify", {options: {title: "IPC"}});
  const shown = notify();
  backend.deliver(sent.at(-1)[0], "show");
  await shown;
  const failed = notify();
  backend.deliver(sent.at(-1)[0], "error");
  await assert.rejects(failed, /delivery failed/);
  state = "denied";
  assert.equal(await isPermissionGranted(), false);
  state = null;
  backend.refresh();
  await assert.rejects(requestPermission());
  await assert.rejects(page.__TAURI_INTERNALS__.invoke("plugin:notification|notify", {options: {title: "no service"}}), /unavailable/);
});
