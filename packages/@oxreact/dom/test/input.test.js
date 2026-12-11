// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import { bootstrapDocument, dispatchWindowState, Event, installInput } from "@oxreact/dom";
import { Journal } from "@oxreact/dom/journal";
import { nodeId } from "../dist/document.js";
import { hasTransientActivation } from "../dist/activation.js";

test("explicit click counts bypass timing and preserve trusted click details", () => {
  const document = bootstrapDocument(new Journal(), 1, 0, []);
  const root = document.appendChild(document.createElement("html"));
  const body = root.appendChild(document.createElement("body"));
  const button = body.appendChild(document.createElement("button"));
  const target = nodeId(button);
  const dispatch = installInput(document, { inputResult() {} });
  const events = [];
  for (const type of ["mousedown", "mouseup", "click", "dblclick"]) {
    button.addEventListener(type, event => events.push([type, event.detail, event.isTrusted]));
  }

  function click(time, x, downCount, upCount = downCount) {
    for (const [type, buttons, clickCount] of [
      ["pointerdown", 1, downCount], ["pointerup", 0, upCount],
    ]) {
      dispatch({ id: 1, type, target, related: 0, time: time + 1 - buttons, cancelable: true, fields: {
        pointerType: "mouse", pointerId: 1, button: 0, buttons, isPrimary: true, boundaryUpdate: false,
        x, y: 20, pressure: buttons * 0.5, samples: [], clickCount,
        ctrlKey: false, altKey: false, shiftKey: false, metaKey: false,
      } });
    }
  }

  click(10, 10, 1);
  click(842, 16, 2);
  click(900, 16, 1);
  click(1800, 16);
  click(1850, 16, null);
  click(2600, 16, 2, null);
  click(3400, 16, undefined, 2);
  click(3450, 16, 0);

  assert.deepEqual(events, [
    ["mousedown", 1, true], ["mouseup", 1, true], ["click", 1, true],
    ["mousedown", 2, true], ["mouseup", 2, true], ["click", 2, true], ["dblclick", 2, true],
    ["mousedown", 1, true], ["mouseup", 1, true], ["click", 1, true],
    ["mousedown", 1, true], ["mouseup", 1, true], ["click", 1, true],
    ["mousedown", 2, true], ["mouseup", 2, true], ["click", 2, true], ["dblclick", 2, true],
    ["mousedown", 2, true], ["mouseup", 2, true], ["click", 2, true], ["dblclick", 2, true],
    ["mousedown", 1, true], ["mouseup", 2, true], ["click", 2, true], ["dblclick", 2, true],
    ["mousedown", 0, true], ["mouseup", 0, true], ["click", 0, true],
  ]);
});

function pointerScene(os) {
  const document = bootstrapDocument(new Journal(), 1, 0, []);
  const root = document.appendChild(document.createElement("html"));
  const body = root.appendChild(document.createElement("body"));
  const list = body.appendChild(document.createElement("ul"));
  const first = list.appendChild(document.createElement("li"));
  const second = list.appendChild(document.createElement("li"));
  const dispatch = installInput(document, { os, inputResult() {} });
  const events = [];
  for (const type of ["pointerdown", "mousedown", "pointerup", "mouseup", "click", "auxclick", "contextmenu"]) {
    body.addEventListener(type, event => events.push([type, event.target.localName, event.button, event.buttons, event.detail,
      event.constructor.name]));
  }
  let time = 0;
  const send = (type, target, button, buttons, clickCount = undefined, modifiers = {}) => dispatch({
    id: 1, type, target: nodeId(target), related: 0, time: time += 10, cancelable: true, fields: {
      pointerType: "mouse", pointerId: 1, button, buttons, isPrimary: true, boundaryUpdate: false, x: 5, y: 5,
      pressure: buttons === 0 ? 0 : 0.5, samples: [], clickCount, ctrlKey: false, altKey: false, shiftKey: false, metaKey: false, ...modifiers,
    },
  });
  return { body, first, second, events, send };
}

