// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import { createDocument, DragController, DragEvent, dragSource, installDOM } from "@strange-quark/dom";
import { DataTransfer } from "../dist/clipboard.js";
import { Journal, RECORD_BYTES } from "@strange-quark/dom/journal";

function setup() {
  const global = {};
  const journal = new Journal(buffer => new DataView(buffer).getUint32(0, true) / RECORD_BYTES);
  const doc = createDocument(journal);
  installDOM(global, doc, { url: "https://app.test/index.html" });
  const root = doc.appendChild(doc.createElement("html"));
  root.append(doc.createElement("head"), doc.createElement("body"));
  const images = [];
  const tasks = [];
  const controller = new DragController(doc, {
    postTask: callback => tasks.push(callback),
    dragImage: (element, x, y) => images.push(element === null ? null : [element.id, x, y]),
  });
  return { doc, controller, images, tasks };
}

// Two tabs, as an editor's tab bar reorders them.
function tabs(doc, log, { accept = true } = {}) {
  const bar = doc.body.appendChild(doc.createElement("div"));
  const [a, b] = ["a", "b"].map(id => {
    const tab = bar.appendChild(doc.createElement("div"));
    tab.id = id;
    tab.setAttribute("draggable", "true");
    return tab;
  });
  for (const type of ["dragstart", "drag", "dragenter", "dragleave", "dragover", "drop", "dragend"]) {
    bar.addEventListener(type, event => {
      assert.ok(event instanceof DragEvent);
      const transfer = event.dataTransfer;
      log.push([type, event.target.id, transfer.getData("text/plain"), transfer.types.join(","), transfer.dropEffect]);
      if (type === "dragstart") {
        transfer.setData("text/plain", event.target.id);
        transfer.effectAllowed = "move";
      }
      if (accept && (type === "dragover" || type === "drop")) event.preventDefault();
    });
  }
  return { a, b };
}

const at = (x, y) => ({ clientX: x, clientY: y });

test("a draggable tab drags onto another and drops with the negotiated effect", () => {
  const { doc, controller, images } = setup();
  const log = [];
  const { a, b } = tabs(doc, log);
  let cancelled = 0;
  controller.arm(a, 10, 10, 1);
  assert.equal(controller.move(a, at(12, 11), 1, () => cancelled++), false, "under the threshold the move is the page's");
  assert.equal(controller.move(a, at(15, 10), 1, () => cancelled++), true);
  assert.equal(cancelled, 1, "the pointer is cancelled once the drag starts");
  assert.ok(controller.dragging);
  assert.deepEqual(images, [["a", 0, 0]]);
  controller.move(b, at(60, 10), 1, () => {});
  assert.equal(controller.release(at(60, 10)), true);
  assert.deepEqual(log, [
    ["dragstart", "a", "", "", "none"],
    ["drag", "a", "", "text/plain", "none"],
    ["dragenter", "a", "", "text/plain", "move"],
    ["dragover", "a", "", "text/plain", "move"],
    ["drag", "a", "", "text/plain", "move"],
    ["dragenter", "b", "", "text/plain", "move"],
    ["dragleave", "a", "", "text/plain", "move"],
    ["dragover", "b", "", "text/plain", "move"],
    ["drop", "b", "a", "text/plain", "move"],
    ["dragend", "a", "", "text/plain", "move"],
  ]);
  assert.ok(!controller.dragging);
  assert.deepEqual(images.at(-1), null);
});

test("an unaccepted target drops nothing; Escape and a cancelled dragstart end cleanly", () => {
  const { doc, controller } = setup();
  const log = [];
  const { a, b } = tabs(doc, log, { accept: false });
  controller.arm(a, 0, 0, 1);
  controller.move(b, at(10, 0), 1, () => {});
  controller.release(at(10, 0));
  assert.deepEqual(log.slice(-2).map(entry => entry.slice(0, 2)), [["dragleave", "b"], ["dragend", "a"]]);
  assert.equal(log.at(-1)[4], "none");

  log.length = 0;
  controller.arm(a, 0, 0, 1);
  controller.move(b, at(10, 0), 1, () => {});
  assert.equal(controller.cancel(), true);
  assert.deepEqual(log.slice(-2).map(entry => entry.slice(0, 2)), [["dragleave", "b"], ["dragend", "a"]]);

  log.length = 0;
  a.addEventListener("dragstart", event => event.preventDefault());
  controller.arm(a, 0, 0, 1);
  assert.equal(controller.move(b, at(10, 0), 1, () => assert.fail("not cancelled")), false);
  assert.ok(!controller.dragging);
  assert.deepEqual(log.map(entry => entry[0]), ["dragstart"]);
});

