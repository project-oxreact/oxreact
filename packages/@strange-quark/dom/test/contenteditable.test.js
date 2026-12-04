// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import { bootstrapDocument, installDocumentBindings, installDOM } from "@strange-quark/dom";
import { Journal, RECORD_BYTES } from "@strange-quark/dom/journal";
import { focusFromPointer, moveTabFocus, nodeId } from "../dist/document.js";
import { beginDocumentPress, updateDocumentPress } from "../dist/editing/pointer.js";

test("editing attributes reflect enumerated values with ASCII case folding", () => {
  const element = installDOM({}).createElement("div");
  assert.equal(element.contentEditable, "inherit");
  for (const [attr, state] of [["", "true"], ["TRUE", "true"], ["FALSE", "false"],
    ["PLAINtext-ONLY", "plaintext-only"], [" false ", "inherit"], ["x", "inherit"]]) {
    element.setAttribute("contenteditable", attr);
    assert.equal(element.contentEditable, state);
  }
  for (const state of ["true", "false", "plaintext-only"]) {
    element.contentEditable = state.toUpperCase();
    assert.equal(element.getAttribute("contenteditable"), state);
  }
  for (const invalid of ["", "invalid", " true "]) {
    assert.throws(() => { element.contentEditable = invalid; }, { name: "SyntaxError" });
    assert.equal(element.contentEditable, "plaintext-only");
  }
  element.contentEditable = "INHERIT";
  assert.equal(element.hasAttribute("contenteditable"), false);
  for (const mode of ["none", "text", "decimal", "numeric", "tel", "search", "email", "url", "invalid"]) {
    element.inputMode = mode.toUpperCase();
    assert.equal(element.getAttribute("inputmode"), mode.toUpperCase());
    assert.equal(element.inputMode, mode === "invalid" ? "" : mode);
  }
});

test("editability follows the current light HTML ancestry across moves and adoption", () => {
  const document = installDOM({});
  const parent = document.createElement("div");
  const island = parent.appendChild(document.createElement("div"));
  const leaf = island.appendChild(document.createElement("span"));
  parent.contentEditable = "plaintext-only";
  assert.equal(leaf.isContentEditable, true);
  island.contentEditable = "false";
  assert.equal(leaf.isContentEditable, false);
  leaf.contentEditable = "true";
  assert.equal(leaf.isContentEditable, true);
  leaf.removeAttribute("contenteditable");
  parent.appendChild(leaf);
  assert.equal(leaf.isContentEditable, true);
  const shadow = parent.attachShadow({ mode: "open" });
  shadow.appendChild(leaf);
  assert.equal(leaf.isContentEditable, false);
  const svg = parent.appendChild(document.createElementNS("http://www.w3.org/2000/svg", "foreignObject"));
  svg.appendChild(leaf);
  assert.equal(leaf.isContentEditable, false);
  const other = installDOM({});
  other.body.appendChild(other.adoptNode(leaf));
  assert.equal(leaf.isContentEditable, false);
  other.body.setAttribute("contenteditable", "");
  assert.equal(leaf.isContentEditable, true);
});

test("host focus establishes a text boundary before focus events and retains a backward range on blur", () => {
  const document = installDOM({});
  const host = document.body.appendChild(document.createElement("div"));
  host.contentEditable = "true";
  const hidden = host.appendChild(document.createElement("span"));
  hidden.hidden = true;
  hidden.textContent = "skip";
  const text = host.appendChild(document.createElement("strong")).appendChild(document.createTextNode("  word"));
  const button = document.body.appendChild(document.createElement("button"));
  const selection = document.getSelection();
  const seen = [];
  host.addEventListener("focus", () => seen.push([selection.focusNode, selection.focusOffset]));
  host.focus({ preventScroll: true });
  assert.deepEqual(seen, [[text, 2]]);
  selection.setBaseAndExtent(text, 5, text, 3);
  button.focus();
  const range = selection.getRangeAt(0);
  host.focus();
  assert.equal(selection.getRangeAt(0), range);
  assert.equal(selection.direction, "backward");
  assert.deepEqual(seen[1], [text, 3]);
  const control = host.appendChild(document.createElement("input"));
  control.focus();
  host.focus();
  assert.equal(selection.focusNode, text);
  assert.equal(selection.focusOffset, 2);
});

