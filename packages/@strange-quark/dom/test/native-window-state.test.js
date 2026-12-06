// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import { installNative, NATIVE_API } from "../dist/native.js";

test("native.windowState targets the current named window", async () => {
  let dispatch;
  const calls = [];
  const global = {};
  dispatch = installNative(global, {
    nativeInvoke() {},
    windowLabel: "editor",
    windowState: true,
    labeledWindow(id, json) {
      calls.push(JSON.parse(json));
      dispatch(["reply", id, true, "null"]);
    },
  });
  const native = global[NATIVE_API];
  await native.windowState.save();
  await native.windowState.restore();
  assert.deepEqual(calls, [
    { op: "windowState", label: "editor", action: "save" },
    { op: "windowState", label: "editor", action: "restore" },
  ]);
});

test("native.windowState is absent when the app did not opt in", () => {
  const global = {};
  installNative(global, {
    nativeInvoke() {},
    windowLabel: "main",
    windowState: false,
    labeledWindow() {},
  });
  assert.equal(global[NATIVE_API].windowState, undefined);
});

test("native.windowState is absent without a window channel", () => {
  const global = {};
  installNative(global, { nativeInvoke() {}, windowLabel: "main", windowState: true });
  assert.equal(global[NATIVE_API].windowState, undefined);
});

test("native.windowState rejects when the host disables state", async () => {
  let dispatch;
  const global = {};
  dispatch = installNative(global, {
    nativeInvoke() {},
    windowLabel: "main",
    windowState: true,
    labeledWindow(id) {
      dispatch(["reply", id, false, JSON.stringify("window state is not enabled")]);
    },
  });
  await assert.rejects(
    global[NATIVE_API].windowState.save(),
    error => error === "window state is not enabled",
  );
});
