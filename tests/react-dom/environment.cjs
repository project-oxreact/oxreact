// SPDX-License-Identifier: MIT

const { resolve } = require("node:path");
const { Script, runInContext } = require("node:vm");
const { buildSync } = require("esbuild");
const nodeEnvironment = require(require.resolve("jest-environment-node", {
  paths: [process.env.SQUARK_REACT_SOURCE ?? process.cwd()],
}));
// Jest 28 and later export the class by name; Jest 26 (React 18.3) exports it.
const TestEnvironment = nodeEnvironment.TestEnvironment ?? nodeEnvironment;
const dist = resolve(__dirname, "../../packages/@strange-quark/dom/dist");

// The Node globals Jest 28 and later leave out of the test realm.
const denyList = new Set(["GLOBAL", "root", "global", "globalThis", "Buffer", "ArrayBuffer", "Uint8Array", "jest-symbol-do-not-touch"]);

/**
 * Jest 28 and later give the test realm a lazy copy of every Node global it
 * lacks, so the 19.x lanes see Node's navigator and performance, among
 * others, before squark-dom installs over them. Jest 26, which React 18.3
 * pins, copies only a few, so this gives its realm the same copies and every
 * lane starts from the same globals.
 */
function copyNodeGlobals(realm) {
  const own = new Set(Object.getOwnPropertyNames(realm));
  for (const key of Object.getOwnPropertyNames(globalThis)) {
    if (own.has(key) || denyList.has(key)) continue;
    const { enumerable } = Object.getOwnPropertyDescriptor(globalThis, key);
    const settle = value => Object.defineProperty(realm, key, { configurable: true, enumerable, value, writable: true });
    Object.defineProperty(realm, key, {
      configurable: true,
      enumerable,
      get() { const value = globalThis[key]; settle(value); return value; },
      set: settle,
    });
  }
}

let script;

/**
 * squark-dom's compiled ESM as one classic script that evaluates to the
 * package's exports. Each Jest test file runs it in its own realm. A module
 * graph in a vm context would need --experimental-vm-modules, and with that
 * flag Node gives every script Jest compiles its own dynamic-import options,
 * which bypasses V8's compilation cache: React's suites, which reset their
 * modules before each test, then run about ten times slower.
 */
function squarkDomScript() {
  if (script === undefined) {
    const entry = resolve(dist, "index.js");
    let bundle;
    try {
      bundle = buildSync({
        entryPoints: [entry], bundle: true, write: false, format: "iife", globalName: "squarkDom",
        platform: "neutral", target: "esnext", keepNames: true, logLevel: "silent",
      });
    } catch (error) {
      throw new Error("Build squark-dom with npm run build --workspace @strange-quark/dom", { cause: error });
    }
    // Module code is strict; esbuild's script output leaves that to the caller.
    const source = `(function () {\n"use strict";\n${bundle.outputFiles[0].text}\nreturn squarkDom;\n})()`;
    script = new Script(source, { filename: entry });
  }
  return script;
}

module.exports = class SquarkDomEnvironment extends TestEnvironment {
  constructor(config, context) {
    super(config, context);
    if (nodeEnvironment.TestEnvironment === undefined) copyNodeGlobals(this.global);
  }

  async setup() {
    await super.setup();
    const context = this.getVmContext();
    const dom = squarkDomScript().runInContext(context);

    const global = runInContext("globalThis", context);
    dom.installDOM(global, undefined, { url: "http://localhost/" });
    const timing = {};
    const host = {
      now: () => global.performance.now(),
      armTimer() {},
      queueMicrotask: callback => global.queueMicrotask(callback),
      postTask: callback => global.setImmediate(callback),
      cloneMessage: value => structuredClone(value),
    };
    const frames = dom.installTiming(timing, host);
    global.MessageChannel = timing.MessageChannel;
    global.MessagePort = timing.MessagePort;
    global.MessageEvent = timing.MessageEvent;
    const rendered = () => {
      frames.beginFrame();
      const time = host.now();
      for (let next = frames.nextAnimation(); next !== undefined; next = frames.nextAnimation()) next(time);
    };
    let frame = null;
    global.requestAnimationFrame = callback => {
      const handle = timing.requestAnimationFrame(callback);
      frame ??= global.setTimeout(() => {
        frame = null;
        rendered();
      }, 16);
      return handle;
    };
    global.cancelAnimationFrame = timing.cancelAnimationFrame;
    this.clearFrame = () => { if (frame !== null) global.clearTimeout(frame); };
  }

  async teardown() {
    this.clearFrame?.();
    await super.teardown();
  }
};
