// SPDX-License-Identifier: MIT
// Replays a native session's input log through upstream React and
// react-dom (production build) on @oxreact/dom: the same document (the
// pack's own document.bin batches), the same input messages delivered to
// @oxreact/dom's own InputController (hover, press, focus, click and key
// handling), and checkpoints at the same points. The Rust side compares
// the result with the native trace, element state and focus included.
//
//   node tests/aot/roots/react-replay.mjs --module <App.tsx> --export <name>
//        --recording <native.json> [--out <trace.json>]
//
// Each input message's target is the native hit test's node, named by its
// child positions from the document, which this document shares until the
// root mounts and React's tree matches the compiled one.
//
// Known difference: Node has no synchronous microtask checkpoint, so React
// commits a click's update after the controller's whole pointerup task
// rather than after each listener. Final documents at checkpoints are
// compared, not record order within a task.

import { readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, resolve } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

process.env.NODE_ENV = "production";

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, "../../..");

function parseArgs(argv) {
  const args = {};
  for (let i = 0; i < argv.length; i += 2) {
    if (!argv[i].startsWith("--") || argv[i + 1] === undefined) throw new Error(`bad argument ${argv[i]}`);
    args[argv[i].slice(2)] = argv[i + 1];
  }
  for (const k of ["module", "export", "recording"]) {
    if (!args[k]) throw new Error(`--${k} is required`);
  }
  return args;
}

const args = parseArgs(process.argv.slice(2));
const require = createRequire((process.env.OXREACT_REACT_DIR ?? repo) + "/");
const ts = createRequire(repo + "/")("typescript");

const dom = await import("@oxreact/dom");
const { bootstrapDocument, installDocumentBindings, installDOM, installInput, runFocusFixup } = dom;
const { RECORD_BYTES, Journal } = await import("@oxreact/dom/journal");
// nodeId is internal to the package; load it from the same module instance.
const { nodeId } = await import(pathToFileURL(resolve(repo, "packages/@oxreact/dom/dist/document.js")).href);

const recording = JSON.parse(readFileSync(resolve(args.recording), "utf8"));
const native = recording.trace;

/** A journal batch (header, records, string offsets, UTF-16 units) as bootstrapDocument takes it. */
function decodeBatch(hexText) {
  const bytes = Buffer.from(hexText, "hex");
  const buffer = bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength);
  const view = new DataView(buffer);
  const recordBytes = view.getUint32(0, true);
  const count = view.getUint32(4, true);
  const records = buffer.slice(16, 16 + recordBytes);
  const offsets = 16 + recordBytes;
  const units = offsets + (count + 1) * 4;
  const strings = [];
  for (let i = 0; i < count; i++) {
    const start = view.getUint32(offsets + i * 4, true);
    const end = view.getUint32(offsets + (i + 1) * 4, true);
    let text = "";
    for (let u = start; u < end; u++) text += String.fromCharCode(view.getUint16(units + u * 2, true));
    strings.push(text);
  }
  return [records, strings];
}

const hex = (buffer, length) => Buffer.from(buffer, 0, length).toString("hex");
let pending = [];
const journal = new Journal((buffer, length) => {
  pending.push(hex(buffer, length));
  return new DataView(buffer).getUint32(0, true) / RECORD_BYTES;
});
const document = bootstrapDocument(journal, native.document, 0, native.prelude.map(decodeBatch));
installDOM(globalThis, document);
globalThis.window = globalThis;
installDocumentBindings(globalThis, document, {
  parseFragment() { return []; },
  query() { return { x: 0, y: 0, width: 0, height: 0 }; },
  layoutGeneration() { return 1; },
  scrollOffset() { return { left: 0, top: 0 }; },
  queryNumber() { return 0; },
  postTask(callback) { setImmediate(callback); },
});
const dispatch = installInput(document, { os: "linux", inputResult() {}, postTask(callback) { setImmediate(callback); } });
journal.flush();
if (pending.length !== 0) throw new Error("bootstrapping wrote records");

/** The node at a native path ("2/1/0": child positions from the document). */
function at(path) {
  let node = document;
  for (const index of path.split("/").map(Number)) {
    node = node?.childNodes[index];
  }
  if (node === undefined || node === null) throw new Error(`no node at ${path}`);
  return node;
}

// Selector matching is the engine's job in @oxreact/dom; walk the tree.
const container = (function find(node) {
  if (nodeId(node) === native.container) return node;
  for (let child = node.firstChild; child !== null; child = child.nextSibling) {
    const found = find(child);
    if (found !== null) return found;
  }
  return null;
})(document);
if (container === null) throw new Error(`no container ${native.container}`);

const React = require("react");
const { createRoot } = require("react-dom/client");
const { flushSync } = require("react-dom");
const reactVersion = require("react/package.json").version;
const reactDomVersion = require("react-dom/package.json").version;

const modulePath = resolve(args.module);
const source = readFileSync(modulePath, "utf8");
const { outputText } = ts.transpileModule(source, {
  fileName: modulePath,
  compilerOptions: { jsx: ts.JsxEmit.ReactJSX, module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
});
const exports = {};
new Function("require", "exports", "module", outputText)((spec) => (spec.endsWith(".css") ? {} : require(spec)), exports, { exports });
const Component = exports[args.export];
if (typeof Component !== "function") throw new Error(`no export ${args.export} in ${args.module}`);

const turn = () => new Promise((done) => setImmediate(done));
const checkpoints = [];
async function settle() {
  await turn();
  runFocusFixup(document);
  journal.flush();
}
async function checkpoint(name) {
  await settle();
  checkpoints.push({ name, batches: pending, html: container.innerHTML });
  pending = [];
}

let failure;
const root = createRoot(container, { onUncaughtError(error) { failure = error; } });
flushSync(() => root.render(React.createElement(React.StrictMode, null, React.createElement(Component))));

const modifiers = (m = {}) => ({ shiftKey: !!m.shift, ctrlKey: !!m.ctrl, altKey: !!m.alt, metaKey: !!m.meta });
let time = 1000;
let id = 0;
for (const message of recording.input) {
  time += 16;
  if (message.type === "checkpoint") {
    await checkpoint(message.name);
  } else if (message.type === "unmount") {
    root.unmount();
  } else if (message.type === "pointer") {
    const target = message.target === null ? 0 : nodeId(at(message.target));
    dispatch({
      id: ++id, type: `pointer${message.kind}`, target, related: 0, time, cancelable: message.kind !== "move",
      fields: {
        pointerType: "mouse", pointerId: 1, isPrimary: true, button: message.button, buttons: message.buttons,
        x: message.x, y: message.y, pressure: message.buttons === 0 ? 0 : 0.5, samples: [], boundaryUpdate: message.boundary === true,
        ...modifiers(),
      },
    });
    await settle();
  } else if (message.type === "key") {
    dispatch({
      id: ++id, type: message.down ? "keydown" : "keyup", target: 0, related: 0, time, cancelable: true,
      fields: { key: message.key, code: message.code, location: 0, repeat: false, isComposing: false, ...modifiers(message.modifiers) },
    });
    await settle();
  } else {
    throw new Error(`unknown input message ${JSON.stringify(message)}`);
  }
}

if (failure !== undefined) throw failure;
const trace = {
  engine: `react@${reactVersion}+react-dom@${reactDomVersion} on @oxreact/dom input (NODE_ENV=production)`,
  prelude: native.prelude,
  document: native.document,
  container: native.container,
  checkpoints,
};
const text = JSON.stringify(trace);
if (args.out) writeFileSync(args.out, text);
else process.stdout.write(text);
