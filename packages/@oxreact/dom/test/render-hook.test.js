// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import test from "node:test";
import { bootstrapDocument, installDocumentBindings, installDOM } from "@oxreact/dom";
import { Journal, RECORD_BYTES, TracingJournal } from "@oxreact/dom/journal";
import { createRenderProbe, installRenderSignal } from "../dist/render-hook.js";

const HOOK = "__REACT_DEVTOOLS_GLOBAL_HOOK__";
const fixture = new URL("./fixtures/forced-layout-react.mjs", import.meta.url).pathname;

// Internals shaped like what React passes to inject.
function internals(initial = null) {
  const ref = { H: initial };
  return { ref, value: { currentDispatcherRef: ref, getCurrentFiber: () => ({ type: { name: "Card" } }) } };
}
const hooks = () => ({ useState() {}, useEffect() {} });
const contextOnly = () => { const throws = () => {}; return { useState: throws, useEffect: throws }; };

test("only a hooks dispatcher means a component is rendering", () => {
  const probe = createRenderProbe();
  const { ref, value } = internals();
  probe.add(value);
  assert.equal(probe.inRender(), false, "null before the first render");
  ref.H = hooks();
  assert.equal(probe.inRender(), true);
  assert.equal(probe.component(), "Card");
  ref.H = contextOnly();
  assert.equal(probe.inRender(), false, "React leaves the throwing dispatcher between renders");
  assert.equal(probe.component(), undefined);
});

test("React 18's dispatcher lives in `current`", () => {
  const probe = createRenderProbe();
  const ref = { current: null };
  probe.add({ currentDispatcherRef: ref });
  ref.current = hooks();
  assert.equal(probe.inRender(), true);
  assert.equal(probe.component(), undefined, "no fiber to ask in a production build");
});

test("internals without a dispatcher never claim a render", () => {
  const probe = createRenderProbe();
  probe.add({});
  probe.add(null);
  probe.add("x");
  assert.equal(probe.inRender(), false);
});

test("with no DevTools hook a minimal marked one is installed and renderers reach the probe", () => {
  const global = {};
  const seen = [];
  installRenderSignal(global, { add: (value) => seen.push(value) });
  const hook = global[HOOK];
  assert.ok(Array.isArray(hook.__oxreactHook.injectListeners));
  assert.equal(hook.supportsFiber, true);
  assert.equal(hook.inject("a"), 1);
  assert.equal(hook.inject("b"), 2);
  assert.deepEqual(seen, ["a", "b"]);
  assert.deepEqual([...hook.renderers.keys()], [1, 2]);
});

test("a hook that was there first is wrapped, renderers it already holds included", () => {
  const seen = [];
  const calls = [];
  const hook = { renderers: new Map([[7, "early"]]), inject(value) { calls.push(value); return 9; } };
  const global = { [HOOK]: hook };
  installRenderSignal(global, { add: (value) => seen.push(value) });
  assert.equal(global[HOOK], hook);
  assert.equal(hook.__oxreactHook, undefined, "a foreign hook is not marked");
  assert.equal(hook.inject("late"), 9);
  assert.deepEqual(calls, ["late"]);
  assert.deepEqual(seen, ["early", "late"]);
});

test("the DevTools prelude can take the listeners, replace the hook and keep the signal", () => {
  const global = {};
  const seen = [];
  installRenderSignal(global, { add: (value) => seen.push(value) });
  // What the prelude does: find the marker, take its listeners, delete the
  // hook, install the real one and call the listeners after its own inject.
  const { injectListeners } = global[HOOK].__oxreactHook;
  delete global[HOOK];
  const real = { renderers: new Map(), inject(value) { this.renderers.set(this.renderers.size + 1, value); return this.renderers.size; } };
  const own = real.inject;
  real.inject = function (value) {
    const id = own.call(this, value);
    for (const listener of injectListeners) listener(id, value);
    return id;
  };
  global[HOOK] = real;
  real.inject("renderer");
  assert.deepEqual(seen, ["renderer"]);
});

function runReact(env, mode) {
  const out = execFileSync(process.execPath, [fixture], {
    env: { ...process.env, NODE_ENV: env, OXREACT_HOOK_MODE: mode },
    cwd: new URL("..", import.meta.url).pathname,
    encoding: "utf8",
  });
  return JSON.parse(out.trim().split("\n").at(-1));
}

for (const mode of ["none", "devtools-first"]) {
  test(`React ${mode === "none" ? "alone" : "after another DevTools hook"}: a read during render is its own kind, in dev and prod`, () => {
    const dev = runReact("development", mode);
    assert.equal(dev.hookKind, mode === "none" ? "minimal" : "foreign");
    assert.equal(dev.foreignSaw, mode === "none" ? 0 : 1, "the other hook still sees React");
    assert.match(dev.warnings[0], /^Forced synchronous layout during render of Probe:/);
    const plain = dev.warnings.slice(1);
    assert.equal(plain.length, 2, "a layout effect and a class render are plain forced layouts");
    assert.ok(plain.every((line) => line.startsWith("Forced synchronous layout: ")));

    const prod = runReact("production", mode);
    assert.match(prod.warnings[0], /^Forced synchronous layout during render:/, "production React has no names but the signal works");
    assert.equal(prod.warnings.length, 3);
  });
}

test("the hook is installed with detection on and not with it off", () => {
  const install = (journal) => {
    const global = {};
    const document = bootstrapDocument(journal, 1, 0, []);
    installDOM(global, document);
    installDocumentBindings(global, document, {
      parseFragment() { return []; },
      query() { return {}; },
      layoutGeneration() { return 1; },
      scrollOffset() { return { left: 0, top: 0 }; },
      queryNumber() { return 0; },
      postTask(callback) { queueMicrotask(callback); },
    });
    return global[HOOK];
  };
  const sink = (buffer) => new DataView(buffer).getUint32(0, true) / RECORD_BYTES;
  assert.equal(install(new Journal(sink)), undefined);
  assert.ok(install(new TracingJournal(sink)).__oxreactHook);
});
