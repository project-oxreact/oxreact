// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import { installNative, registerWindowRequests } from "../dist/native.js";
import { EventTarget } from "../dist/events.js";

function realm(state = null) {
  const global = { URL, document: {baseURI: "http://oxreact.invalid/notes/page"} };
  const sent = [];
  const operations = [];
  registerWindowRequests(global, async op => { operations.push(op); });
  let permissionCall;
  const dispatch = installNative(global, {
    nativeInvoke() {}, notificationPermission: () => state,
    requestNotificationPermission: id => { permissionCall = id; },
    pageNotification: (token, options) => sent.push([token, options && JSON.parse(options)]),
  });
  return { global, sent, operations, event: (id, kind) => dispatch(["notification", id, kind]),
    permission(value) { state = value; dispatch(["notificationPermission"]); },
    reply(value) { dispatch(["reply", permissionCall, true, JSON.stringify(value)]); } };
}

test("Notification follows service availability and permission updates", async () => {
  const r = realm();
  assert.equal("Notification" in r.global, false);
  r.permission("granted");
  const N = r.global.Notification;
  assert.equal(N.permission, "granted");
  const callbacks = [];
  const p = N.requestPermission(value => callbacks.push(value));
  r.reply("granted");
  assert.equal(await p, "granted");
  assert.deepEqual(callbacks, ["granted"]);
  r.permission(null);
  assert.equal("Notification" in r.global, false);
  assert.equal(N.permission, "denied");
  r.permission("default");
  assert.equal(r.global.Notification, N);
  assert.equal(N.permission, "default");
});

test("desktop notifications match Chromium defaults and constructor failures", () => {
  const { global: {Notification: N}, sent } = realm("granted");
  const empty = new N("hello");
  assert.ok(empty instanceof EventTarget);
  assert.deepEqual([empty.title, empty.body, empty.tag, empty.icon, empty.silent], ["hello", "", "", "", false]);
  assert.equal(empty.onshow, null);
  assert.equal(Object.prototype.toString.call(empty), "[object Notification]");
  assert.equal(N.length, 1);
  assert.equal(N.requestPermission.length, 0);
  assert.throws(() => new N(), TypeError);
  assert.throws(() => new N(Symbol()), TypeError);
  assert.throws(() => new N("x", 1), TypeError);
  assert.throws(() => new N("x", {actions: [{action:"a", title:"A"}]}), TypeError);
  assert.throws(() => new N("x", {renotify: true}), TypeError);
  assert.throws(() => new N("x", {silent: true, vibrate: [1]}), TypeError);
  const n = new N("saved", {body: 123, tag: "file", icon: "photo.png", silent: true});
  assert.deepEqual(sent[1][1], {title:"saved", body:"123", tag:"file",
    icon:"http://oxreact.invalid/notes/photo.png", silent:true});
  assert.equal(n.icon, sent[1][1].icon);
  const malformed = new N("\ud800");
  assert.equal(malformed.title, "\ud800");
  assert.equal(sent[2][1].title, "\ufffd");
  assert.equal(new N("invalid icon", {icon:"http://["}).icon, "");
});

test("early close, clicks, replacement and delivery errors reach the owning object", () => {
  const r = realm("granted"), N = r.global.Notification;
  const first = new N("first"), second = new N("second"), log = [];
  for (const name of ["show", "click", "close", "error"]) {
    first.addEventListener(name, e => {
      assert.equal(e.target, first); assert.equal(e.isTrusted, true); log.push(e.type);
    });
  }
  second.onerror = e => log.push("second " + e.type);
  first.close(); first.close();
  assert.equal(r.sent.length, 2);
  r.event(1, "show");
  r.event(1, "click"); r.event(1, "close"); r.event(1, "click"); first.close();
  assert.deepEqual(r.operations, ["focus"]);
  second.onclick = e => e.preventDefault();
  r.event(2, "click");
  assert.deepEqual(r.operations, ["focus"]);
  r.event(2, "error"); r.event(2, "close");
  assert.deepEqual(r.sent.slice(2), [[1, null]]);
  assert.deepEqual(log, ["show", "click", "close", "second error"]);
});