test("a right click fires contextmenu on press except on Windows, and auxclick on release", () => {
  const linux = pointerScene("linux");
  linux.send("pointerdown", linux.first, 2, 2);
  linux.send("pointerup", linux.first, 2, 0);
  assert.deepEqual(linux.events, [
    ["pointerdown", "li", 2, 2, 0, "PointerEvent"], ["mousedown", "li", 2, 2, 1, "MouseEvent"],
    ["contextmenu", "li", 2, 2, 0, "PointerEvent"],
    ["pointerup", "li", 2, 0, 0, "PointerEvent"], ["mouseup", "li", 2, 0, 1, "MouseEvent"],
    ["auxclick", "li", 2, 0, 1, "PointerEvent"],
  ]);

  const windows = pointerScene("windows");
  windows.body.addEventListener("pointerdown", event => event.preventDefault(), { once: true });
  windows.send("pointerdown", windows.first, 2, 2);
  windows.send("pointerup", windows.first, 2, 0);
  assert.deepEqual(windows.events.map(([type]) => type), ["pointerdown", "pointerup", "auxclick", "contextmenu"],
    "a canceled pointerdown suppresses the mouse events but not auxclick or contextmenu");
});

test("macOS Control-click opens a context menu on press without a click on release", () => {
  const mac = pointerScene("macos");
  mac.send("pointerdown", mac.first, 0, 1, undefined, { ctrlKey: true });
  mac.send("pointerup", mac.first, 0, 0);
  assert.deepEqual(mac.events, [
    ["pointerdown", "li", 0, 1, 0, "PointerEvent"], ["mousedown", "li", 0, 1, 1, "MouseEvent"],
    ["contextmenu", "li", 0, 1, 0, "PointerEvent"],
    ["pointerup", "li", 0, 0, 0, "PointerEvent"], ["mouseup", "li", 0, 0, 1, "MouseEvent"],
  ]);
  for (const os of ["linux", "windows"]) {
    const scene = pointerScene(os);
    scene.send("pointerdown", scene.first, 0, 1, undefined, { ctrlKey: true });
    scene.send("pointerup", scene.first, 0, 0, undefined, { ctrlKey: true });
    assert.deepEqual(scene.events.map(([type]) => type), ["pointerdown", "mousedown", "pointerup", "mouseup", "click"]);
  }
});

test("auxclick fires for other non-primary buttons at the common ancestor and counts repeats", () => {
  const { first, second, events, send } = pointerScene("linux");
  send("pointerdown", first, 1, 4);
  send("pointerup", second, 1, 0);
  send("pointerdown", second, 1, 4);
  send("pointerup", second, 1, 0);
  send("pointerdown", second, 1, 4);
  send("pointerup", second, 1, 0);
  assert.deepEqual(events.filter(([type]) => type === "auxclick" || type === "click"), [
    ["auxclick", "ul", 1, 0, 1, "PointerEvent"], ["auxclick", "li", 1, 0, 1, "PointerEvent"], ["auxclick", "li", 1, 0, 2, "PointerEvent"],
  ]);
  assert.equal(events.some(([type]) => type === "contextmenu"), false);
});

test("keyCode follows Chromium's virtual-key codes for each key value and position", () => {
  const document = bootstrapDocument(new Journal(), 1, 0, []);
  document.appendChild(document.createElement("html")).appendChild(document.createElement("body"));
  const dispatch = installInput(document, { inputResult() {} });
  const seen = [];
  document.addEventListener("keydown", event => seen.push([event.keyCode, event.which, event.getModifierState("CapsLock")]));
  const cases = [
    ["F1", "F1", 112], ["F12", "F12", 123], ["F24", "F24", 135], ["Insert", "Insert", 45], ["CapsLock", "CapsLock", 20],
    ["NumLock", "NumLock", 144], ["ScrollLock", "ScrollLock", 145], ["Pause", "Pause", 19], ["PrintScreen", "PrintScreen", 44],
    ["ContextMenu", "ContextMenu", 93], ["AudioVolumeUp", "AudioVolumeUp", 175], ["MediaPlayPause", "MediaPlayPause", 179],
    [";", "Semicolon", 186], ["=", "Equal", 187], [",", "Comma", 188], ["-", "Minus", 189], [".", "Period", 190],
    ["/", "Slash", 191], ["`", "Backquote", 192], ["[", "BracketLeft", 219], ["\\", "Backslash", 220], ["]", "BracketRight", 221],
    ["'", "Quote", 222], ["<", "IntlBackslash", 226], ["!", "Digit1", 49], ["a", "KeyQ", 65], ["Z", "KeyZ", 90], ["é", "Digit2", 50],
    ["Dead", "Quote", 222], ["1", "Numpad1", 97], ["End", "Numpad1", 35], ["+", "NumpadAdd", 107], ["Enter", "NumpadEnter", 13],
    ["*", "NumpadMultiply", 106], [" ", "Space", 32], ["Unidentified", "Unidentified", 0],
  ];
  for (const [key, code] of cases) {
    dispatch({ id: 1, type: "keydown", target: 0, related: 0, time: 1, cancelable: true, fields: {
      key, code, location: 0, repeat: false, isComposing: false, ctrlKey: false, altKey: false, shiftKey: false, metaKey: false,
    } });
  }
  assert.deepEqual(seen, cases.map(([, , keyCode]) => [keyCode, keyCode, false]));
});

