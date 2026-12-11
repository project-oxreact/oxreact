// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import { installDOM, NodeFilter, runFocusFixup, Selection } from "@oxreact/dom";

test("focus handlers can redirect a pending focus change", () => {
  const document = installDOM({});
  const first = document.body.appendChild(document.createElement("button"));
  const outside = document.body.appendChild(document.createElement("button"));
  const redirected = document.body.appendChild(document.createElement("button"));
  const seen = [];
  document.addEventListener("focusin", e => seen.push([e.type, e.target, e.relatedTarget]));
  document.addEventListener("focusout", e => seen.push([e.type, e.target, e.relatedTarget]), true);
  first.focus();
  first.addEventListener("focusout", () => redirected.focus(), { once: true });

  outside.focus();
  assert.equal(document.activeElement, redirected);
  assert.deepEqual(seen, [
    ["focusin", first, null], ["focusout", first, outside], ["focusin", redirected, null],
  ]);
  redirected.addEventListener("blur", () => first.focus(), { once: true });
  outside.focus();
  assert.equal(document.activeElement, first);
  assert.deepEqual(seen.slice(-2), [["focusin", first, null], ["focusout", redirected, null]]);
  assert.equal(seen.some(([, target]) => target === outside), false);
});

test("text controls select UTF-16 ranges and expose the focused text through getSelection", async () => {
  const window = {};
  const document = installDOM(window);
  const input = document.body.appendChild(document.createElement("input"));
  const area = document.body.appendChild(document.createElement("textarea"));
  input.value = "A💡BC";
  input.setSelectionRange(1, 3, "backward");
  assert.equal(window.getSelection().toString(), "");
  assert(window.getSelection() instanceof Selection);
  assert.equal(window.getSelection(), document.getSelection());
  input.focus();
  assert.equal(window.getSelection().toString(), "💡");
  input.selectionStart = 2;
  assert.equal(input.selectionDirection, "backward");
  input.selectionEnd = 1;
  assert.deepEqual([input.selectionStart, input.selectionEnd, input.selectionDirection], [1, 1, "backward"]);
  input.selectionStart = -1;
  assert.deepEqual([input.selectionStart, input.selectionEnd], [5, 5]);
  assert.throws(() => input.setSelectionRange(1), TypeError);

  area.value = "one\ntwo";
  const selected = new Promise(resolve => area.addEventListener("select", resolve, { once: true }));
  area.select();
  assert.equal(document.activeElement, area);
  assert.deepEqual([area.selectionStart, area.selectionEnd], [0, 7]);
  assert.equal(window.getSelection().toString(), "one\ntwo");
  assert.equal((await selected).isTrusted, true);

  input.type = "number";
  assert.equal(input.selectionStart, null);
  assert.throws(() => input.setSelectionRange(0, 1), { name: "InvalidStateError" });
  input.type = "password";
  input.value = "secret";
  input.select();
  assert.equal(window.getSelection().toString(), "••••••");
});

test("TreeWalker distinguishes accepting, skipping and pruning live branches", () => {
  const document = installDOM({});
  const root = document.body.appendChild(document.createElement("section"));
  const skip = root.appendChild(document.createElement("div"));
  const first = skip.appendChild(document.createElement("button"));
  const reject = root.appendChild(document.createElement("p"));
  reject.appendChild(document.createElement("button"));
  const last = root.appendChild(document.createElement("button"));
  last.append("ignored text");
  const walker = document.createTreeWalker(root, NodeFilter.SHOW_ELEMENT, { acceptNode(node) {
    if (node === reject) return NodeFilter.FILTER_REJECT;
    return node === skip ? NodeFilter.FILTER_SKIP : NodeFilter.FILTER_ACCEPT;
  } });
  assert.equal(walker.currentNode, root);
  assert.equal(walker.nextNode(), first);
  assert.equal(walker.nextNode(), last);
  assert.equal(walker.nextNode(), null);
  assert.equal(walker.previousNode(), first);
  assert.equal(walker.parentNode(), root);
  assert.equal(walker.lastChild(), last);
  assert.equal(walker.previousSibling(), first);
  const appended = root.appendChild(document.createElement("input"));
  assert.equal(walker.nextSibling(), last);
  assert.equal(walker.nextNode(), appended);
});

