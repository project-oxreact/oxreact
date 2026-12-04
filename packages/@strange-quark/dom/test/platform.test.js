// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import { bootstrapDocument, installDOM, installInput, installPlatform } from "@strange-quark/dom";
import { Journal } from "@strange-quark/dom/journal";
import { menuEdit, nodeId } from "../dist/document.js";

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

// A DOM without the engine parses no markup, so the pages are built by hand.
const tree = (tag, attributes, ...children) => document => {
  const element = document.createElement(tag);
  for (const [name, value] of Object.entries(attributes)) element.setAttribute(name, value);
  element.append(...children.map(child => typeof child === "string" ? child : child(document)));
  return element;
};

function selectionPage(markup) {
  const global = { Blob, File, reportError(error) { throw error; } };
  const document = installDOM(global);
  const writes = [];
  installPlatform(global, document, {
    utf8Encode: text => new TextEncoder().encode(text),
    utf8Decode: bytes => new TextDecoder().decode(bytes),
    postTask() {},
    clipboardRead() {},
    clipboardWrite(_request, data) {
      writes.push(Object.fromEntries(data.map(([type, bytes]) => [type, new TextDecoder().decode(bytes)])));
    },
  });
  document.body.append(markup(document));
  const events = [];
  for (const type of ["copy", "cut", "beforeinput", "input"]) {
    document.addEventListener(type, event => events.push([type, event.target.id, event.inputType ?? ""]), true);
  }
  const run = (key, time = 1) => menuEdit(document, key, time, document.activeElement);
  return { document, writes, events, run, byId: id => document.getElementById(id), selection: document.getSelection() };
}

test("copying a document selection writes its text and markup", () => {
  const { writes, events, run, byId, selection } = selectionPage(tree("p", { id: "p" }, "Hello ", tree("b", { id: "b" }, "bold & more")));
  run("copy");
  assert.deepEqual(writes, [], "nothing is selected");
  selection.setBaseAndExtent(byId("p").firstChild, 2, byId("b").firstChild, 6);
  run("copy");
  assert.equal(writes[0]["text/plain"], "llo bold &");
  assert.match(writes[0]["text/html"], /llo .*<b [^>]*>bold &amp;<\/b>/);
  run("cut");
  assert.equal(writes.length, 1, "a cut outside an editing host takes nothing");
  assert.equal(byId("p").textContent, "Hello bold & more");
  assert.deepEqual(events.map(event => event.slice(0, 2)), [["copy", ""], ["copy", "p"], ["cut", "p"]]);
});

test("a copy listener that prevents the default supplies the clipboard", () => {
  const { document, writes, run, byId, selection } = selectionPage(tree("p", { id: "p" }, "Hello"));
  selection.selectAllChildren(byId("p"));
  document.addEventListener("copy", event => {
    event.preventDefault();
    event.clipboardData.setData("text/plain", "mine");
  });
  run("copy");
  assert.deepEqual(writes, [{ "text/plain": "mine" }]);
});

test("cutting in an editing host removes the selection", () => {
  const cut = (children, from, to) => {
    const page = selectionPage(tree("div", { id: "e", contenteditable: "" }, ...children));
    const host = page.byId("e");
    const point = ([path, offset]) => [path.reduce((node, index) => node.childNodes[index], host), offset];
    page.selection.setBaseAndExtent(...point(from), ...point(to));
    page.run("cut");
    return { ...page, html: host.innerHTML, host };
  };
  const page = cut(["one two three"], [[0], 4], [[0], 7]);
  assert.equal(page.writes[0]["text/plain"], "two");
  assert.equal(page.html, "one&nbsp; three");
  assert.deepEqual(page.events, [["cut", "e", ""], ["beforeinput", "e", "deleteByCut"], ["input", "e", "deleteByCut"]]);
  assert.equal(page.selection.anchorOffset, 4);
  assert.equal(cut(["one two"], [[0], 0], [[0], 3]).html, "&nbsp;two");
  assert.equal(cut(["one two"], [[0], 4], [[0], 7]).html, "one&nbsp;");
  assert.equal(cut(["a ", tree("b", {}, "two"), " c"], [[1, 0], 0], [[1, 0], 3]).html, "a &nbsp;c");
  assert.equal(cut(["one"], [[0], 0], [[0], 3]).html, "<br>");
  const joined = cut([tree("div", {}, "one"), tree("div", {}, "two ", tree("i", {}, "x"))], [[0, 0], 1], [[1, 0], 2]);
  assert.equal(joined.html, "<div>oo <i>x</i></div>");
  assert.equal(joined.selection.anchorNode.data, "oo ");
});

test("a prevented beforeinput keeps the cut text in place", () => {
  const { document, writes, run, byId, selection } = selectionPage(tree("div", { id: "e", contenteditable: "" }, "alpha"));
  selection.setBaseAndExtent(byId("e").firstChild, 1, byId("e").firstChild, 3);
  document.addEventListener("beforeinput", event => event.preventDefault());
  run("cut");
  assert.equal(writes[0]["text/plain"], "lp");
  assert.equal(byId("e").textContent, "alpha");
});

test("plain text goes to the Windows clipboard with CR LF line endings", async () => {
  for (const [os, lines] of [["windows", "a\r\nb\r\nc\r\nd"], ["linux", "a\nb\r\nc\rd"]]) {
    const global = { Blob, File, reportError(error) { throw error; } };
    const document = installDOM(global);
    const writes = [];
    const complete = installPlatform(global, document, {
      os,
      utf8Encode: value => new TextEncoder().encode(value),
      utf8Decode: bytes => new TextDecoder().decode(bytes),
      postTask() {},
      clipboardRead() {},
      clipboardWrite(request, data) {
        writes.push(Object.fromEntries(data.map(([type, bytes]) => [type, new TextDecoder().decode(bytes)])));
        queueMicrotask(() => complete(request, true));
      },
    });
    const value = "a\nb\r\nc\rd";
    await global.navigator.clipboard.writeText(value);
    assert.deepEqual(writes, [{ "text/plain": lines }], os);

    writes.length = 0;
    const field = document.body.appendChild(document.createElement("textarea"));
    field.value = "x\ny";
    field.focus();
    field.select();
    menuEdit(document, "copy", 1, field);
    document.addEventListener("copy", event => {
      event.preventDefault();
      event.clipboardData.setData("text/plain", "own\nlines");
    });
    menuEdit(document, "copy", 1, field);
    assert.deepEqual(writes.map(entry => entry["text/plain"]), [os === "windows" ? "x\r\ny" : "x\ny", "own\nlines"], os);
  }
});