test("pointer and tab defaults distinguish editing hosts, controls and explicit tabindex", () => {
  const document = installDOM({});
  const host = document.body.appendChild(document.createElement("div"));
  host.contentEditable = "true";
  const nested = host.appendChild(document.createElement("b"));
  nested.contentEditable = "true";
  const mark = nested.appendChild(document.createElement("i"));
  mark.textContent = "marked";
  const island = host.appendChild(document.createElement("span"));
  island.contentEditable = "false";
  const inner = island.appendChild(document.createElement("div"));
  inner.contentEditable = "plaintext-only";
  const control = host.appendChild(document.createElement("button"));
  nested.focus();
  assert.equal(document.activeElement, document.body);
  focusFromPointer(document, mark, 0);
  assert.equal(document.activeElement, host);
  assert.equal(document.getSelection().focusNode, mark.firstChild);
  assert.equal(host.tabIndex, -1);
  moveTabFocus(document, false, 1);
  assert.equal(document.activeElement, inner);
  assert.equal(document.getSelection().focusNode, inner);
  moveTabFocus(document, false, 2);
  assert.equal(document.activeElement, control);
  nested.tabIndex = 0;
  host.focus();
  moveTabFocus(document, false, 3);
  assert.equal(document.activeElement, nested);
  control.focus();
  control.addEventListener("blur", () => inner.focus(), {once:true});
  host.focus();
  assert.equal(document.activeElement, inner);
  assert.equal(document.getSelection().anchorNode, inner);
});

test("an editing host removed by a blur listener cannot take focus or replace a sibling document selection", () => {
  const parent = installDOM({});
  const sibling = installDOM({});
  const host = parent.body.appendChild(parent.createElement("div"));
  const other = sibling.body.appendChild(sibling.createElement("div"));
  host.contentEditable = other.contentEditable = "true";
  other.appendChild(sibling.createTextNode("other"));
  other.focus();
  const before = sibling.getSelection().getRangeAt(0);
  const button = parent.body.appendChild(parent.createElement("button"));
  button.focus();
  button.addEventListener("blur", () => host.remove());
  host.focus();
  assert.equal(parent.activeElement, parent.body);
  assert.equal(parent.getSelection().rangeCount, 0);
  assert.equal(sibling.activeElement, other);
  assert.equal(sibling.getSelection().getRangeAt(0), before);
});

test("a pointer selection keeps to its anchor's side of editing boundaries", () => {
  const window = {};
  const journal = new Journal(buffer => new DataView(buffer).getUint32(0, true) / RECORD_BYTES);
  const document = bootstrapDocument(journal, 1, 0, []);
  installDOM(window, document);
  const body = document.appendChild(document.createElement("body"));
  const before = body.appendChild(document.createElement("p")).appendChild(document.createTextNode("before"));
  const host = body.appendChild(document.createElement("div"));
  host.setAttribute("contenteditable", "");
  const text = host.appendChild(document.createTextNode("alpha "));
  const island = host.appendChild(document.createElement("span"));
  island.setAttribute("contenteditable", "false");
  island.append("island");
  let hit;
  const tested = [];
  installDocumentBindings(window, document, {
    query(kind, id, argument) {
      // Kind 20 is the selection hit test; focusing reads computed style.
      if (kind === 20) tested.push(id);
      if (kind === 20) return [hit, hit].map(([node, offset]) => [nodeId(node), offset, false]);
      return argument?.property === "display" ? "block" : "visible";
    },
    postTask: queueMicrotask,
  });
  const selection = document.getSelection();
  const drag = (from, to, over = body) => {
    hit = from;
    const press = beginDocumentPress(document, body, 0, 0, 1, false, false, 1);
    if (press === null) return null;
    hit = to;
    updateDocumentPress(press, over, 0, 0, 1);
    return [selection.anchorNode, selection.anchorOffset, selection.focusNode, selection.focusOffset];
  };
  assert.deepEqual(drag([before, 1], [text, 3]), [before, 1, host, 0]);
  assert.notEqual(document.activeElement, host, "a selection that starts outside the host");
  assert.deepEqual(drag([text, 3], [before, 1]), [text, 3, text, 0]);
  // Once the pointer leaves the anchor's host, the host itself is hit tested.
  tested.length = 0;
  drag([text, 3], [text, 1], body);
  assert.equal(tested.at(-1), nodeId(host));
  drag([text, 3], [text, 1], island);
  assert.equal(tested.at(-1), nodeId(island));
  assert.deepEqual(drag([text, 3], [island.firstChild, 2]), [text, 3, island, 0]);
  assert.deepEqual(drag([island.firstChild, 2], [text, 3]), [island.firstChild, 2, island.firstChild, 0]);
  const after = body.appendChild(document.createElement("p")).appendChild(document.createTextNode("after"));
  host.blur();
  // Run backwards into the host, a drag makes the selection start there.
  assert.deepEqual(drag([after, 2], [text, 3]), [after, 2, host, 2]);
  assert.equal(document.activeElement, host);
  // The hit test places a point beside the host before it.
  assert.deepEqual(drag([body, 1], [text, 3]), [before, 6, host, 0]);
  body.firstChild.remove();
  assert.equal(drag([body, 0], [text, 3]), null);
  assert.equal(selection.rangeCount, 0);
});