test("drag sources follow draggable, links, images and form controls", () => {
  const { doc } = setup();
  const link = doc.body.appendChild(doc.createElement("a"));
  link.setAttribute("href", "/docs");
  const inner = link.appendChild(doc.createElement("span"));
  const image = doc.body.appendChild(doc.createElement("img"));
  const off = doc.body.appendChild(doc.createElement("img"));
  off.setAttribute("draggable", "false");
  const plain = doc.body.appendChild(doc.createElement("div"));
  const input = doc.body.appendChild(doc.createElement("input"));
  input.setAttribute("draggable", "true");
  assert.equal(dragSource(inner), link);
  assert.equal(dragSource(image), image);
  assert.equal(dragSource(off), null);
  assert.equal(dragSource(plain), null);
  assert.equal(dragSource(input), input);
});

test("DataTransfer outside a drag keeps its clipboard behaviour", () => {
  const transfer = new DataTransfer();
  transfer.effectAllowed = "move";
  assert.equal(transfer.effectAllowed, "none", "only dragstart may set effectAllowed");
  transfer.dropEffect = "copy";
  assert.equal(transfer.dropEffect, "copy");
  transfer.dropEffect = "bogus";
  assert.equal(transfer.dropEffect, "copy");
  transfer.setData("text", "hi");
  assert.equal(transfer.getData("text/plain"), "hi");
});

test("pointer input drives a drag: pointercancel, no mouseup or click, and Escape cancels", async () => {
  const { bootstrapDocument, installInput } = await import("@strange-quark/dom");
  const { Journal } = await import("@strange-quark/dom/journal");
  const { nodeId } = await import("../dist/document.js");
  const document = bootstrapDocument(new Journal(), 1, 0, []);
  const root = document.appendChild(document.createElement("html"));
  const body = root.appendChild(document.createElement("body"));
  const a = body.appendChild(document.createElement("div"));
  const b = body.appendChild(document.createElement("div"));
  a.setAttribute("draggable", "true");
  const tasks = [];
  const dispatch = installInput(document, { inputResult() {}, postTask: callback => tasks.push(callback) });
  const seen = [];
  for (const type of ["pointerdown", "pointercancel", "mousedown", "mousemove", "mouseup", "click", "dragstart", "dragenter", "dragleave", "dragover", "drop", "dragend"]) {
    body.addEventListener(type, event => seen.push(`${type}:${event.target === a ? "a" : event.target === b ? "b" : "?"}`));
  }
  b.addEventListener("dragover", event => event.preventDefault());
  b.addEventListener("drop", event => event.preventDefault());
  let time = 0;
  const pointer = (type, target, x, buttons) => dispatch({
    id: 1, type, target: nodeId(target), related: 0, time: time += 5, cancelable: true, fields: {
      pointerType: "mouse", pointerId: 1, button: type === "pointermove" ? -1 : 0, buttons, isPrimary: true,
      boundaryUpdate: false, x, y: 10, pressure: buttons ? 0.5 : 0, samples: [], clickCount: null,
      ctrlKey: false, altKey: false, shiftKey: false, metaKey: false,
    },
  });
  pointer("pointerdown", a, 10, 1);
  pointer("pointermove", a, 12, 1);
  pointer("pointermove", b, 40, 1);
  pointer("pointermove", b, 41, 1);
  pointer("pointerup", b, 41, 0);
  assert.deepEqual(seen, [
    "pointerdown:a", "mousedown:a", "mousemove:a",
    "dragstart:a", "pointercancel:a", "dragenter:b", "dragover:b",
    "dragover:b", "drop:b", "dragend:a",
  ]);

  seen.length = 0;
  pointer("pointerdown", a, 10, 1);
  pointer("pointermove", b, 40, 1);
  dispatch({ id: 2, type: "keydown", target: 0, related: 0, time: time += 5, cancelable: true, fields: {
    key: "Escape", code: "Escape", location: 0, repeat: false, isComposing: false,
    ctrlKey: false, altKey: false, shiftKey: false, metaKey: false,
  } });
  pointer("pointerup", b, 40, 0);
  assert.deepEqual(seen.slice(-2), ["dragleave:b", "dragend:a"]);
  assert.ok(!seen.includes("mouseup:b") && !seen.includes("click:b"));
});

