// SPDX-License-Identifier: MIT
// InputDispatcher: testdriver.js requests as WebDriver input actions.

import assert from "node:assert/strict";
import test from "node:test";

import { InputDispatcher, chromiumBackend, describeKey } from "./actions.mjs";

function recorder() {
  const log = [];
  return {
    log,
    backend: {
      async pointer(event) {
        log.push(["pointer", event.kind, event.pointerType, event.x, event.y, event.button, event.buttons, event.clickCount]);
      },
      async key(event) {
        log.push(["key", event.kind, event.key, event.code, event.location, { ...event.modifiers }]);
      },
      async wheel(event) {
        log.push(["wheel", event.x, event.y, event.dx, event.dy]);
      },
    },
  };
}

test("WebDriver key values map to key, code and location", () => {
  assert.deepEqual(describeKey(""), { key: "Shift", code: "ShiftLeft", location: 1, special: true });
  assert.deepEqual(describeKey(""), { key: "Control", code: "ControlRight", location: 2, special: true });
  assert.deepEqual(describeKey(""), { key: "0", code: "Numpad0", location: 3, special: true });
  assert.deepEqual(describeKey(""), { key: "Tab", code: "Tab", location: 0, special: true });
  assert.deepEqual(describeKey("a"), { key: "a", code: "KeyA", location: 0, special: false });
  assert.deepEqual(describeKey("a", true), { key: "A", code: "KeyA", location: 0, special: false });
  assert.deepEqual(describeKey("1", true), { key: "!", code: "Digit1", location: 0, special: false });
});

test("an element click is a left-button move, press and release", async () => {
  const { log, backend } = recorder();
  await new InputDispatcher(backend).perform({ command: "click", x: 10, y: 20 });
  assert.deepEqual(log, [
    ["pointer", "move", "mouse", 10, 20, -1, 0, undefined],
    ["pointer", "down", "mouse", 10, 20, 0, 1, 1],
    ["pointer", "up", "mouse", 10, 20, 0, 0, 1],
  ]);
});

test("a second press at the same place counts as a double click", async () => {
  const { log, backend } = recorder();
  const dispatcher = new InputDispatcher(backend);
  await dispatcher.perform({ command: "click", x: 5, y: 5 });
  await dispatcher.perform({ command: "click", x: 6, y: 5 });
  assert.deepEqual(log.filter((entry) => entry[1] !== "move").map((entry) => [entry[1], entry[7]]), [
    ["down", 1], ["up", 1], ["down", 2], ["up", 2],
  ]);
});

test("action ticks run in order and pointer origins are relative to the pointer", async () => {
  const { log, backend } = recorder();
  const dispatcher = new InputDispatcher(backend);
  await dispatcher.perform({
    command: "actions",
    actions: [
      { type: "none", id: "0", actions: [{ type: "pause", duration: 0 }, { type: "pause", duration: 0 }, { type: "pause", duration: 0 }] },
      {
        type: "key",
        id: "1",
        actions: [{ type: "keyDown", value: "" }, { type: "pause" }, { type: "keyUp", value: "" }],
      },
      {
        type: "pointer",
        id: "2",
        parameters: { pointerType: "pen" },
        actions: [
          { type: "pointerMove", x: 30, y: 40, origin: "viewport" },
          { type: "pointerMove", x: 5, y: -5, origin: "pointer" },
          { type: "pointerDown", button: 2 },
        ],
      },
      { type: "wheel", id: "3", actions: [{ type: "pause" }, { type: "scroll", x: 1, y: 2, deltaX: 0, deltaY: 50 }] },
    ],
  });
  assert.deepEqual(log, [
    ["key", "down", "Shift", "ShiftLeft", 1, { shift: true, ctrl: false, alt: false, meta: false }],
    ["pointer", "move", "pen", 30, 40, -1, 0, undefined],
    ["pointer", "move", "pen", 35, 35, -1, 0, undefined],
    ["wheel", 1, 2, 0, 50],
    ["key", "up", "Shift", "ShiftLeft", 1, { shift: false, ctrl: false, alt: false, meta: false }],
    ["pointer", "down", "pen", 35, 35, 2, 2, 1],
  ]);
  // Release Actions lifts what the sequence left pressed.
  await dispatcher.releaseAll();
  assert.deepEqual(log.at(-1), ["pointer", "up", "pen", 35, 35, 2, 0, 1]);
});

test("send_keys holds modifiers until NULL and types the rest", async () => {
  const { log, backend } = recorder();
  await new InputDispatcher(backend).perform({ command: "keys", keys: "ab" });
  assert.deepEqual(log.map((entry) => [entry[1], entry[2], entry[5].ctrl]), [
    ["down", "Control", true],
    ["down", "a", true],
    ["up", "a", true],
    ["up", "Control", false],
    ["down", "b", false],
    ["up", "b", false],
  ]);
});

test("a move with a duration is interpolated", async () => {
  const { log, backend } = recorder();
  await new InputDispatcher(backend).perform({
    command: "actions",
    actions: [
      { type: "pointer", id: "p", parameters: { pointerType: "mouse" }, actions: [{ type: "pointerMove", x: 64, y: 0, origin: "viewport", duration: 64 }] },
    ],
  });
  assert.deepEqual(log.map((entry) => entry[3]), [16, 32, 48, 64]);
});

test("chromiumBackend yields a frame after mouse press before subsequent moves", async () => {
  const events = [];
  const cdp = {
    async send(method, params) {
      events.push([method, params.type]);
    },
  };
  const page = {
    async evaluate() {
      events.push(["raf"]);
    },
  };
  const dispatcher = new InputDispatcher(chromiumBackend(page, cdp));
  await dispatcher.perform({
    command: "actions",
    actions: [
      {
        type: "pointer",
        id: "mouse",
        parameters: { pointerType: "mouse" },
        actions: [
          { type: "pointerMove", x: 10, y: 10, origin: "viewport" },
          { type: "pointerDown", button: 0 },
          { type: "pointerMove", x: 20, y: 10, origin: "viewport" },
          { type: "pointerUp", button: 0 },
        ],
      },
    ],
  });
  assert.deepEqual(events, [
    ["Input.dispatchMouseEvent", "mouseMoved"],
    ["Input.dispatchMouseEvent", "mousePressed"],
    ["raf"],
    ["Input.dispatchMouseEvent", "mouseMoved"],
    ["Input.dispatchMouseEvent", "mouseReleased"],
  ]);
});
