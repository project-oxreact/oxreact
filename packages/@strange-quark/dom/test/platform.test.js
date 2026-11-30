// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import { bootstrapDocument, installInput, installPlatform } from "@strange-quark/dom";
import { Journal } from "@strange-quark/dom/journal";
import { nodeId } from "../dist/document.js";

function navigatorFor(host = {}) {
  const global = { Blob, File, reportError() {} };
  const document = bootstrapDocument(new Journal(), 1, 0, []);
  installPlatform(global, document, {
    utf8Encode: text => new TextEncoder().encode(text),
    utf8Decode: bytes => new TextDecoder().decode(bytes),
    postTask() {},
    ...host,
  });
  return global.navigator;
}

test("navigator identifies Linux x86_64 and aarch64", () => {
  for (const [arch, suffix] of [["x86_64", "x86_64"], ["aarch64", "aarch64"]]) {
    const navigator = navigatorFor({ os: "linux", arch });
    assert.equal(navigator.userAgent, `Mozilla/5.0 (X11; Linux ${suffix}) StrangeQuark`);
    assert.equal(navigator.platform, `Linux ${suffix}`);
  }
});

test("navigator identifies macOS and Windows independent of architecture", () => {
  const mac = navigatorFor({ os: "macos", arch: "aarch64" });
  assert.equal(mac.userAgent, "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) StrangeQuark");
  assert.equal(mac.platform, "MacIntel");

  const windows = navigatorFor({ os: "windows", arch: "aarch64" });
  assert.equal(windows.userAgent, "Mozilla/5.0 (Windows NT 10.0; Win64; x64) StrangeQuark");
  assert.equal(windows.platform, "Win32");
});

test("navigator reports online, as the worker navigator and Chromium do", () => {
  const navigator = navigatorFor();
  assert.equal("onLine" in navigator, true);
  assert.equal(navigator.onLine, true);
});

test("navigator defaults to Linux x86_64 when host identity is omitted", () => {
  const navigator = navigatorFor();
  assert.equal(navigator.userAgent, "Mozilla/5.0 (X11; Linux x86_64) StrangeQuark");
  assert.equal(navigator.platform, "Linux x86_64");
});

test("execCommand copies and cuts through the platform clipboard only during a user gesture", () => {
  const global = { Blob, File, reportError() {} };
  const document = bootstrapDocument(new Journal(), 1, 0, []);
  const body = document.appendChild(document.createElement("html")).appendChild(document.createElement("body"));
  const field = body.appendChild(document.createElement("textarea"));
  const writes = [];
  installPlatform(global, document, {
    utf8Encode: text => new TextEncoder().encode(text),
    utf8Decode: bytes => new TextDecoder().decode(bytes),
    postTask() {},
    clipboardRead() {},
    clipboardWrite(_request, data) {
      writes.push(data.map(([type, bytes]) => [type, new TextDecoder().decode(bytes)]));
    },
  });
  const dispatch = installInput(document, { inputResult() {} });
  const events = [];
  for (const type of ["copy", "cut"]) field.addEventListener(type, event => events.push([type, event.isTrusted]));

  assert.deepEqual(["copy", "Cut", "paste", "bold"].map(command => document.queryCommandSupported(command)),
    [true, true, false, false]);
  field.value = "hello world";
  field.focus();
  field.setSelectionRange(0, 5);
  assert.equal(document.queryCommandEnabled("copy"), false);
  assert.equal(document.execCommand("copy"), false, "no user gesture");
  assert.deepEqual(events, []);

  dispatch({ id: 1, type: "pointerdown", target: nodeId(field), related: 0, time: 1, cancelable: true, fields: {
    pointerType: "mouse", pointerId: 1, button: 0, buttons: 1, isPrimary: true, boundaryUpdate: false,
    x: 1, y: 1, pressure: 0.5, samples: [], clickCount: 1,
    ctrlKey: false, altKey: false, shiftKey: false, metaKey: false,
  } });
  field.setSelectionRange(0, 5);
  assert.equal(document.queryCommandEnabled("copy"), true);
  assert.equal(document.execCommand("copy"), true);
  assert.equal(document.execCommand("cut"), true);
  assert.equal(document.execCommand("paste"), false);
  assert.deepEqual(events, [["copy", true], ["cut", true]]);
  assert.deepEqual(writes, [[["text/plain", "hello"]], [["text/plain", "hello"]]]);
  assert.equal(field.value, " world");
});