test("DragEvent is a global and drag handlers reflect as properties", async () => {
  const { installDOM: install, installPlatform, createDocument: create } = await import("@strange-quark/dom");
  const { Journal: J, RECORD_BYTES: R } = await import("@strange-quark/dom/journal");
  const global = { Blob, File, reportError() {} };
  const doc = create(new J(buffer => new DataView(buffer).getUint32(0, true) / R));
  install(global, doc, { url: "https://app.test/" });
  installPlatform(global, doc, { utf8Encode: t => new TextEncoder().encode(t), utf8Decode: b => new TextDecoder().decode(b), postTask() {} });
  assert.equal(global.DragEvent, DragEvent);
  const div = doc.createElement("div");
  let fired = 0;
  div.ondragover = () => fired++;
  div.dispatchEvent(new DragEvent("dragover"));
  assert.equal(fired, 1);
});

test("external file drop fires dragenter/dragover/drop with protected items and readable Files on drop", async () => {
  const { doc, controller } = setup();
  const a = doc.body.appendChild(doc.createElement("div"));
  const b = doc.body.appendChild(doc.createElement("div"));
  a.id = "a";
  b.id = "b";

  const log = [];
  let droppedFiles = [];
  let droppedItemFiles = [];
  for (const type of ["dragstart", "drag", "dragenter", "dragleave", "dragover", "drop", "dragend"]) {
    doc.body.addEventListener(type, event => {
      const dt = event.dataTransfer;
      log.push([
        type,
        event.target.id,
        [...dt.types],
        dt.files.length,
        dt.items.length,
        [...dt.items].map(item => [item.kind, item.type, item.getAsFile() !== null]),
        dt.effectAllowed,
        dt.dropEffect,
      ]);
      if (type === "dragover" && event.target === b) event.preventDefault();
      if (type === "drop") {
        event.preventDefault();
        droppedFiles = [...dt.files];
        droppedItemFiles = [...dt.items].map(item => item.getAsFile());
      }
    });
  }

  // Hover over `a` (does not accept), then move to `b` (accepts).
  assert.equal(controller.externalHover(a, ["text/plain", "image/png"], at(10, 10), 1), false);
  assert.ok(controller.externalDragging);
  assert.ok(!controller.dragging, "external drags do not claim in-page pointer dragging");
  assert.equal(controller.externalHover(b, ["text/plain", "image/png"], at(50, 10), 2), true);

  const fileA = new File(["hello"], "note.txt", { type: "text/plain", lastModified: 1234 });
  const fileB = new File([new Uint8Array([1, 2, 3])], "pic.png", { type: "image/png", lastModified: 5678 });
  assert.equal(controller.externalDrop(b, [fileA, fileB], at(50, 10), 3), true);
  assert.ok(!controller.externalDragging);

  assert.deepEqual(log, [
    ["dragenter", "a", ["Files"], 0, 2, [["file", "text/plain", false], ["file", "image/png", false]], "all", "copy"],
    ["dragover", "a", ["Files"], 0, 2, [["file", "text/plain", false], ["file", "image/png", false]], "all", "copy"],
    ["dragenter", "b", ["Files"], 0, 2, [["file", "text/plain", false], ["file", "image/png", false]], "all", "copy"],
    ["dragleave", "a", ["Files"], 0, 2, [["file", "text/plain", false], ["file", "image/png", false]], "all", "copy"],
    ["dragover", "b", ["Files"], 0, 2, [["file", "text/plain", false], ["file", "image/png", false]], "all", "copy"],
    ["drop", "b", ["Files"], 2, 2, [["file", "text/plain", true], ["file", "image/png", true]], "all", "copy"],
  ]);
  assert.equal(droppedFiles.length, 2);
  assert.equal(droppedFiles[0].name, "note.txt");
  assert.equal(await droppedFiles[0].text(), "hello");
  assert.equal(droppedFiles[1].name, "pic.png");
  assert.equal(droppedItemFiles[0], droppedFiles[0]);
  assert.equal(droppedItemFiles[1], droppedFiles[1]);
});

test("external drop without dragover preventDefault fires dragleave and no drop; leave cancels cleanly", () => {
  const { doc, controller } = setup();
  const zone = doc.body.appendChild(doc.createElement("div"));
  zone.id = "zone";
  const events = [];
  for (const type of ["dragenter", "dragover", "dragleave", "drop", "dragend"]) {
    zone.addEventListener(type, event => events.push(event.type));
  }

  // No preventDefault on dragover -> drop must not fire.
  assert.equal(controller.externalHover(zone, ["text/plain"], at(10, 10)), false);
  const file = new File(["ignored"], "a.txt", { type: "text/plain" });
  assert.equal(controller.externalDrop(zone, [file], at(10, 10)), false);
  assert.deepEqual(events, ["dragenter", "dragover", "dragleave"]);
  assert.ok(!controller.externalDragging);

  // Hover then leave -> dragleave only.
  events.length = 0;
  controller.externalHover(zone, ["text/plain"], at(10, 10));
  assert.equal(controller.externalLeave(at(10, 10)), true);
  assert.deepEqual(events, ["dragenter", "dragover", "dragleave"]);
  assert.equal(controller.externalLeave(at(10, 10)), false);
});

