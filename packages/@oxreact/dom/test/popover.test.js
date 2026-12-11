// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import { installDOM } from "@oxreact/dom";

function page() {
  const global = {};
  const document = installDOM(global);
  const make = (attrs = {}, parent = document.body, tag = "div") => {
    const element = document.createElement(tag);
    for (const [name, value] of Object.entries(attrs)) element.setAttribute(name, value);
    parent.append(element);
    return element;
  };
  const log = [];
  const watch = (element, name) => {
    for (const type of ["beforetoggle", "toggle"]) {
      element.addEventListener(type, event => log.push(`${name}:${type}:${event.oldState}>${event.newState}`));
    }
  };
  const later = () => new Promise(resolve => setTimeout(resolve, 5));
  return { global, document, make, log, watch, later };
}

test("popover reflects the attribute's state, with invalid values manual", () => {
  const { make } = page();
  const element = make();
  assert.equal(element.popover, null);
  for (const [value, state] of [["", "auto"], ["auto", "auto"], ["AUTO", "auto"], ["manual", "manual"], ["Hint", "hint"], ["bogus", "manual"]]) {
    element.setAttribute("popover", value);
    assert.equal(element.popover, state, JSON.stringify(value));
  }
  element.popover = "manual";
  assert.equal(element.getAttribute("popover"), "manual");
  element.popover = null;
  assert.equal(element.hasAttribute("popover"), false);
});

test("showPopover and hidePopover throw for what cannot be a popover and nothing else", () => {
  const { make, document } = page();
  const plain = make();
  assert.throws(() => plain.showPopover(), { name: "NotSupportedError" });
  assert.throws(() => plain.hidePopover(), { name: "NotSupportedError" });
  assert.throws(() => plain.togglePopover(), { name: "NotSupportedError" });
  const detached = document.createElement("div");
  detached.setAttribute("popover", "");
  assert.throws(() => detached.showPopover(), { name: "InvalidStateError" });
  assert.doesNotThrow(() => detached.hidePopover(), "hiding what is hidden is nothing");
  const popover = make({ popover: "" });
  popover.showPopover();
  assert.doesNotThrow(() => popover.showPopover(), "showing what is showing is nothing");
  popover.hidePopover();
  assert.doesNotThrow(() => popover.hidePopover());
});

test("events: beforetoggle at once, toggle later, and one toggle for quick changes", async () => {
  const { make, log, watch, later } = page();
  const popover = make({ popover: "manual" });
  watch(popover, "p");
  popover.showPopover();
  assert.deepEqual(log, ["p:beforetoggle:closed>open"]);
  await later();
  assert.deepEqual(log, ["p:beforetoggle:closed>open", "p:toggle:closed>open"]);
  log.length = 0;
  popover.hidePopover();
  popover.showPopover();
  popover.hidePopover();
  assert.deepEqual(log, ["p:beforetoggle:open>closed", "p:beforetoggle:closed>open", "p:beforetoggle:open>closed"]);
  log.length = 0;
  await later();
  assert.deepEqual(log, ["p:toggle:open>closed"], "one toggle from where it started to where it ended");
});

test("a canceled beforetoggle keeps a popover from showing, and hiding cannot be canceled", async () => {
  const { make, log, watch, later } = page();
  const popover = make({ popover: "manual" });
  watch(popover, "p");
  popover.addEventListener("beforetoggle", event => event.cancelable && event.preventDefault(), { once: true });
  popover.showPopover();
  await later();
  assert.deepEqual(log, ["p:beforetoggle:closed>open"], "no toggle");
  assert.equal(popover.togglePopover(), true);
  const hide = event => assert.equal(event.cancelable, false);
  popover.addEventListener("beforetoggle", hide);
  popover.hidePopover();
});

test("togglePopover returns whether the popover shows, and force decides", () => {
  const { make } = page();
  const popover = make({ popover: "manual" });
  assert.equal(popover.togglePopover(), true);
  assert.equal(popover.togglePopover(), false);
  assert.equal(popover.togglePopover(true), true);
  assert.equal(popover.togglePopover(true), true);
  assert.equal(popover.togglePopover({ force: false }), false);
  assert.equal(popover.togglePopover(false), false);
});

