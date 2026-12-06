// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import test from "node:test";
import { installNative, NATIVE_API } from "../dist/native.js";

test("desktop launch callbacks are distinct from app events and release the host watcher", async () => {
  const global = {};
  const initial = {id:"1", source:"initial", targets:[{kind:"url", url:"notes://one"}], argv:[], cwd:null};
  const watches = [];
  const dispatch = installNative(global, {
    nativeInvoke() {}, initialActivation: () => JSON.stringify(initial), watchActivations: active => watches.push(active),
  });
  const native = global[NATIVE_API];
  const calls = [];
  const off = native.activation.onOpen(a => calls.push("open " + a.id));
  const unlisten = native.singleInstance.onSecondLaunch(a => calls.push("second " + a.id));
  assert.deepEqual(await native.activation.getInitial(), initial);
  dispatch(["event", "activation", JSON.stringify(initial)]);
  dispatch(["activation", JSON.stringify(initial)]);
  dispatch(["activation", JSON.stringify({...initial, id:"2", source:"secondLaunch"})]);
  dispatch(["activation", JSON.stringify({...initial, id:"3", source:"secondLaunch", targets:[]})]);
  off();
  unlisten();
  unlisten();
  assert.deepEqual(calls, ["open 1", "open 2", "second 2", "second 3"]);
  assert.deepEqual(watches, [true, false]);
  const headless = {};
  installNative(headless, {nativeInvoke() {}});
  assert.equal(headless[NATIVE_API].activation, undefined);
  assert.equal(headless[NATIVE_API].singleInstance, undefined);
});