function keyScene(os) {
  const document = bootstrapDocument(new Journal(), 1, 0, []);
  const body = document.appendChild(document.createElement("html")).appendChild(document.createElement("body"));
  const input = body.appendChild(document.createElement("input"));
  input.focus();
  const dispatch = installInput(document, { os, inputResult() {} });
  const send = (key, code, modifiers = {}, type = "keydown") => dispatch({
    id: 1, type, target: nodeId(input), related: 0, time: 1, cancelable: true, fields: {
      key, code, location: 0, repeat: false, isComposing: false, ctrlKey: false, altKey: false, shiftKey: false, metaKey: false, ...modifiers,
    },
  });
  return { document, input, send };
}

test("right Meta uses the native Chromium keyCode on macOS and Windows", () => {
  for (const [os, rightCode] of [["macos", 93], ["windows", 92]]) {
    const { input, send } = keyScene(os);
    const codes = [];
    input.addEventListener("keydown", event => codes.push(event.keyCode));
    send("Meta", "MetaLeft", { metaKey: true });
    send("Meta", "MetaRight", { metaKey: true });
    assert.deepEqual(codes, [91, rightCode]);
  }
});

test("macOS Option and Windows AltGr type the resolved character without inserting shortcut keys", () => {
  for (const os of ["macos", "windows"]) {
    const { input, send } = keyScene(os);
    const events = [];
    for (const type of ["keypress", "beforeinput", "input"]) {
      input.addEventListener(type, event => events.push([type, event.key ?? event.data]));
    }
    const altGraph = { altKey: true, ctrlKey: true };
    if (os === "windows") {
      send("s", "KeyS", altGraph);
      send("AltGraph", "AltRight");
    }
    send("€", "Digit2", os === "macos" ? { altKey: true } : altGraph);
    if (os === "windows") {
      send("AltGraph", "AltRight", {}, "keyup");
    }
    send("s", "KeyS", { ctrlKey: true });
    send("s", "KeyS", { metaKey: true });
    send("q", "KeyQ", { altKey: true, metaKey: true });
    assert.equal(input.value, "€");
    assert.deepEqual(events, [["keypress", "€"], ["beforeinput", "€"], ["input", "€"]]);
  }
  // Winit resolves Windows hardware AltGr text with Ctrl and Alt filtered out.
  const { input, send } = keyScene("windows");
  send("@", "KeyQ");
  assert.equal(input.value, "@");
});

test("Windows AltGr does not survive losing window focus without a keyup", () => {
  const { document, input, send } = keyScene("windows");
  const presses = [];
  input.addEventListener("keypress", event => presses.push(event.key));
  const ctrlAlt = { ctrlKey: true, altKey: true };

  send("AltGraph", "AltRight");
  send("€", "Digit2", ctrlAlt);
  dispatchWindowState(document, false, true);
  dispatchWindowState(document, true, true);
  send("s", "KeyS", ctrlAlt);
  assert.equal(input.value, "€");
  assert.deepEqual(presses, ["€"]);

  send("AltGraph", "AltRight");
  send("@", "KeyQ", ctrlAlt);
  assert.equal(input.value, "€@");
  assert.deepEqual(presses, ["€", "@"]);
});