test("the focus fixup blurs a focused element that stopped being focusable", () => {
  const document = installDOM({});
  const seen = [];
  for (const type of ["blur", "focusout", "focus", "focusin"]) {
    document.addEventListener(type, e => seen.push([e.type, e.target.localName, e.relatedTarget, e.isTrusted]), true);
  }
  const button = document.body.appendChild(document.createElement("button"));
  button.focus();
  assert.equal(runFocusFixup(document), false, "a focusable element keeps focus");

  // As in Chromium, disabling does not blur at once: the next rendering update does.
  button.disabled = true;
  assert.equal(document.activeElement, button);
  seen.length = 0;
  assert.equal(runFocusFixup(document), true);
  assert.equal(document.activeElement, document.body);
  assert.deepEqual(seen, [["blur", "button", null, true], ["focusout", "button", null, true]]);
  assert.equal(runFocusFixup(document), false, "the viewport stays focused");

  const fieldset = document.body.appendChild(document.createElement("fieldset"));
  const input = fieldset.appendChild(document.createElement("input"));
  input.focus();
  fieldset.setAttribute("disabled", "");
  assert.equal(runFocusFixup(document), true);
  assert.equal(document.activeElement, document.body);

  const panel = document.body.appendChild(document.createElement("div"));
  const field = panel.appendChild(document.createElement("textarea"));
  field.focus();
  panel.style.display = "none";
  assert.equal(runFocusFixup(document), true);
  assert.equal(document.activeElement, document.body);

  const item = document.body.appendChild(document.createElement("div"));
  item.tabIndex = 0;
  item.focus();
  item.removeAttribute("tabindex");
  assert.equal(runFocusFixup(document), true);
  assert.equal(document.activeElement, document.body);
});

test("a script that selects inside an editing host focuses it", () => {
  const window = {};
  const document = installDOM(window);
  const outside = document.body.appendChild(document.createElement("p")).appendChild(document.createTextNode("outside"));
  const host = document.body.appendChild(document.createElement("div"));
  host.setAttribute("contenteditable", "");
  const text = host.appendChild(document.createTextNode("editable"));
  const selection = window.getSelection();
  const seen = [];
  host.addEventListener("focus", () => seen.push([selection.anchorNode, selection.anchorOffset]));

  selection.setBaseAndExtent(outside, 1, text, 2);
  assert.equal(document.activeElement, document.body, "a selection that starts outside");
  selection.collapse(text, 3);
  assert.equal(document.activeElement, host);
  assert.deepEqual(seen, [[text, 3]], "the selection is set before the host takes focus");
  host.blur();
  selection.collapse(text, 3);
  selection.getRangeAt(0).setEnd(text, 5);
  assert.equal(document.activeElement, document.body, "an unchanged selection and a moved Range leave focus alone");
  selection.setBaseAndExtent(text, 4, outside, 1);
  assert.equal(document.activeElement, host, "the anchor is in the host");
  selection.collapse(outside, 1);
  selection.removeAllRanges();
  assert.equal(document.activeElement, host);
});

test("nested modal dialogs confine focus and restore it on close", () => {
  const document = installDOM({});
  const append = tag => document.body.appendChild(document.createElement(tag));
  const outside = append("button");
  const first = append("dialog");
  const second = append("dialog");
  const field = first.appendChild(document.createElement("input"));
  assert.throws(() => document.createElement("dialog").showModal(), { name: "InvalidStateError" });
  outside.focus();
  first.showModal();
  assert.equal(document.activeElement, field);
  outside.focus();
  assert.equal(document.activeElement, field);
  second.showModal();
  assert.equal(document.activeElement, second);
  second.close("accepted");
  assert.equal(second.returnValue, "accepted");
  assert.equal(document.activeElement, field);
  first.close();
  assert.equal(document.activeElement, outside);
  first.show();
  assert.throws(() => first.showModal(), { name: "InvalidStateError" });
});
