// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import test from "node:test";
import { installDOM } from "@oxreact/dom";
import { installLinuxMenu } from "../dist/linux-menu.js";

function model(generation = "9007199254740993") {
  return { generation, items: [
    { label: "File", path: [0], enabled: true, mnemonic: { key: "F", offset: 0 }, submenu: [
      { label: "Disabled", path: [0, 0], enabled: false }, { separator: true, path: [0, 1] },
      { label: "🚀 <open>", path: [0, 2], enabled: true, checked: false, mnemonic: { key: "<", offset: 3 }, accelerator: "Ctrl+O" },
      { label: "More", path: [0, 3], enabled: true, submenu: [
        { label: "Preview", path: [0, 3, 0], enabled: true, mnemonic: { key: "P", offset: 0 } },
      ] },
    ] },
    { label: "Edit", path: [1], enabled: true, mnemonic: { key: "E", offset: 0 }, submenu: [
      { label: "Undo", path: [1, 0], enabled: true },
    ] },
  ] };
}

function setup() {
  const window = {};
  const document = installDOM(window);
  const actions = [];
  // Node has no layout. Give opened popups and their anchors a measured box.
  window.innerWidth = 320;
  window.innerHeight = 240;
  const create = document.createElement.bind(document);
  document.createElement = name => {
    const element = create(name);
    element.getBoundingClientRect = () => ({ left: 240, top: 195, right: 300, bottom: 215, width: 100, height: 88 });
    return element;
  };
  const controller = installLinuxMenu(document, action => actions.push(action));
  const key = (key, options = {}, type = "keydown") => {
    const event = new window.KeyboardEvent(type, { key, bubbles: true, cancelable: true, ...options });
    document.body.dispatchEvent(event);
    return event.defaultPrevented;
  };
  const pointer = (element, type, options = {}) => {
    const event = new window.PointerEvent(type, { pointerId: 1, isPrimary: true, button: 0, bubbles: true, cancelable: true, ...options });
    element.dispatchEvent(event);
    return event.defaultPrevented;
  };
  controller.update(model());
  const bar = document.body.firstElementChild;
  const [file, edit] = bar.children;
  const popup = document.getElementById(file.getAttribute("aria-controls"));
  const [disabled, separator, check, more] = popup.children;
  const nested = document.getElementById(more.getAttribute("aria-controls"));
  const preview = nested.firstElementChild;
  return { document, controller, key, pointer, actions, bar, file, edit, popup, disabled, separator, check, more, nested, preview };
}

test("the private document renders labels as text, exposes state, and positions nested popups inside the viewport", () => {
  const { file, popup, disabled, separator, check, more, nested, key } = setup();
  assert.ok(popup.hasAttribute("hidden"));
  assert.equal(disabled.getAttribute("aria-disabled"), "true");
  assert.equal(separator.getAttribute("role"), "separator");
  assert.equal(check.getAttribute("role"), "menuitemcheckbox");
  assert.equal(check.getAttribute("aria-checked"), "false");
  const [, label, shortcut] = check.children;
  assert.equal(label.textContent, "🚀 <open>");
  assert.deepEqual([...label.children].map(e => [e.localName, e.textContent]), [["u", "<"]]);
  assert.equal(shortcut.textContent, "Ctrl+O");
  key("f", { altKey: true });
  assert.equal(file.getAttribute("aria-expanded"), "true");
  assert.equal(popup.style.getPropertyValue("left"), "220px");
  assert.equal(popup.style.getPropertyValue("top"), "107px");
  key("End"); key("ArrowRight");
  assert.equal(more.getAttribute("aria-expanded"), "true");
  assert.equal(nested.style.getPropertyValue("left"), "140px");
});

test("key navigation skips unavailable items, traverses menus, and returns one original generation and path", () => {
  const { key, actions, file, edit, check, more, preview, nested } = setup();
  assert.equal(key("ArrowDown"), false);
  assert.equal(key("F10", { shiftKey: true }), false);
  assert.equal(key("Alt", { altKey: true }), true);
  assert.deepEqual(actions, []);
  key("Alt", {}, "keyup");
  assert.ok(file.classList.contains("current"));
  key("ArrowRight");
  assert.ok(edit.classList.contains("current"));
  key("Home"); key("ArrowDown");
  assert.ok(check.classList.contains("current"));
  key("ArrowUp");
  assert.ok(more.classList.contains("current"));
  key("ArrowRight");
  assert.ok(preview.classList.contains("current"));
  key("Escape");
  assert.ok(more.classList.contains("current"));
  assert.ok(nested.hasAttribute("hidden"));
  key("Enter"); key("p");
  const generation = model().generation;
  assert.deepEqual(actions, [
    { type: "active", generation, active: true }, { type: "active", generation, active: false },
    { type: "activate", generation, path: [0, 3, 0] },
  ]);
  assert.equal(key("s", { ctrlKey: true }), false);
  key("F10"); key("End"); key("ArrowUp"); key("ArrowLeft");
  assert.ok(check.classList.contains("current"));
  key(" "); assert.deepEqual(actions.at(-1).path, [0, 2]);
});