test("an auto popover closes the others unless it is inside one, and a manual one closes nothing", async () => {
  const { make, log, watch, later } = page();
  const a = make({ popover: "" });
  const b = make({ popover: "" });
  const inner = make({ popover: "" }, a);
  const manual = make({ popover: "manual" });
  for (const [element, name] of [[a, "a"], [b, "b"], [inner, "inner"], [manual, "manual"]]) watch(element, name);
  a.showPopover();
  inner.showPopover();
  manual.showPopover();
  await later();
  log.length = 0;
  assert.equal(a.togglePopover(true), true, "the outer one stayed open under its nested popover");
  log.length = 0;
  b.showPopover();
  assert.deepEqual(log.filter(entry => entry.includes("beforetoggle")), [
    "b:beforetoggle:closed>open", "inner:beforetoggle:open>closed", "a:beforetoggle:open>closed",
  ]);
  assert.equal(manual.togglePopover(), false, "the manual popover was still showing");
});

test("hiding an auto popover hides the ones opened after it", () => {
  const { make } = page();
  const a = make({ popover: "" });
  const b = make({ popover: "" }, a);
  const c = make({ popover: "" }, b);
  a.showPopover(); b.showPopover(); c.showPopover();
  a.hidePopover();
  for (const element of [a, b, c]) assert.equal(element.togglePopover(true) && element.togglePopover(false), false);
});

test("a hint popover leaves auto popovers open and closes other hints", () => {
  const { make, log, watch } = page();
  const auto = make({ popover: "" });
  const first = make({ popover: "hint" });
  const second = make({ popover: "hint" });
  for (const [element, name] of [[auto, "auto"], [first, "first"], [second, "second"]]) watch(element, name);
  auto.showPopover(); first.showPopover();
  log.length = 0;
  second.showPopover();
  assert.deepEqual(log, ["second:beforetoggle:closed>open", "first:beforetoggle:open>closed"]);
  assert.equal(auto.togglePopover(true), true);
});

test("a showing popover that is removed hides with no events, and one whose type changes hides", async () => {
  const { make, log, watch, later, document } = page();
  const gone = make({ popover: "manual" });
  watch(gone, "gone");
  gone.showPopover();
  await later();
  log.length = 0;
  gone.remove();
  await later();
  assert.deepEqual(log, []);
  assert.equal(gone.isConnected, false);
  assert.throws(() => gone.showPopover(), { name: "InvalidStateError" });
  document.body.append(gone);
  const changed = make({ popover: "manual" });
  watch(changed, "changed");
  changed.showPopover();
  await later();
  log.length = 0;
  changed.setAttribute("popover", "");
  assert.deepEqual(log, ["changed:beforetoggle:open>closed"]);
  assert.equal(changed.togglePopover(), true, "it was hidden, so toggling shows it");
  changed.removeAttribute("popover");
  assert.throws(() => changed.showPopover(), { name: "NotSupportedError" });
});

test("invokers: popovertarget and popovertargetaction", () => {
  const { make, document, global } = page();
  const popover = make({ popover: "manual", id: "p" });
  const toggler = make({ popovertarget: "p" }, document.body, "button");
  toggler.type = "button";
  const shower = make({ popovertarget: "p", popovertargetaction: "show" }, document.body, "button");
  const hider = make({ popovertarget: "p", popovertargetaction: "HIDE" }, document.body, "button");
  assert.equal(toggler.popoverTargetElement, popover);
  assert.equal(toggler.popoverTargetAction, "toggle");
  assert.equal(hider.popoverTargetAction, "hide");
  hider.setAttribute("popovertargetaction", "bogus");
  assert.equal(hider.popoverTargetAction, "toggle");
  hider.setAttribute("popovertargetaction", "hide");
  toggler.click();
  assert.equal(popover.togglePopover(true), true, "the click showed it");
  popover.hidePopover();
  shower.click(); shower.click();
  assert.equal(popover.togglePopover(true), true);
  hider.click(); hider.click();
  assert.equal(popover.togglePopover(true), true, "hidden by the click, shown by the check");
  popover.hidePopover();
  const input = make({ type: "button", popovertarget: "p" }, document.body, "input");
  input.click();
  assert.equal(popover.togglePopover(true), true);
  assert(global.HTMLInputElement && "popoverTargetElement" in input);
  const other = make();
  const stray = document.createElement("div");
  toggler.popoverTargetElement = stray;
  assert.equal(toggler.popoverTargetElement, null, "an element in another tree is not visible to it");
  toggler.popoverTargetElement = other;
  assert.equal(toggler.popoverTargetElement, other, "an element set from script wins");
  toggler.popoverTargetElement = null;
  assert.equal(toggler.hasAttribute("popovertarget"), false);
});

test("a submit button of a form is not an invoker", () => {
  const { make, document } = page();
  const popover = make({ popover: "manual", id: "p" });
  const form = make({}, document.body, "form");
  form.addEventListener("submit", event => event.preventDefault());
  const submit = make({ popovertarget: "p" }, form, "button");
  submit.click();
  assert.equal(popover.togglePopover(true), true, "still hidden before this check");
  popover.hidePopover();
  submit.type = "button";
  submit.click();
  assert.equal(popover.togglePopover(true), true);
});

