// SPDX-License-Identifier: MIT

// Paste and Select All in editing hosts. Expected markup is what the pinned
// Chromium produces. HTML parsing goes through parse5 here.

import assert from "node:assert/strict";
import test from "node:test";
import { replaceHostText } from "../dist/editing/paste.js";
import { parse } from "parse5";
import { installDocumentBindings, installDOM, installPlatform } from "@oxreact/dom";
import { keyboardDefault, menuEdit } from "../dist/document.js";

function parsed(node) {
  switch (node.nodeName) {
    case "#text": return { kind: "text", value: node.value };
    case "#comment": return { kind: "comment", value: node.data };
    case "#documentType": return { kind: "doctype", name: node.name, publicId: "", systemId: "" };
    default: return {
      kind: "element", namespace: node.namespaceURI, localName: node.tagName, prefix: null,
      attrs: node.attrs.map(({ name, value }) => ({ namespace: null, localName: name, prefix: null, value })),
      children: (node.content ?? node).childNodes.map(parsed),
    };
  }
}

const tree = (tag, attributes, ...children) => document => {
  const element = document.createElement(tag);
  for (const [name, value] of Object.entries(attributes)) element.setAttribute(name, value);
  element.append(...children.map(child => typeof child === "string" ? child : child(document)));
  return element;
};

function page(markup, os = "linux") {
  const global = { Blob, File, URL, reportError(error) { throw error; } };
  const document = installDOM(global, undefined, { url: "https://app.test/" });
  installDocumentBindings(global, document, {
    parseFragment: () => [],
    parseHtml: html => ({ quirksMode: 0, nodes: parse(html, { scriptingEnabled: false }).childNodes.map(parsed) }),
    query() { return null; },
    scrollOffset() { return { left: 0, top: 0 }; },
    queryNumber() { return 0; },
    postTask(callback) { callback(); },
  });
  let clipboard = [];
  let read;
  const complete = installPlatform(global, document, {
    os,
    utf8Encode: text => new TextEncoder().encode(text),
    utf8Decode: bytes => new TextDecoder().decode(bytes),
    postTask() {},
    clipboardRead(request) { read = request; },
    clipboardWrite() {},
  });
  document.body.append(...markup.map(node => node(document)));
  const events = [];
  for (const type of ["selectstart", "paste", "beforeinput", "input"]) {
    document.addEventListener(type, event => events.push(event), true);
  }
  const byId = id => document.getElementById(id);
  const paste = async entries => {
    clipboard = Object.entries(entries).map(([type, text]) => [type, new TextEncoder().encode(text)]);
    menuEdit(document, "paste", 1, document.activeElement);
    complete(read, true, clipboard);
    await new Promise(resolve => setTimeout(resolve));
  };
  return { document, selection: document.getSelection(), events, byId, paste };
}

const host = (...children) => tree("div", { id: "h", contenteditable: "" }, ...children);

/** A host whose caret, or selection, is marked by | or by [ and ] in its text. */
function marked(markup, extra = []) {
  const result = page([markup, ...extra]);
  const root = result.byId("h");
  const marks = {};
  const walk = node => {
    if (node.nodeType !== 3) return [...node.childNodes].forEach(walk);
    for (const mark of "[]|") {
      const at = node.data.indexOf(mark);
      if (at >= 0) {
        node.data = node.data.slice(0, at) + node.data.slice(at + 1);
        marks[mark] = [node, at];
      }
    }
  };
  walk(root);
  root.focus();
  if (marks["|"]) result.selection.collapse(...marks["|"]);
  else if (marks["["]) result.selection.setBaseAndExtent(...marks["["], ...marks["]"]);
  result.events.length = 0;
  return { ...result, root };
}

async function pasted(markup, entries) {
  const result = marked(markup);
  await result.paste(entries);
  return result;
}
const text = value => ({ "text/plain": value });
const html = value => ({ "text/plain": "x", "text/html": value });

