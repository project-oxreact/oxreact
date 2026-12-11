// SPDX-License-Identifier: MIT
// Runs React against a fake engine with forced-layout detection on and prints
// the warnings as JSON. The test runs it under NODE_ENV=development and
// production; OXREACT_REACT_DIR picks another React install to require from.

import { createRequire } from "node:module";
import { bootstrapDocument, installDocumentBindings, installDOM } from "@oxreact/dom";
import { RECORD_BYTES, TracingJournal } from "@oxreact/dom/journal";

const require = createRequire((process.env.OXREACT_REACT_DIR ?? process.cwd()) + "/");
const warnings = [];
console.warn = (text) => warnings.push(String(text));
const mode = process.env.OXREACT_HOOK_MODE ?? "none"; // none | devtools-first

const state = { dirty: false, generation: 1 };
const document = bootstrapDocument(new TracingJournal((buffer) => {
  state.dirty = true;
  return new DataView(buffer).getUint32(0, true) / RECORD_BYTES;
}), 1, 0, []);
installDOM(globalThis, document);
globalThis.window = globalThis;
const html = document.appendChild(document.createElement("html"));
html.append(document.createElement("head"), html.appendChild(document.createElement("body")));

// A DevTools hook that was there first, as another tool's would be.
const injected = [];
if (mode === "devtools-first") {
  globalThis.__REACT_DEVTOOLS_GLOBAL_HOOK__ = {
    supportsFiber: true, renderers: new Map(),
    inject(internals) { injected.push(internals); return injected.length; },
    onCommitFiberRoot() {}, onCommitFiberUnmount() {}, onPostCommitFiberRoot() {}, checkDCE() {},
  };
}
installDocumentBindings(globalThis, document, {
  parseFragment() { return []; },
  query() {
    if (state.dirty) { state.dirty = false; state.generation++; }
    return { x: 0, y: 0, width: 10, height: 10 };
  },
  layoutGeneration() { return state.generation; },
  scrollOffset() { return { left: 0, top: 0 }; },
  queryNumber() { return 0; },
  postTask(callback) { queueMicrotask(callback); },
});
const hookKind = globalThis.__REACT_DEVTOOLS_GLOBAL_HOOK__?.__oxreactHook === undefined ? "foreign" : "minimal";

const React = require("react");
const { createRoot } = require("react-dom/client");
const { flushSync } = require("react-dom");
const box = document.body.appendChild(document.createElement("div"));
box.getBoundingClientRect();
warnings.length = 0;

function Probe() {
  box.setAttribute("data-render", String(Math.random()));
  box.getBoundingClientRect();
  return React.createElement("i", null, "probe");
}
function Measure() {
  React.useLayoutEffect(() => {
    box.setAttribute("data-effect", String(Math.random()));
    box.getBoundingClientRect();
  });
  return React.createElement("b", null, "measure");
}
class Klass extends React.Component {
  render() {
    box.setAttribute("data-class", "1");
    box.getBoundingClientRect();
    return React.createElement("u", null, "class");
  }
}
const root = createRoot(document.body.appendChild(document.createElement("div")));
flushSync(() => root.render(React.createElement(React.Fragment, null,
  React.createElement(Probe), React.createElement(Measure), React.createElement(Klass))));
await new Promise((resolve) => setTimeout(resolve, 20));
console.log(JSON.stringify({
  react: require("react/package.json").version,
  env: process.env.NODE_ENV ?? "development",
  hookKind,
  foreignSaw: injected.length,
  warnings: warnings.map((text) => text.split("\n")[0]),
}));