test("host input checkpoints microtasks after each listener that runs with no other script on the stack", () => {
  const document = bootstrapDocument(new Journal(), 1, 0, []);
  const body = document.appendChild(document.createElement("html")).appendChild(document.createElement("body"));
  const button = body.appendChild(document.createElement("button"));
  const probe = body.appendChild(document.createElement("i"));
  const order = [];
  const microtasks = [];
  const later = name => microtasks.push(() => order.push(`${name} microtask`));
  const microtaskCheckpoint = () => {
    order.push("checkpoint");
    for (let task = microtasks.shift(); task !== undefined; task = microtasks.shift()) task();
  };
  const dispatch = installInput(document, { inputResult() {}, microtaskCheckpoint });
  button.addEventListener("click", () => {
    order.push("button");
    later("button");
    probe.dispatchEvent(new Event("nested"));
  });
  probe.addEventListener("nested", () => { order.push("nested"); later("nested"); });
  body.addEventListener("click", () => { order.push("body"); later("body"); });
  for (const [type, buttons] of [["pointerdown", 1], ["pointerup", 0]]) {
    dispatch({ id: 1, type, target: nodeId(button), related: 0, time: 10 + buttons, cancelable: true, fields: {
      pointerType: "mouse", pointerId: 1, button: 0, buttons, isPrimary: true, boundaryUpdate: false, x: 5, y: 5,
      pressure: buttons * 0.5, samples: [], clickCount: undefined, ctrlKey: false, altKey: false, shiftKey: false, metaKey: false,
    } });
  }
  assert.deepEqual(order, [
    "button", "nested", "checkpoint", "button microtask", "nested microtask",
    "body", "checkpoint", "body microtask",
  ]);

  order.length = 0;
  button.click();
  assert.deepEqual(order, ["button", "nested", "body"], "a dispatch from script never checkpoints");
});

test("menu editing uses focused control defaults without emitting keyboard events", async () => {
  const { menuEdit } = await import("../dist/document.js");
  const document = bootstrapDocument(new Journal(), 1, 0, []);
  const body = document.appendChild(document.createElement("html")).appendChild(document.createElement("body"));
  const editor = body.appendChild(document.createElement("textarea"));
  editor.value = "drawing";
  editor.focus();
  const keys = [];
  editor.addEventListener("keydown", event => keys.push(event.key));
  menuEdit(document, "selectAll", 1);
  assert.deepEqual([editor.selectionStart, editor.selectionEnd], [0, 7]);
  const dispatch = installInput(document, {inputResult() {}});
  dispatch({id: 1, target: 0, related: 0, time: 2, cancelable: true, type: "keydown",
    fields: {key: "a", code: "KeyA", location: 0, repeat: false, isComposing: false,
      ctrlKey: false, altKey: false, shiftKey: false, metaKey: false}});
  assert.equal(editor.value, "a");
  menuEdit(document, "undo", 3);
  assert.equal(editor.value, "drawing");
  menuEdit(document, "redo", 4);
  assert.equal(editor.value, "a");
  assert.deepEqual(keys, ["a"]);
});

test("canceling mousedown on marked text prevents its host from taking focus", () => {
  const { body, first, second, send } = pointerScene("linux");
  body.contentEditable = "true";
  const button = second.appendChild(body.ownerDocument.createElement("button"));
  button.focus();
  first.addEventListener("mousedown", event => event.preventDefault(), { once: true });
  send("pointerdown", first, 0, 1);
  send("pointerup", first, 0, 0);
  assert.equal(body.ownerDocument.activeElement, button);
  send("pointerdown", first, 0, 1);
  assert.equal(body.ownerDocument.activeElement, body);
});