test("pasting a line inserts it at the caret with Chromium's events", async () => {
  const { root, selection, events } = await pasted(host("one |two"), text("XY"));
  assert.equal(root.innerHTML, "one XYtwo");
  assert.deepEqual([selection.anchorNode.data, selection.anchorOffset, selection.isCollapsed], ["one XYtwo", 6, true]);
  assert.deepEqual(events.map(event => [event.type, event.inputType]),
    [["paste", undefined], ["beforeinput", "insertFromPaste"], ["input", "insertFromPaste"]]);
  const [, before] = events;
  assert.equal(before.data, null);
  assert.equal(before.cancelable, true);
  assert.deepEqual([...before.dataTransfer.types], ["text/plain"]);
  assert.equal(before.getTargetRanges()[0].startOffset, 4);
});

test("pasting replaces the selection, across blocks too", async () => {
  assert.equal((await pasted(host("one [tw]o"), text("XY"))).root.innerHTML, "one XYo");
  const blocks = host(tree("div", {}, "fi[rst"), tree("div", {}, "sec]ond"));
  assert.equal((await pasted(blocks, text("X"))).root.innerHTML, "<div>fiXond</div>");
});

test("pasted spaces and tabs survive collapsing", async () => {
  assert.equal((await pasted(host("one|two"), text(" x  y "))).root.innerHTML, "one x&nbsp; y two");
  assert.equal((await pasted(host("one|"), text("a  "))).root.innerHTML, "onea&nbsp;&nbsp;");
  assert.equal((await pasted(host("|two"), text("  a"))).root.innerHTML, "&nbsp; atwo");
  assert.equal((await pasted(host("one|two"), text("a\tb"))).root.innerHTML,
    'onea<span style="white-space:pre">\t</span>btwo');
});

test("pasted lines become breaks and divs", async () => {
  const cases = [
    ["a\nb", "onea<br>btwo"],
    ["a\r\nb", "onea<br>btwo"],
    ["a\n", "onea<br>two"],
    ["\n", "one<div><br></div>two"],
    ["a\n\nb", "onea<div><br></div>btwo"],
    ["a\nb\nc\nd", "onea<div>b</div><div>c</div>dtwo"],
    ["\na", "one<div><br></div>atwo"],
  ];
  for (const [value, expected] of cases) {
    assert.equal((await pasted(host("one|two"), text(value))).root.innerHTML, expected, JSON.stringify(value));
  }
  assert.equal((await pasted(host("one|"), text("a\nb"))).root.innerHTML, "onea<div>b</div>");
  const empty = page([host()]);
  empty.byId("h").focus();
  await empty.paste(text("a\nb"));
  assert.equal(empty.byId("h").innerHTML, "<div>a</div><div>b</div>");
  assert.equal(empty.selection.anchorNode.data, "b");
});

test("pasted lines take the kind of the block they split", async () => {
  assert.equal((await pasted(host(tree("p", {}, "pa|ra")), text("a\nb"))).root.innerHTML, "<p>paa</p><p>bra</p>");
  assert.equal((await pasted(host(tree("div", {}, "one|two")), text("a\nb\nc"))).root.innerHTML,
    "<div>onea</div><div>b</div><div>ctwo</div>");
  assert.equal((await pasted(host(tree("ul", {}, tree("li", {}, "it|em"))), text("a\nb"))).root.innerHTML,
    "<ul><li>it</li><li>a</li><li>b</li><li>em</li></ul>");
});

test("a plaintext-only host takes the text as it is", async () => {
  const { root, events } = await pasted(tree("div", { id: "h", contenteditable: "plaintext-only" }, "one|two"),
    { "text/plain": "a\nb", "text/html": "<b>a</b>" });
  assert.equal(root.textContent, "onea\nbtwo");
  assert.equal(root.children.length, 0);
  assert.deepEqual([events[1].data, events[1].dataTransfer, events[1].getTargetRanges().length], ["a\nb", null, 0]);
});

test("pasted markup is inserted without what could run script", async () => {
  const { root } = await pasted(host("one|two"), html('<b onclick="alert(1)">x</b><script>bad()</script>' +
    '<style>b{}</style><img src="x" onerror="bad()"><a href=" java\tscript:bad()">j</a>'));
  assert.equal(root.innerHTML, 'one<b>x</b><img src="https://app.test/x"><a>j</a>two');
});

