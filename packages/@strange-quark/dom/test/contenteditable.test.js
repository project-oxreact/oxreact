// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import { installDOM } from "@strange-quark/dom";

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