test("dragImage reports through the drag element's owning document host", () => {
  const parentDoc = bootstrapDocument(new Journal(), 1, 0, []);
  const parentBody = parentDoc.appendChild(parentDoc.createElement("html")).appendChild(parentDoc.createElement("body"));
  const source = parentBody.appendChild(parentDoc.createElement("div"));
  source.setAttribute("draggable", "true");

  const childDoc = bootstrapDocument(new Journal(), 1, 0, []);
  const childBody = childDoc.appendChild(childDoc.createElement("html")).appendChild(childDoc.createElement("body"));
  const childBadge = childBody.appendChild(childDoc.createElement("div"));

  const parentCalls = [];
  const parentMoves = [];
  const childCalls = [];
  installInput(childDoc, {
    inputResult() {},
    dragImage(...args) { childCalls.push(args); },
  });
  const dispatchParent = installInput(parentDoc, {
    inputResult() {},
    dragImage(...args) { parentCalls.push(args); },
    dragImageMove(...args) { parentMoves.push(args); },
  });

  source.addEventListener("dragstart", event => {
    event.dataTransfer.setDragImage(childBadge, 6, 8);
  });

  const base = {
    related: 0, cancelable: true,
    altKey: false, ctrlKey: false, metaKey: false, shiftKey: false,
    pointerId: 1, pointerType: "mouse", isPrimary: true, pressure: 0.5,
    samples: [], boundaryUpdate: false,
  };
  dispatchParent({
    ...base, id: 1, target: nodeId(source), time: 1, type: "pointerdown",
    fields: { ...base, x: 10, y: 10, screenX: 10, screenY: 10, button: 0, buttons: 1 },
  });
  dispatchParent({
    ...base, id: 2, target: nodeId(source), time: 2, type: "pointermove",
    fields: { ...base, x: 30, y: 25, screenX: 30, screenY: 25, button: -1, buttons: 1 },
  });
  assert.deepEqual(childCalls, [[nodeId(childBadge), 6, 8, 30, 25]]);
  assert.deepEqual(parentCalls, []);
  assert.deepEqual(parentMoves, [[30, 25]]);

  dispatchParent({
    ...base, id: 3, target: nodeId(source), time: 3, type: "pointerup",
    fields: { ...base, x: 30, y: 25, screenX: 30, screenY: 25, button: 0, buttons: 0 },
  });
  assert.deepEqual(parentCalls, [[0, 0, 0, 0, 0]]);
});

test("native accessibility focuses and activates the addressed control once", () => {
  const document = bootstrapDocument(new Journal(), 1, 0, []);
  const html = document.appendChild(document.createElement("html"));
  const body = html.appendChild(document.createElement("body"));
  const check = body.appendChild(document.createElement("input"));
  check.type = "checkbox";
  const events = [];
  for (const type of ["focus", "pointerdown", "mousedown", "pointerup", "mouseup", "click", "input", "change"]) {
    check.addEventListener(type, e => events.push([e.type, e.isTrusted]));
  }
  const { performAccessibility } = installInput(document, { inputResult() {} });
  performAccessibility(nodeId(check), "click", 1);
  assert.equal(document.activeElement, check);
  assert.equal(check.checked, true);
  assert.deepEqual(events, ["focus", "pointerdown", "mousedown", "pointerup", "mouseup", "click", "input", "change"]
    .map(type => [type, true]));
  check.addEventListener("pointerdown", e => e.preventDefault());
  check.addEventListener("click", e => e.preventDefault());
  events.length = 0;
  performAccessibility(nodeId(check), "click", 2);
  assert.equal(check.checked, true);
  assert.deepEqual(events.map(([type]) => type), ["pointerdown", "pointerup", "click"]);
  const oldId = nodeId(check);
  check.remove();
  events.length = 0;
  performAccessibility(oldId, "click", 3);
  assert.deepEqual(events, []);
});

