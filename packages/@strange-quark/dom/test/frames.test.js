// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import test from "node:test";
import { installDOM, installFrames } from "@strange-quark/dom";

test("frame connection follows the active document and the owner's tree position", () => {
  const global = {};
  const document = installDOM(global, undefined, { url: "http://app.test/entry" });
  const first = document.body.appendChild(document.createElement("iframe"));
  let loads = 0;
  first.onload = () => { ++loads; assert.equal(first.contentWindow, global.frames[0]); };
  const removed = [];
  installFrames(global, document, (id, frame, base) => {
    assert.equal(base, document.URL);
    return { window: { id, document: { frame } } };
  }, id => removed.push(id));
  const subtree = document.createElement("div");
  const second = subtree.appendChild(document.createElement("iframe"));
  second.name = "preview";
  assert.equal(second.contentWindow, null);
  document.body.insertBefore(subtree, first);
  assert.equal(global.length, 2);
  assert.equal(global.preview, global[0]);
  assert.equal(global[1], first.contentWindow);
  assert.equal(second.contentWindow.name, "preview");
  second.name = "next";
  assert.equal(global.preview, second.contentWindow);
  assert.equal(global.next, undefined);
  second.contentWindow.name = "other";
  assert.equal(global.preview, undefined);
  assert.equal(global.other.document, second.contentDocument);
  const old = second.contentWindow;
  subtree.remove();
  assert.deepEqual(removed, [old.id]);
  assert.equal(global.other, undefined);
  assert.equal(second.contentDocument, null);
  document.body.appendChild(subtree);
  assert.notEqual(second.contentWindow, old);
  assert.equal(global.next.name, "next");
  old.name = "obsolete";
  assert.equal(global.obsolete, undefined);
  const inert = document.implementation.createHTMLDocument();
  assert.equal(inert.body.appendChild(inert.createElement("iframe")).contentWindow, null);
  assert.equal(loads, 1);
});
