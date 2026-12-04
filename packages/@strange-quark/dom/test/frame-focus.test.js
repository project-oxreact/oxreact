// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import test from "node:test";
import { installDOM, installFrames, runFocusFixup } from "@strange-quark/dom";

// A page with real child documents, as the runtime attaches them. The logged
// sequences are the pinned Chromium's for the same calls.
function setup(names = ["f", "h"], nested = true) {
  const windows = {};
  const documents = {};
  function realm(name) {
    const global = {};
    const document = installDOM(global, undefined, { url: "http://app.test/entry" });
    windows[name] = global;
    documents[name] = document;
    let children = name === "top" ? [...names] : name === "f" && nested ? ["g"] : [];
    installFrames(global, document, () => ({ window: realm(children.shift()) }), () => {});
    return global;
  }
  realm("top");
  const top = documents.top;
  const add = (doc, tag, id) => {
    const element = doc.body.appendChild(doc.createElement(tag));
    element.id = id;
    return element;
  };
  const p = add(top, "input", "p");
  const d = add(top, "div", "d");
  d.tabIndex = 0;
  const frames = Object.fromEntries(names.map(name => {
    const frame = top.body.appendChild(top.createElement("iframe"));
    frame.id = name;
    return [name, frame];
  }));
  const f = documents.f;
  const c = add(f, "input", "c");
  let g;
  if (nested) {
    g = f.body.appendChild(f.createElement("iframe"));
    g.id = "g";
    add(documents.g, "input", "gc");
  }
  const log = [];
  const label = target => target == null ? "null" : target.id || target.localName ||
    Object.keys(windows).find(key => windows[key] === target);
  for (const [key, document] of Object.entries(documents)) {
    if (!windows[key]) continue;
    const view = document.defaultView;
    for (const type of ["focus", "blur", "focusin", "focusout"]) {
      const listen = event => {
        const target = event.target === view ? key : label(event.target);
        const related = event.relatedTarget ? "<" + label(event.relatedTarget) : "";
        log.push(`${key}:${target}.${type}${related} [${label(top.activeElement)}]`);
      };
      view.addEventListener(type, listen, true);
      if (view !== windows[key]) windows[key].addEventListener(type, listen, true);
    }
  }
  const active = () => Object.entries(documents).filter(([key]) => windows[key])
    .map(([key, doc]) => `${key}:${label(doc.activeElement)}/${+doc.hasFocus()}`).join(" ");
  return { windows, documents, frames, p, d, c, g, log, active };
}

test("a frame window's focus() moves focus into the frame", () => {
  const { windows, p, log, active } = setup();
  p.focus();
  log.length = 0;
  windows.f.focus();
  assert.deepEqual(log, [
    "top:p.blur [body]", "top:p.focusout [body]", "top:top.blur [f]", "f:f.focus [f]",
  ]);
  assert.equal(active(), "top:f/1 f:body/1 h:body/0 g:body/0");
  log.length = 0;
  windows.f.focus();
  windows.f.blur();
  windows.top.blur();
  assert.deepEqual(log, [], "focusing the focused frame and blur() do nothing");
  assert.equal(active(), "top:f/1 f:body/1 h:body/0 g:body/0");
});

test("window focus() moves focus between siblings, ancestors and descendants", () => {
  const { windows, p, c, documents, log, active } = setup();
  c.focus();
  log.length = 0;
  windows.f.focus();
  assert.deepEqual(log, [], "the frame keeps its focused element");
  windows.h.focus();
  assert.deepEqual(log, [
    "f:c.blur [f]", "f:c.focusout [f]", "f:f.blur [h]", "h:h.focus [h]",
  ]);
  documents.g.getElementById("gc").focus();
  log.length = 0;
  windows.f.focus();
  assert.deepEqual(log, [
    "g:gc.blur [f]", "g:gc.focusout [f]", "g:g.blur [f]", "f:f.focus [f]",
  ]);
  c.focus();
  log.length = 0;
  windows.top.focus();
  assert.deepEqual(log, [
    "f:c.blur [f]", "f:c.focusout [f]", "f:f.blur [body]", "top:top.focus [body]",
  ]);
  assert.equal(active(), "top:body/1 f:body/0 h:body/0 g:body/0");
  p.focus();
  log.length = 0;
  windows.top.focus();
  assert.deepEqual(log, []);
  assert.equal(documents.top.activeElement, p);
});

test("focusing a frame element also focuses its window", () => {
  const { frames, p, c, log, active } = setup();
  p.focus();
  log.length = 0;
  frames.f.focus();
  assert.deepEqual(log, [
    "top:p.blur<f [body]", "top:p.focusout<f [body]", "top:top.blur [f]", "f:f.focus [f]",
    "top:f.focus<p [f]", "top:f.focusin<p [f]",
  ]);
  assert.equal(active(), "top:f/1 f:body/1 h:body/0 g:body/0");
  c.focus();
  log.length = 0;
  frames.f.focus();
  assert.deepEqual(log, [
    "f:c.blur [f]", "f:c.focusout [f]", "f:f.blur [body]", "top:top.focus [body]",
    "top:top.blur [f]", "f:f.focus [f]", "top:f.focus [f]", "top:f.focusin [f]",
  ]);
});

test("a child element focused from the parent fires the window events in order", () => {
  const { p, c, log } = setup();
  p.focus();
  log.length = 0;
  c.focus();
  assert.deepEqual(log, [
    "top:p.blur [body]", "top:p.focusout [body]", "top:top.blur [f]", "f:f.focus [f]",
    "f:c.focus [f]", "f:c.focusin [f]",
  ]);
});

test("window focus() reaches a hidden frame and survives the focus fixup", () => {
  const { windows, frames, p, documents } = setup();
  p.focus();
  frames.f.setAttribute("inert", "");
  windows.f.focus();
  assert.equal(documents.top.activeElement, frames.f);
  assert.equal(documents.f.hasFocus(), true);
  assert.equal(runFocusFixup(documents.top), false);
  assert.equal(documents.f.hasFocus(), true);
});

test("focus() on a removed frame's window does nothing", () => {
  const { windows, frames, p, documents, log } = setup();
  p.focus();
  frames.f.remove();
  log.length = 0;
  windows.f.focus();
  assert.deepEqual(log, []);
  assert.equal(documents.top.activeElement, p);
});

test("a blur listener that moves focus wins over window focus()", () => {
  const { windows, p, d, documents } = setup();
  p.focus();
  p.onblur = () => d.focus();
  windows.f.focus();
  assert.equal(documents.top.activeElement, d);
  assert.equal(documents.f.hasFocus(), false);
});

test("window focus() still asks the host to focus a native window", () => {
  const global = {};
  const document = installDOM(global, undefined, { url: "http://app.test/entry" });
  const calls = [];
  global.focus = () => calls.push("host");
  installFrames(global, document, () => { throw new Error("no frames"); }, () => {});
  global.focus();
  assert.deepEqual(calls, ["host"]);
});