test("native focus runs focus steps before granting activation and rechecks a click target", () => {
  const document = bootstrapDocument(new Journal(), 1, 0, []);
  const html = document.appendChild(document.createElement("html"));
  const body = html.appendChild(document.createElement("body"));
  const button = body.appendChild(document.createElement("button"));
  const events = [];
  const { performAccessibility } = installInput(document, { inputResult() {} });
  button.addEventListener("focus", e => events.push([e.type, e.isTrusted, hasTransientActivation(document)]));
  button.addEventListener("blur", e => events.push([e.type, e.isTrusted, hasTransientActivation(document)]));
  button.addEventListener("click", () => events.push("click"));
  assert.equal(performAccessibility(nodeId(button), "focus", 1), true);
  assert.equal(document.activeElement, button);
  assert.equal(hasTransientActivation(document), true);
  performAccessibility(nodeId(button), "blur", 2);
  assert.notEqual(document.activeElement, button);
  button.disabled = true;
  performAccessibility(nodeId(button), "click", 3);
  button.disabled = false;
  button.addEventListener("focus", () => button.remove(), { once: true });
  performAccessibility(nodeId(button), "click", 4);
  assert.deepEqual(events, [["focus", true, false], ["blur", true, true], ["focus", true, true]]);
  const removed = body.appendChild(document.createElement("button"));
  removed.addEventListener("focus", () => removed.remove(), { once: true });
  assert.equal(performAccessibility(nodeId(removed), "focus", 5), false);
});

test("accessible whole-value writes and selection edits follow separate native event paths", () => {
  // Pinned Chromium 159, AXNodeObject::OnNativeSetValueAction. Its Linux text
  // field lacks AT-SPI EditableText. Compare the whole-field setter with Blink.
  const document = bootstrapDocument(new Journal(), 1, 0, []);
  const body = document.appendChild(document.createElement("html")).appendChild(document.createElement("body"));
  const field = body.appendChild(document.createElement("textarea"));
  const dispatch = installInput(document, { inputResult() {} }).performAccessibility;
  const apply = (action, data) => dispatch(nodeId(field), action, 2, data);
  const events = [];
  for (const type of ["beforeinput", "input", "change"]) {
    field.addEventListener(type, e => events.push([e.type, e.isTrusted, e.cancelable]));
  }
  const prototype = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(field), "value");
  Object.defineProperty(field, "value", { get: prototype.get, set() { assert.fail("hit the app value tracker"); } });
  apply("setValue", "A😀\r\nB");
  assert.equal(field.value, "A😀\nB");
  assert.equal(field.selectionStart, 5);
  apply("setValue", field.value);
  assert.deepEqual(events.splice(0), [["input", true, false], ["change", true, false]]);
  field.focus();
  field.setSelectionRange(1, 3, "backward");
  field.addEventListener("beforeinput", e => e.preventDefault(), { once: true });
  apply("replaceSelectedText", "X");
  assert.equal(field.value, "A😀\nB");
  apply("replaceSelectedText", "X");
  assert.equal(field.value, "AX\nB");
  assert.equal(field.selectionStart, 2);
  assert.deepEqual(events.splice(0), [["beforeinput", true, true], ["beforeinput", true, true], ["input", true, false]]);
  field.readOnly = true;
  apply("setValue", "ignored");
  apply("replaceSelectedText", "ignored");
  assert.equal(events.length, 0);
});

test("native field selection exposes UTF-16 endpoints at focus and queues trusted selection events", async () => {
  // Chromium 159 AT-SPI reference in tests/a11y/platform/linux.py.
  const document = bootstrapDocument(new Journal(), 1, 0, []);
  const body = document.appendChild(document.createElement("html")).appendChild(document.createElement("body"));
  const apply = installInput(document, { inputResult() {} }).performAccessibility;
  const drain = () => new Promise(resolve => setTimeout(resolve, 10));
  for (const tag of ["input", "textarea"]) {
    const field = body.appendChild(document.createElement(tag));
    field.readOnly = true;
    field.value = tag === "input" ? "A😀e\u0301 BC" : "A😀e\u0301\nBC";
    const value = field.value;
    const select = offsets => apply(nodeId(field), "setTextSelection", 7, offsets);
    await drain();
    const trace = [];
    for (const event of ["focus", "selectionchange", "select", "selectstart", "beforeinput", "input", "change"]) {
      field.addEventListener(event, e => trace.push([e.type, e.isTrusted, field.selectionStart, field.selectionEnd, field.selectionDirection]));
    }
    assert.equal(select([1, 6]), true);
    await drain();
    assert.deepEqual(trace.splice(0), ["focus", "selectionchange", "select"].map(type => [type, true, 1, 6, "forward"]));
    for (const [offsets, start, end, direction] of [[[6, 1], 1, 6, "backward"], [[3, 3], 3, 3, "forward"]]) {
      assert.equal(select(offsets), true);
      await drain();
      assert.deepEqual(trace.splice(0), ["selectionchange", "select"].map(type => [type, true, start, end, direction]));
    }
    select([3, 3]);
    for (const invalid of [null, [], [9, 1], [-1, 2], [0, 1.5]]) select(invalid);
    field.disabled = true;
    select([0, 2]);
    field.remove();
    select([0, 1]);
    await drain();
    assert.deepEqual(trace, []);
    assert.equal(field.value, value);
    assert.deepEqual([field.selectionStart, field.selectionEnd], [3, 3]);
  }
});