test("pasted paragraphs join the text around the caret", async () => {
  const cases = [
    ["<b>bold</b> <i>it</i>", "one<b>bold</b> <i>it</i>two"],
    ["<div>A</div>", "oneAtwo<br>"],
    ["<p>A</p><p>B</p>", "oneA<br>Btwo"],
    ["<p>A</p><p>B</p><p>C</p>", "oneA<p>B</p>Ctwo"],
    ["A<div>B</div>C", "oneA<div>B</div>Ctwo"],
    ["<h1>T</h1><p>body</p>", "one<h1>T</h1>bodytwo"],
    ["<ul><li>A</li></ul>", "one<ul><li>A</li></ul>two"],
    ["<div>\n  <p>A</p>\n  <p>B</p>\n</div>\n", "oneA<br>Btwo"],
    ["<html><body>\r\n<!--StartFragment--><i>x</i><!--EndFragment-->\r\n</body></html>", "one<i>x</i>two"],
  ];
  for (const [value, expected] of cases) {
    assert.equal((await pasted(host("one|two"), html(value))).root.innerHTML, expected, value);
  }
  assert.equal((await pasted(host(tree("div", {}, "one|two")), html("<div>A</div>"))).root.innerHTML, "<div>oneAtwo</div>");
});

test("prevented paste and beforeinput events leave the host alone", async () => {
  for (const type of ["paste", "beforeinput"]) {
    const result = marked(host("one|two"));
    result.document.addEventListener(type, event => event.preventDefault());
    await result.paste(text("XY"));
    assert.equal(result.root.innerHTML, "onetwo");
    assert.equal(result.events.some(event => event.type === "input"), false);
  }
});

test("a paste outside an editing host only fires the event where the selection is", async () => {
  const { root, events } = await pasted(tree("p", { id: "h" }, "one|two"), text("XY"));
  assert.equal(root.innerHTML, "onetwo");
  assert.deepEqual(events.map(event => [event.type, event.target.id]), [["paste", "h"]]);
});

const selected = selection => [selection.anchorNode.data, selection.anchorOffset, selection.focusNode.data, selection.focusOffset];

test("select all in an editing host selects the host's contents", () => {
  const outside = [tree("p", {}, "after")];
  const { document, selection, events } = marked(host("one ", tree("b", {}, "tw|o"), tree("div", {}, "three")), outside);
  menuEdit(document, "selectAll", 1, document.activeElement);
  assert.deepEqual(selected(selection), ["one ", 0, "three", 5]);
  assert.deepEqual(events.map(event => [event.type, event.target.id]), [["selectstart", "h"]]);
});

test("select all outside an editing host selects the page", () => {
  const { document, selection } = page([tree("p", {}, "before"), tree("div", { tabindex: "0", id: "d" }, "mid"), tree("p", {}, "after")]);
  document.getElementById("d").focus();
  menuEdit(document, "selectAll", 1, document.activeElement);
  assert.deepEqual(selected(selection), ["before", 0, "after", 5]);
});

test("a prevented selectstart keeps the selection, and an empty host its caret", () => {
  const kept = marked(host("on|e"));
  kept.document.addEventListener("selectstart", event => event.preventDefault());
  menuEdit(kept.document, "selectAll", 1, kept.document.activeElement);
  assert.deepEqual(selected(kept.selection), ["one", 2, "one", 2]);
  const empty = page([host()]);
  empty.byId("h").focus();
  empty.events.length = 0;
  menuEdit(empty.document, "selectAll", 1, empty.document.activeElement);
  assert.equal(empty.selection.isCollapsed, true);
  assert.equal(empty.events.length, 0);
});

test("on macOS only Command+A selects all", () => {
  for (const [os, modifier, expected] of [["macos", "ctrlKey", 2], ["macos", "metaKey", 0], ["linux", "ctrlKey", 0]]) {
    const result = page([host("one")], os);
    const root = result.byId("h");
    root.focus();
    result.selection.collapse(root.firstChild, 2);
    keyboardDefault(result.document, root, { type: "keydown", key: "a", ctrlKey: false, metaKey: false, altKey: false, shiftKey: false, isComposing: false, [modifier]: true }, 1, null);
    assert.equal(result.selection.anchorOffset, expected, `${os} ${modifier}`);
  }
});

