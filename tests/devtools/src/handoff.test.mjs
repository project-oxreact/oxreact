// SPDX-License-Identifier: MIT
// The hook hand-off between `@oxreact/dom`'s minimal hook (which feeds the
// forced-layout detector) and the React DevTools prelude, in a plain Node VM
// with a stand-in backend. It runs the prelude template the CLI uses. The
// real backend, in the real runtime, is covered by devtools.test.mjs.

import assert from "node:assert/strict";
import fs from "node:fs";
import test from "node:test";
import vm from "node:vm";
import { fileURLToPath } from "node:url";

const template = fs.readFileSync(
  fileURLToPath(new URL("../../../crates/oxreact-cli/src/react_devtools_prelude.js", import.meta.url)),
  "utf8",
);

// What the real backend does: `initialize()` installs its hook unless a hook
// already exists (react-devtools-core's installHook returns early).
const standIn = `
  module.exports = {
    initialize() {
      if (globalThis.__REACT_DEVTOOLS_GLOBAL_HOOK__) return;
      var renderers = new Map();
      globalThis.__REACT_DEVTOOLS_GLOBAL_HOOK__ = {
        renderers,
        rendererInterfaces: new Map(),
        inject(internals) { var id = renderers.size + 1; renderers.set(id, internals); return id; },
      };
    },
    connectToDevTools(options) { globalThis.__connected = options; },
  };`;

function run(setup) {
  const context = vm.createContext({});
  context.globalThis = context;
  vm.runInContext(setup, context);
  const script = template
    .replace("{{VERSION}}", "8.0.0")
    .replace("{{CONNECT}}", JSON.stringify({ host: "127.0.0.1", port: 8097 }))
    .replace("{{BACKEND}}", standIn);
  vm.runInContext(script, context);
  return context;
}

// Values from the VM have its own Array prototype; compare plain copies.
const calls = (context) => JSON.parse(JSON.stringify(context.__calls));

// `@oxreact/dom`'s minimal hook, as render-hook.ts installs it.
const minimal = `
  globalThis.__calls = [];
  (function () {
    var renderers = new Map();
    var marker = { injectListeners: [function (id, internals) { globalThis.__calls.push([id, internals.name]); }] };
    globalThis.__REACT_DEVTOOLS_GLOBAL_HOOK__ = {
      __oxreactHook: marker,
      renderers: renderers,
      inject(internals) {
        var id = renderers.size + 1;
        renderers.set(id, internals);
        marker.injectListeners.forEach(function (each) { each(id, internals); });
        return id;
      },
    };
  })();`;

test("with no hook before it, the backend's hook is installed and connected", () => {
  const context = run("");
  const hook = context.__REACT_DEVTOOLS_GLOBAL_HOOK__;
  assert.ok(hook.rendererInterfaces, "the backend's hook");
  assert.equal(hook.__oxreactHook, undefined);
  assert.deepEqual({ ...context.__connected }, { host: "127.0.0.1", port: 8097 });
  assert.equal(context.module, undefined, "the UMD wrapper's module does not leak");
  assert.equal(hook.inject({ name: "a" }), 1);
});

test("the minimal hook is replaced and its listeners still hear every renderer", () => {
  const context = run(minimal);
  const hook = context.__REACT_DEVTOOLS_GLOBAL_HOOK__;
  assert.ok(hook.rendererInterfaces, "the backend's hook replaced the minimal one");
  assert.equal(hook.__oxreactHook, undefined);
  assert.equal(hook.inject({ name: "react-dom" }), 1);
  assert.equal(hook.inject({ name: "second" }), 2);
  assert.deepEqual(calls(context), [
    [1, "react-dom"],
    [2, "second"],
  ]);
});

test("renderers injected before the prelude are replayed to the listeners", () => {
  const context = run(`${minimal}\n globalThis.__REACT_DEVTOOLS_GLOBAL_HOOK__.inject({ name: "early" }); globalThis.__calls.length = 0;`);
  // The replay happens once, with the id the minimal hook gave.
  assert.deepEqual(calls(context), [[1, "early"]]);
  context.__REACT_DEVTOOLS_GLOBAL_HOOK__.inject({ name: "late" });
  assert.deepEqual(calls(context), [
    [1, "early"],
    [1, "late"],
  ]);
});

test("a listener that throws does not break the renderer's inject", () => {
  const context = run(`${minimal}\n globalThis.__REACT_DEVTOOLS_GLOBAL_HOOK__.__oxreactHook.injectListeners.unshift(function () { throw new Error("boom"); });`);
  assert.equal(context.__REACT_DEVTOOLS_GLOBAL_HOOK__.inject({ name: "x" }), 1);
  assert.deepEqual(calls(context), [[1, "x"]]);
});

test("a window opened by another is left alone, so the frontend keeps the first window's tree", () => {
  for (const setup of [`globalThis.opener = {};`, `globalThis.name = "editor";`]) {
    const context = run(setup);
    assert.equal(context.__REACT_DEVTOOLS_GLOBAL_HOOK__, undefined, setup);
    assert.equal(context.__connected, undefined, setup);
  }
  // A window without either is the primary one.
  assert.deepEqual({ ...run(`globalThis.opener = null; globalThis.name = "";`).__connected }, { host: "127.0.0.1", port: 8097 });
});

test("the host's word on which window is primary wins over opener and name", () => {
  // A `noopener` window has no opener and no name, and is still not the first.
  for (const setup of [`globalThis.opener = null; globalThis.name = ""; globalThis.__oxreact = { primaryWindow: false };`]) {
    const context = run(setup);
    assert.equal(context.__REACT_DEVTOOLS_GLOBAL_HOOK__, undefined, setup);
    assert.equal(context.__connected, undefined, setup);
  }
  const primary = run(`globalThis.opener = null; globalThis.name = ""; globalThis.__oxreact = { primaryWindow: true };`);
  assert.deepEqual({ ...primary.__connected }, { host: "127.0.0.1", port: 8097 });
});

test("a hook someone else installed is left alone and the backend still connects", () => {
  // Vite's React plugin and the browser extension install their own; the
  // backend's installHook returns without replacing it.
  const context = run(`globalThis.__REACT_DEVTOOLS_GLOBAL_HOOK__ = { inject() { return 9; } };`);
  assert.equal(context.__REACT_DEVTOOLS_GLOBAL_HOOK__.inject({}), 9);
  assert.deepEqual({ ...context.__connected }, { host: "127.0.0.1", port: 8097 });
});