test("an assistive selection respects a focus listener that moves the range or removes the field", () => {
  const document = bootstrapDocument(new Journal(), 1, 0, []);
  const body = document.appendChild(document.createElement("html")).appendChild(document.createElement("body"));
  const apply = installInput(document, { inputResult() {} }).performAccessibility;
  const field = body.appendChild(document.createElement("input"));
  field.value = "abc";
  field.onfocus = () => field.setSelectionRange(2, 2);
  assert.equal(apply(nodeId(field), "setTextSelection", 7, [0, 1]), true);
  assert.deepEqual([field.selectionStart, field.selectionEnd], [2, 2]);
  field.blur();
  field.onfocus = () => field.remove();
  assert.equal(apply(nodeId(field), "setTextSelection", 8, [1, 0]), false);
});

test("assistive step actions use native numeric limits and direct ARIA keys to the slider", () => {
  // Blink AXNodeObject::AlterSliderOrSpinButtonValue and RangeInputType::CreateStepRange.
  const document = bootstrapDocument(new Journal(), 1, 0, []);
  const body = document.appendChild(document.createElement("html")).appendChild(document.createElement("body"));
  const input = body.appendChild(document.createElement("input"));
  const apply = installInput(document, { inputResult() {} }).performAccessibility;
  input.type = "range";
  input.min = "-0.2"; input.max = "0.35"; input.step = "0.1"; input.value = "0";
  const events = [];
  input.addEventListener("input", e => events.push([e.type, input.value, e.isTrusted]));
  apply(nodeId(input), "setValue", 1, 0.08);
  apply(nodeId(input), "increment", 2);
  apply(nodeId(input), "increment", 3);
  apply(nodeId(input), "increment", 4);
  apply(nodeId(input), "decrement", 5);
  assert.deepEqual(events, ["0.1", "0.2", "0.3", "0.2"].map(value => ["input", value, true]));
  input.type = "number"; input.value = "0.12";
  apply(nodeId(input), "decrement", 6);
  assert.equal(input.value, "0.1");
  const slider = body.appendChild(document.createElement("div"));
  slider.setAttribute("role", "slider");
  slider.setAttribute("dir", "rtl");
  const keys = [];
  for (const type of ["keydown", "keyup"]) slider.addEventListener(type, e => {
    keys.push([e.type, e.key, e.isTrusted]); e.preventDefault();
  });
  apply(nodeId(slider), "increment", 7);
  slider.setAttribute("aria-orientation", "vertical");
  apply(nodeId(slider), "decrement", 8);
  assert.deepEqual(keys, [["keydown", "ArrowLeft", true], ["keyup", "ArrowLeft", true],
    ["keydown", "ArrowDown", true], ["keyup", "ArrowDown", true]]);
  assert.equal(slider.hasAttribute("aria-valuenow"), false);
});

