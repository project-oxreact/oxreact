// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import { movementKeybinding } from "../dist/editing/keybindings.js";

function key(key, fields = {}) {
  return { type: "keydown", key, ctrlKey: false, altKey: false, metaKey: false, shiftKey: false,
    defaultPrevented: false, isComposing: false, ...fields };
}

for (const os of ["linux", "windows", "macos"]) {
  test(os + " resolves host movement and Shift extension", () => {
    const word = os === "macos" ? { altKey: true } : { ctrlKey: true };
    const cases = [
      ["ArrowLeft", {}, "left", "character"], ["ArrowRight", {}, "right", "character"],
      ["ArrowUp", {}, "up", "line"], ["ArrowDown", {}, "down", "line"],
      ["ArrowLeft", word, "left", "word"], ["ArrowRight", word, "right", "word"],
      ["ArrowUp", word, "backward", "paragraph"], ["ArrowDown", word, "forward", "paragraph"],
      ...(os === "macos" ? [
        ["ArrowLeft", { metaKey: true }, "left", "lineboundary"], ["ArrowRight", { metaKey: true }, "right", "lineboundary"],
        ["ArrowUp", { metaKey: true }, "backward", "documentboundary"], ["ArrowDown", { metaKey: true }, "forward", "documentboundary"],
        ["a", { ctrlKey: true }, "backward", "paragraphboundary"], ["E", { ctrlKey: true }, "forward", "paragraphboundary"],
      ] : [
        ["Home", {}, "backward", "lineboundary"], ["End", {}, "forward", "lineboundary"],
        ["Home", word, "backward", "documentboundary"], ["End", word, "forward", "documentboundary"],
      ]),
    ];
    for (const [name, modifiers, direction, granularity] of cases) {
      for (const shiftKey of [false, true]) {
        const event = key(name, { ...modifiers, shiftKey, repeat: true });
        assert.deepEqual(movementKeybinding(os, "host", event), { alter: shiftKey ? "extend" : "move", direction, granularity });
      }
    }
    if (os === "macos") for (const [name, direction] of [["Home", "backward"], ["End", "forward"]]) {
      assert.equal(movementKeybinding(os, "host", key(name)), null);
      assert.deepEqual(movementKeybinding(os, "host", key(name, { shiftKey: true })),
        { alter: "extend", direction, granularity: "documentboundary" });
    }
  });

  test(os + " leaves canceled keys, composition, fields and other shortcuts with their owners", () => {
    for (const target of ["control", "none"]) assert.equal(movementKeybinding(os, target, key("ArrowLeft")), null);
    for (const overrides of [{ type: "keyup" }, { isComposing: true }, { defaultPrevented: true },
      { altKey: true, ctrlKey: true }, { metaKey: true, altKey: true }, { metaKey: true, ctrlKey: true },
      os === "macos" ? { ctrlKey: true } : { altKey: true }]) {
      assert.equal(movementKeybinding(os, "host", key("ArrowLeft", overrides)), null);
    }
    for (const name of ["Backspace", "Delete", "Enter", "a", "c", "z", "Tab", "constructor"]) {
      assert.equal(movementKeybinding(os, "host", key(name)), null);
      if (os !== "macos" || name !== "a") assert.equal(movementKeybinding(os, "host", key(name, { ctrlKey: true })), null);
    }
  });
}