test("ToggleEvent carries its states and source", () => {
  const { global, document } = page();
  const source = document.createElement("button");
  const event = new global.ToggleEvent("toggle", { oldState: "open", newState: "closed", source });
  assert.equal(event.oldState, "open");
  assert.equal(event.newState, "closed");
  assert.equal(event.source, source);
  assert.equal(new global.ToggleEvent("toggle").oldState, "");
  assert.equal(new global.ToggleEvent("toggle").source, null);
  assert.throws(() => new global.ToggleEvent("toggle", { source: {} }), TypeError);
  assert.throws(() => new global.ToggleEvent(), TypeError);
});

test("showPopover({ source }) names the invoker in the events", async () => {
  const { make, document, later } = page();
  const popover = make({ popover: "manual" });
  const button = make({}, document.body, "button");
  const seen = [];
  popover.addEventListener("beforetoggle", event => seen.push(event.source));
  popover.addEventListener("toggle", event => seen.push(event.source));
  popover.showPopover({ source: button });
  await later();
  assert.deepEqual(seen, [button, button]);
  assert.throws(() => popover.showPopover({ source: {} }), TypeError);
});

test("showModal hides the auto and hint popovers, not the manual ones", () => {
  const { make, document, log, watch } = page();
  const auto = make({ popover: "auto" });
  const hint = make({ popover: "hint" });
  const manual = make({ popover: "manual" });
  const dialog = make({}, document.body, "dialog");
  for (const [name, element] of [["auto", auto], ["hint", hint], ["manual", manual]]) watch(element, name);
  auto.showPopover();
  manual.showPopover();
  hint.showPopover();
  log.length = 0;
  dialog.showModal();
  assert.equal(dialog.open, true);
  assert.deepEqual(log.filter(entry => entry.includes("beforetoggle")).sort(), ["auto:beforetoggle:open>closed", "hint:beforetoggle:open>closed"]);
  assert.equal(manual.togglePopover(), false, "the manual popover was still showing");
});

test("a dialog is a modal or a popover, not both at once", () => {
  const { make, document } = page();
  const shown = make({ popover: "auto" }, document.body, "dialog");
  shown.showPopover();
  assert.throws(() => shown.showModal(), { name: "InvalidStateError" });
  shown.hidePopover();
  shown.showModal();
  assert.throws(() => shown.showPopover(), { name: "InvalidStateError" });
  assert.throws(() => shown.togglePopover(), { name: "InvalidStateError" });
  assert.doesNotThrow(() => shown.hidePopover());
  assert.equal(shown.open, true);
  shown.close();
  shown.showPopover();
  assert.throws(() => shown.showModal(), { name: "InvalidStateError" }, "showing as a popover again");

  const plain = make({ popover: "manual" }, document.body, "dialog");
  plain.show();
  assert.doesNotThrow(() => plain.showPopover(), "a non-modal open dialog can also be a popover");
  assert.equal(plain.togglePopover(), false);
});

test("the source option is an HTMLElement or absent, never null", () => {
  const { make, document } = page();
  const popover = make({ popover: "manual" });
  assert.throws(() => popover.showPopover({ source: null }), TypeError);
  assert.throws(() => popover.togglePopover({ source: null }), TypeError);
  assert.equal(popover.showPopover({ source: undefined }), undefined, "an undefined member is absent");
  popover.hidePopover();
  assert.equal(popover.togglePopover({ source: undefined, force: true }), true);
  popover.hidePopover();
  assert.doesNotThrow(() => popover.showPopover({ source: make({}, document.body, "button") }));
});

test("ToggleEvent's attributes are readonly accessors on the prototype", () => {
  const { global, make } = page();
  const event = new global.ToggleEvent("toggle", { oldState: "open", newState: "closed", source: make({}) });
  for (const name of ["oldState", "newState", "source"]) {
    assert.equal(Object.hasOwn(event, name), false, `${name} is not an own property`);
    const descriptor = Object.getOwnPropertyDescriptor(global.ToggleEvent.prototype, name);
    assert.equal(typeof descriptor.get, "function", name);
    assert.equal(descriptor.set, undefined, name);
  }
  assert.throws(() => { event.oldState = "closed"; }, TypeError);
  assert.equal(event.oldState, "open");
});