test("native expand and collapse use Chromium's treeitem keys or a cancelable disclosure click", () => {
  // Chromium 159 AXObject::RequestExpandAction / RequestCollapseAction and
  // ui::SupportsArrowKeysForExpandCollapse (treeitem only).
  const document = bootstrapDocument(new Journal(), 1, 0, []);
  const body = document.appendChild(document.createElement("html")).appendChild(document.createElement("body"));
  const details = body.appendChild(document.createElement("details"));
  const summary = details.appendChild(document.createElement("summary"));
  const apply = installInput(document, { inputResult() {} }).performAccessibility;
  let clicks = 0;
  summary.addEventListener("click", () => ++clicks);
  summary.addEventListener("click", e => e.preventDefault(), { once: true });
  apply(nodeId(summary), "expand", 1);
  assert.equal(details.hasAttribute("open"), false);
  apply(nodeId(summary), "expand", 2);
  apply(nodeId(summary), "expand", 3);
  assert.equal(details.hasAttribute("open"), true);
  apply(nodeId(summary), "collapse", 4);
  assert.equal(details.hasAttribute("open"), false);
  assert.equal(clicks, 3);
  const item = body.appendChild(document.createElement("div"));
  item.setAttribute("role", "treeitem");
  item.setAttribute("aria-expanded", "false");
  const keys = [];
  item.addEventListener("keydown", e => {
    keys.push(e.key);
    item.setAttribute("aria-expanded", String(e.key === "ArrowRight"));
  });
  apply(nodeId(item), "expand", 5);
  apply(nodeId(item), "collapse", 6);
  assert.deepEqual(keys, ["ArrowRight", "ArrowLeft"]);
});

test("native popover expansion follows the live target and its cancelable click", () => {
  const document = bootstrapDocument(new Journal(), 1, 0, []);
  const body = document.appendChild(document.createElement("html")).appendChild(document.createElement("body"));
  const button = body.appendChild(document.createElement("button"));
  const panel = body.appendChild(document.createElement("div"));
  panel.setAttribute("id", "panel");
  panel.setAttribute("popover", "");
  button.setAttribute("popovertarget", "panel");
  const apply = installInput(document, { inputResult() {} }).performAccessibility;
  const invoke = action => apply(nodeId(button), action, 1);
  let clicks = 0;
  const transitions = [];
  panel.addEventListener("beforetoggle", event => transitions.push(event.newState));
  button.addEventListener("click", () => ++clicks);
  button.addEventListener("click", event => event.preventDefault(), { once: true });
  invoke("expand");
  assert.deepEqual(transitions, []);
  invoke("expand");
  invoke("expand");
  assert.deepEqual(transitions, ["open"]);
  button.setAttribute("popovertargetaction", "show");
  invoke("collapse");
  button.setAttribute("popovertargetaction", "hide");
  invoke("collapse");
  assert.deepEqual(transitions, ["open", "closed"]);
  assert.equal(clicks, 3);
});

test("the native context menu targets its node with a cancelable nonlocated pointer event", () => {
  // Chromium 159.0.8154.6 Shift+F10 trace; AXObject::OnNativeShowContextMenuAction
  // invokes the same ShowNonLocatedContextMenu with the target override.
  const document = bootstrapDocument(new Journal(), 1, 0, []);
  const button = document.appendChild(document.createElement("html")).appendChild(document.createElement("button"));
  const events = [];
  for (const type of ["keydown", "click", "contextmenu", "keyup"]) button.addEventListener(type, e => {
    e.preventDefault();
    events.push([e.type, e.button, e.buttons, e.pointerId, e.pointerType, e.isPrimary, e.isTrusted, e.defaultPrevented]);
  });
  installInput(document, { inputResult() {} }).performAccessibility(nodeId(button), "showContextMenu", 1);
  assert.deepEqual(events, [["contextmenu", -1, 0, 1, "mouse", false, true, true]]);
});

test("accessibility activation rechecks inherited aria-disabled", () => {
  const document = bootstrapDocument(new Journal(), 1, 0, []);
  const group = document.appendChild(document.createElement("div"));
  const button = group.appendChild(document.createElement("button"));
  const dispatch = installInput(document, { inputResult() {} }).performAccessibility;
  let clicks = 0;
  button.onclick = () => clicks++;
  group.setAttribute("aria-disabled", "true");
  dispatch(nodeId(button), "click", 1);
  assert.equal(clicks, 0);
  button.setAttribute("aria-disabled", "false");
  dispatch(nodeId(button), "click", 2);
  assert.equal(clicks, 1);
  group.removeAttribute("aria-disabled");
  button.removeAttribute("aria-disabled");
  button.addEventListener("pointerdown", () => group.setAttribute("aria-disabled", "true"));
  dispatch(nodeId(button), "click", 3);
  assert.equal(clicks, 1);
});