test("a pointer can drag from a bar into nested menus and only the primary release activates", () => {
  const { file, more, preview, pointer, actions, check, disabled } = setup();
  pointer(file, "pointerover"); assert.deepEqual(actions, []);
  pointer(file, "pointerdown");
  pointer(more, "pointerover");
  pointer(preview.firstChild, "pointerup", { pointerId: 7 });
  assert.equal(actions.length, 1);
  pointer(preview.firstChild, "pointerup");
  pointer(preview, "pointerup");
  assert.deepEqual(actions.filter(a => a.type === "activate").map(a => a.path), [[0, 3, 0]]);
  pointer(file, "pointerdown"); pointer(file, "pointerup");
  pointer(disabled, "pointerdown"); pointer(disabled, "pointerup");
  pointer(check, "pointerdown"); pointer(check, "pointercancel"); pointer(check, "pointerup");
  assert.equal(actions.filter(a => a.type === "activate").length, 1);
});

test("check updates keep the open menu; replacement, outside press and clearing discard pending gestures", () => {
  const { controller, key, pointer, document, actions, bar, check, file } = setup();
  pointer(file, "pointerdown"); pointer(check, "pointerover");
  const checked = model();
  checked.items[0].submenu[2].checked = true;
  controller.update(checked);
  assert.equal(check.getAttribute("aria-checked"), "true");
  assert.equal(check.firstChild.textContent, "✓");
  assert.equal(file.getAttribute("aria-expanded"), "true");
  controller.update(model("2"));
  pointer(check, "pointerup");
  assert.equal(check.isConnected, false);
  assert.equal(actions.at(-1).active, false);
  const next = bar.firstElementChild;
  key("f", { altKey: true });
  assert.equal(pointer(document.body, "pointerdown"), true);
  assert.equal(next.getAttribute("aria-expanded"), "false");
  key("F10");
  controller.update(null);
  assert.equal(actions.at(-1).generation, "2");
  assert.ok(bar.hasAttribute("hidden"));
  assert.equal(key("F10"), false);
  assert.equal(actions.some(a => a.type === "activate"), false);
});

test("Alt chords consume the release, duplicate mnemonics cycle, and keys from the IME leave the menu alone", () => {
  const { controller, key, actions, bar } = setup();
  const next = model("3");
  next.items[1].label = "Find";
  next.items[1].mnemonic = { key: "F", offset: 0 };
  controller.update(next);
  assert.equal(key("F10", { isComposing: true }), false);
  key("Alt", { altKey: true });
  key("f", { altKey: true });
  key("Alt", {}, "keyup");
  assert.ok(bar.firstElementChild.classList.contains("current"));
  key("f", { altKey: true });
  assert.ok(bar.lastElementChild.classList.contains("current"));
  key("Enter");
  key("ArrowLeft"); key("End"); key("Enter"); key("ArrowLeft");
  assert.equal(documentActive(), "More");
  key("Escape");
  assert.deepEqual(actions, [
    { type: "active", generation: "3", active: true },
    { type: "active", generation: "3", active: false },
  ]);

  function documentActive() {
    const popup = bar.ownerDocument.getElementById(bar.firstElementChild.getAttribute("aria-controls"));
    return [...popup.children].find(e => e.classList.contains("current")).children[1].textContent;
  }
});

test("keyboard navigation follows the popup opened with the pointer", () => {
  const { file, more, pointer, key, actions } = setup();
  pointer(file, "pointerdown"); pointer(file, "pointerup");
  key("End");
  assert.ok(more.classList.contains("current"));
  pointer(more, "pointerover"); key("p");
  assert.deepEqual(actions.at(-1).path, [0, 3, 0]);
});

test("assistive menu navigation focuses a real row and dispatches its current generation exactly once", () => {
  const { document, controller, actions, key, file, check, disabled, nested, more, preview } = setup();
  const act = controller.accessibility;
  assert.equal(check.getAttribute("aria-label"), "🚀 <open>");
  act(check, "click"); // Closed submenu.
  assert.deepEqual(actions, []);
  act(file, "focus");
  assert.equal(document.activeElement, file);
  act(file, "expand");
  assert.equal(document.activeElement, check);
  act(disabled, "click");
  act(more, "expand");
  assert.equal(document.activeElement, preview);
  act(more, "collapse");
  assert.equal(document.activeElement, more);
  assert.equal(nested.hasAttribute("hidden"), true);
  act(check, "click");
  assert.equal(file.getAttribute("aria-expanded"), "false");
  assert.notEqual(document.activeElement, check);
  controller.update(model("next"));
  act(check, "click");
  assert.deepEqual(actions.filter(x => x.type === "activate"),
    [{ type: "activate", generation: "9007199254740993", path: [0,2] }]);
  key("F10");
  assert.equal(document.activeElement.getAttribute("aria-label"), "File");
  key("Escape");
  assert.equal(document.activeElement, document.body);
});