test("ToggleEvent converts its state members like WebIDL strings", () => {
  const { global } = page();
  const state = (init) => new global.ToggleEvent("toggle", init);
  assert.equal(state({}).newState, "");
  assert.equal(state({ newState: undefined }).newState, "");
  assert.equal(state({ newState: null }).newState, "null");
  assert.equal(state({ oldState: null }).oldState, "null");
  assert.equal(state({ oldState: false }).oldState, "false");
  assert.equal(state({ newState: 12 }).newState, "12");
});

test("ToggleEvent.source is retargeted for each listener and keeps the outermost after dispatch", () => {
  const { global, make, document } = page();
  const host = make({});
  const root = host.attachShadow({ mode: "open" });
  const source = document.createElement("button");
  const target = document.createElement("div");
  root.append(source, target);
  const seen = [];
  target.addEventListener("toggle", event => seen.push(event.source));
  document.addEventListener("toggle", event => seen.push(event.source), true);
  const composed = new global.ToggleEvent("toggle", { source, composed: true });
  target.dispatchEvent(composed);
  assert.deepEqual(seen, [host, source], "the document sees the host, a listener in the shadow tree the button");
  assert.equal(composed.source, host, "after dispatch");
  const inside = new global.ToggleEvent("toggle", { source });
  target.dispatchEvent(inside);
  assert.equal(inside.source, host, "also when the event never left the shadow tree");
  assert.equal(new global.ToggleEvent("toggle", { source }).source, source, "an event never dispatched keeps its source");
});

test("changing or removing popovertarget forgets the element popoverTargetElement was given", () => {
  const { make, document } = page();
  const popover = make({ popover: "manual", id: "p" });
  const other = make({ popover: "manual", id: "q" });
  const button = make({}, document.body, "button");
  button.popoverTargetElement = popover;
  assert.equal(button.getAttribute("popovertarget"), "");
  assert.equal(button.popoverTargetElement, popover);
  button.removeAttribute("popovertarget");
  assert.equal(button.popoverTargetElement, null, "removing the attribute removes the element");

  button.popoverTargetElement = popover;
  button.setAttribute("popovertarget", "q");
  assert.equal(button.popoverTargetElement, other, "setting the attribute names a new target by id");
  button.click();
  assert.equal(other.togglePopover(), false, "and the new one is what the button opened");
  assert.equal(popover.togglePopover(), true);
  popover.hidePopover();

  button.popoverTargetElement = popover;
  button.popoverTargetElement = popover;
  assert.equal(button.popoverTargetElement, popover, "assigning twice is not a change to the attribute");
});

test("popovertarget buttons in a disabled fieldset do not invoke, except inside its first legend", () => {
  const { make, document } = page();
  const popover = make({ popover: "manual", id: "p" });
  const fieldset = make({}, document.body, "fieldset");
  const legend = make({}, fieldset, "legend");
  const inside = make({ popovertarget: "p" }, legend, "button");
  const button = make({ popovertarget: "p" }, fieldset, "button");
  const input = make({ popovertarget: "p", type: "button" }, fieldset, "input");
  const invokes = control => {
    const states = [];
    popover.addEventListener("beforetoggle", event => states.push(event.newState), { once: true });
    control.click();
    if (states.length > 0) popover.hidePopover();
    return states.length > 0;
  };
  assert.equal(invokes(button), true);
  assert.equal(invokes(input), true);
  fieldset.setAttribute("disabled", "");
  assert.equal(invokes(button), false, "a control in a disabled fieldset does not invoke");
  assert.equal(invokes(input), false);
  assert.equal(invokes(inside), true, "the first legend's controls stay enabled");
  fieldset.removeAttribute("disabled");
  assert.equal(invokes(button), true, "enabled again");
});

test("removing a showing auto popover hides the popovers nested above it, without events", async () => {
  const { make, document, log, watch, later } = page();
  for (const childType of ["auto", "hint"]) {
    const parent = make({ popover: "auto" });
    const invoker = make({}, parent, "button");
    const child = make({ popover: childType });
    const unrelated = make({ popover: "manual" });
    parent.showPopover();
    child.showPopover({ source: invoker });
    unrelated.showPopover();
    await later();
    log.length = 0;
    watch(parent, "parent");
    watch(child, "child");
    parent.remove();
    // `hidePopover()` on a hidden popover is nothing, and on a showing one it would have events.
    child.hidePopover();
    await later();
    assert.deepEqual(log, [], `${childType}: no toggle events for either`);
    document.body.append(parent);
    assert.doesNotThrow(() => child.showPopover(), `${childType}: the child can be shown again`);
    assert.equal(unrelated.togglePopover(), false, `${childType}: an unrelated manual popover kept showing`);
    child.hidePopover();
    parent.hidePopover();
    log.length = 0;
  }
});