test("execCommand selects all without a user gesture", () => {
  const { document, selection, events } = marked(host("on|e"), [tree("p", {}, "after")]);
  assert.deepEqual([document.queryCommandSupported("SelectAll"), document.queryCommandEnabled("selectAll")], [true, true]);
  assert.equal(document.execCommand("selectAll"), true);
  assert.deepEqual(selected(selection), ["one", 0, "one", 3]);
  assert.deepEqual(events.map(event => [event.type, event.target.id]), [["selectstart", "h"]]);

  const field = page([tree("input", { id: "i", value: "abc" })]);
  field.byId("i").focus();
  field.byId("i").setSelectionRange(1, 1);
  assert.equal(field.document.execCommand("selectAll"), true);
  assert.deepEqual([field.byId("i").selectionStart, field.byId("i").selectionEnd], [0, 3]);

  const whole = page([tree("p", {}, "a"), tree("p", {}, "b")]);
  assert.equal(whole.document.execCommand("selectAll"), true);
  assert.deepEqual(selected(whole.selection), ["a", 0, "b", 1]);

  const empty = page([host()]);
  empty.byId("h").focus();
  assert.deepEqual([empty.document.queryCommandEnabled("selectAll"), empty.document.execCommand("selectAll")], [false, false]);

  const detached = whole.document.implementation.createHTMLDocument("");
  assert.deepEqual([detached.queryCommandSupported("selectAll"), detached.execCommand("selectAll")], [false, false]);
});

test("a pasted line ending reaches fields as Chromium's do", async () => {
  for (const [tag, value, entered] of [["textarea", "a\r\nb\rc\n", "a\nb\nc\n"], ["input", "\na\n\nb\r\n", " a  b"]]) {
    const result = page([tree(tag, { id: "f" })]);
    const field = result.byId("f");
    field.focus();
    result.events.length = 0;
    await result.paste(text(value));
    assert.equal(field.value, entered);
    assert.equal(field.selectionStart, entered.length);
    assert.deepEqual(result.events.filter(event => event.type !== "paste" && event.type !== "selectstart")
      .map(event => event.data), [value, entered]);
  }
  const { root, events } = await pasted(tree("div", { id: "h", contenteditable: "plaintext-only" }, "|"), text("a\r\nb"));
  assert.equal(root.textContent, "a\nb");
  assert.deepEqual(events.map(event => event.data), [undefined, "a\r\nb", "a\nb"]);
});

test("on macOS Control+A and Control+E go to the ends of a field's line", () => {
  const result = page([tree("textarea", { id: "f" })], "macos");
  const field = result.byId("f");
  field.value = "abc\ndefgh\nij";
  field.focus();
  const press = (key, shiftKey, start, end, direction = "none") => {
    field.setSelectionRange(start, end, direction);
    keyboardDefault(result.document, field, { type: "keydown", key, shiftKey, ctrlKey: true, metaKey: false, altKey: false, isComposing: false }, 1, null);
    return [field.selectionStart, field.selectionEnd, field.selectionDirection];
  };
  assert.deepEqual(press("a", false, 6, 6).slice(0, 2), [4, 4]);
  assert.deepEqual(press("e", false, 6, 6).slice(0, 2), [9, 9]);
  assert.deepEqual(press("a", false, 1, 11).slice(0, 2), [0, 0]);
  assert.deepEqual(press("e", false, 1, 11).slice(0, 2), [12, 12]);
  assert.deepEqual(press("A", true, 6, 6), [4, 6, "backward"]);
  assert.deepEqual(press("E", true, 6, 6), [6, 9, "forward"]);
  assert.deepEqual(press("A", true, 6, 8, "forward"), [4, 8, "forward"]);
  assert.deepEqual(press("E", true, 6, 8, "backward"), [6, 9, "backward"]);
});

test("native selection replacement edits the focused host once and honors beforeinput cancellation", () => {
  const { root, selection, events } = marked(host("one [two]"));
  root.addEventListener("beforeinput", e => e.preventDefault(), { once: true });
  replaceHostText(root, "three", 1);
  assert.equal(root.textContent, "one two");
  replaceHostText(root, "three", 2);
  assert.equal(root.textContent, "one three");
  assert.equal(selection.isCollapsed, true);
  assert.deepEqual(events.map(e => [e.type, e.inputType, e.isTrusted]),
    [["beforeinput", "insertText", true], ["beforeinput", "insertText", true], ["input", "insertText", true]]);
});