test("installInput routes drop messages to DragController and constructs File instances", async () => {
  const { bootstrapDocument, installInput } = await import("@strange-quark/dom");
  const { Journal } = await import("@strange-quark/dom/journal");
  const { nodeId } = await import("../dist/document.js");
  const document = bootstrapDocument(new Journal(), 1, 0, []);
  const root = document.appendChild(document.createElement("html"));
  const body = root.appendChild(document.createElement("body"));
  const zone = body.appendChild(document.createElement("div"));
  const results = [];
  const dispatch = installInput(document, {
    inputResult(id, prevented) { results.push([id, prevented]); },
  });

  let received = null;
  zone.addEventListener("dragover", event => event.preventDefault());
  zone.addEventListener("drop", event => {
    event.preventDefault();
    received = event.dataTransfer.files[0];
  });

  const base = { altKey: false, ctrlKey: false, metaKey: false, shiftKey: false };
  dispatch({
    id: 10, type: "drop", target: nodeId(zone), related: 0, time: 5, cancelable: true,
    fields: { ...base, kind: "hover", x: 20, y: 30, mimes: ["text/plain"] },
  });
  dispatch({
    id: 11, type: "drop", target: nodeId(zone), related: 0, time: 10, cancelable: true,
    fields: {
      ...base,
      kind: "drop",
      x: 20,
      y: 30,
      files: [["dropped.txt", "text/plain", 4242, new TextEncoder().encode("from-host")]],
    },
  });

  assert.deepEqual(results, [[10, true], [11, true]]);
  assert.ok(received);
  assert.equal(received.name, "dropped.txt");
  assert.equal(received.type, "text/plain");
  assert.equal(received.lastModified, 4242);
  assert.equal(await received.text(), "from-host");
});

test("in-page drags report default grab hotspot, setDragImage override, pointer moves, and clear", async () => {
  const { bootstrapDocument, installInput } = await import("@strange-quark/dom");
  const { Journal } = await import("@strange-quark/dom/journal");
  const { nodeId } = await import("../dist/document.js");
  const document = bootstrapDocument(new Journal(), 1, 0, []);
  const root = document.appendChild(document.createElement("html"));
  const body = root.appendChild(document.createElement("body"));
  const item = body.appendChild(document.createElement("div"));
  const custom = body.appendChild(document.createElement("div"));
  item.setAttribute("draggable", "true");
  item.getBoundingClientRect = () => ({ left: 100, top: 40, width: 80, height: 30 });

  const calls = [];
  const dispatch = installInput(document, {
    inputResult() {},
    dragImage(id, x, y, px, py) { calls.push(["set", id, x, y, px, py]); },
    dragImageMove(px, py) { calls.push(["move", px, py]); },
  });

  let time = 0;
  const pointer = (type, target, x, y, buttons) => dispatch({
    id: 1, type, target: nodeId(target), related: 0, time: time += 5, cancelable: true, fields: {
      pointerType: "mouse", pointerId: 1, button: type === "pointermove" ? -1 : 0, buttons, isPrimary: true,
      boundaryUpdate: false, x, y, pressure: buttons ? 0.5 : 0, samples: [], clickCount: null,
      ctrlKey: false, altKey: false, shiftKey: false, metaKey: false,
    },
  });

  // Default drag image: hotspot is grab point (115 - 100, 52 - 40) = (15, 12).
  pointer("pointerdown", item, 115, 52, 1);
  pointer("pointermove", item, 125, 60, 1);
  pointer("pointermove", body, 200, 90, 1);
  pointer("pointerup", body, 200, 90, 0);
  assert.deepEqual(calls, [
    ["set", nodeId(item), 15, 12, 125, 60],
    ["move", 200, 90],
    ["set", 0, 0, 0, 0, 0],
  ]);

  // Custom setDragImage overrides element and hotspot.
  calls.length = 0;
  item.addEventListener("dragstart", event => event.dataTransfer.setDragImage(custom, 7, 9));
  pointer("pointerdown", item, 115, 52, 1);
  pointer("pointermove", item, 130, 62, 1);
  pointer("pointerup", body, 130, 62, 0);
  assert.deepEqual(calls, [
    ["set", nodeId(custom), 7, 9, 130, 62],
    ["set", 0, 0, 0, 0, 0],
  ]);
});