test("removing a showing auto child leaves its parent showing", () => {
  const { make } = page();
  const parent = make({ popover: "auto" });
  const invoker = make({}, parent, "button");
  const child = make({ popover: "auto" });
  parent.showPopover();
  child.showPopover({ source: invoker });
  child.remove();
  assert.equal(parent.togglePopover(), false, "the parent was still showing");
});

test("light dismiss runs after mouseup and before click", async () => {
  const { bootstrapDocument, installInput } = await import("@oxreact/dom");
  const { Journal } = await import("@oxreact/dom/journal");
  const { nodeId } = await import("../dist/document.js");
  const document = bootstrapDocument(new Journal(), 1, 0, []);
  const root = document.appendChild(document.createElement("html"));
  const body = root.appendChild(document.createElement("body"));
  const target = body.appendChild(document.createElement("button"));
  const popover = body.appendChild(document.createElement("div"));
  popover.setAttribute("popover", "auto");
  const dispatch = installInput(document, { inputResult() {}, postTask() {} });
  const seen = [];
  for (const type of ["pointerdown", "mousedown", "pointerup", "mouseup", "click"]) document.addEventListener(type, () => seen.push(type));
  popover.addEventListener("beforetoggle", event => seen.push(`beforetoggle ${event.newState}`));
  let time = 0;
  const pointer = (type, buttons) => dispatch({
    id: 1, type, target: nodeId(target), related: 0, time: time += 5, cancelable: true, fields: {
      pointerType: "mouse", pointerId: 1, button: 0, buttons, isPrimary: true,
      boundaryUpdate: false, x: 5, y: 5, pressure: buttons ? 0.5 : 0, samples: [], clickCount: null,
      ctrlKey: false, altKey: false, shiftKey: false, metaKey: false,
    },
  });
  popover.showPopover();
  seen.length = 0;
  pointer("pointerdown", 1);
  pointer("pointerup", 0);
  assert.deepEqual(seen, ["pointerdown", "mousedown", "pointerup", "mouseup", "beforetoggle closed", "click"]);
});

test("show() also hides the popovers, and a dialog inside a popover keeps its ancestors", () => {
  const { make, document } = page();
  const outer = make({ popover: "auto" });
  const nested = make({ popover: "auto" });
  const dialog = make({}, outer, "dialog");
  const open = element => element.togglePopover() === false ? (element.showPopover(), true) : (element.hidePopover(), false);
  const reset = () => { for (const popover of [outer, nested]) { try { popover.hidePopover(); } catch {} } dialog.close(); };

  for (const modal of [false, true]) {
    const label = modal ? "showModal" : "show";
    outer.showPopover();
    nested.showPopover({ source: make({}, outer, "button") });
    modal ? dialog.showModal() : dialog.show();
    assert.equal(open(outer), true, `${label}() inside a popover leaves it showing`);
    assert.equal(open(nested), false, `${label}() hides the popover above its ancestor`);
    reset();
  }

  const lone = make({}, document.body, "dialog");
  for (const modal of [false, true]) {
    outer.showPopover();
    nested.showPopover({ source: make({}, outer, "button") });
    modal ? lone.showModal() : lone.show();
    assert.equal(open(outer), false, `a dialog outside every popover hides them all, ${modal ? "modal" : "non-modal"}`);
    assert.equal(open(nested), false);
    lone.close();
  }
});

test("a dialog inside a hint popover keeps the hint; one outside closes it", () => {
  const { make, document } = page();
  const hint = make({ popover: "hint" });
  const dialog = make({}, hint, "dialog");
  const auto = make({ popover: "auto" });
  auto.showPopover();
  hint.showPopover();
  dialog.showModal();
  assert.equal(hint.togglePopover(), false, "the hint is still showing");
  assert.equal(auto.togglePopover(), true, "the auto popover it is not inside closed (this reopens it)");
  auto.hidePopover();
  dialog.close();
  make({}, document.body, "dialog").show();
  assert.equal(hint.togglePopover(), true, "a dialog outside it closed the hint (this reopens it)");
});

test("a dialog in a hint in an auto popover keeps the whole chain", () => {
  const { make } = page();
  const auto = make({ popover: "auto" });
  const hint = make({ popover: "hint" }, auto);
  const dialog = make({}, hint, "dialog");
  auto.showPopover();
  hint.showPopover();
  dialog.showModal();
  assert.equal(hint.togglePopover(), false, "the hint is showing");
  assert.equal(auto.togglePopover(), false, "so is the auto popover that holds it");
});
