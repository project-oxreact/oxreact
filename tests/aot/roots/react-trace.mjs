// SPDX-License-Identifier: MIT
// Records the journal that upstream React and react-dom (production build)
// produce through @oxreact/dom for a root component and an interaction
// script. The compiled-root runtime replays the same script and the Rust
// side compares the two documents checkpoint by checkpoint.
//
//   node tests/aot/roots/react-trace.mjs --module <App.tsx> --export <name>
//        --container <id> --script <script.json> [--out <trace.json>]
//
// The component source is transpiled with TypeScript (react-jsx) and run
// unmodified. OXREACT_REACT_DIR selects another React install.

import { readFileSync, writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

process.env.NODE_ENV = "production";

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, "../../..");

function parseArgs(argv) {
  const args = {};
  for (let i = 0; i < argv.length; i += 2) {
    if (!argv[i].startsWith("--") || argv[i + 1] === undefined) throw new Error(`bad argument ${argv[i]}`);
    args[argv[i].slice(2)] = argv[i + 1];
  }
  for (const k of ["module", "export", "container", "script"]) {
    if (!args[k]) throw new Error(`--${k} is required`);
  }
  return args;
}

const args = parseArgs(process.argv.slice(2));
const require = createRequire((process.env.OXREACT_REACT_DIR ?? repo) + "/");
const ts = createRequire(repo + "/")("typescript");

const { bootstrapDocument, installDocumentBindings, installDOM } = await import("@oxreact/dom");
const { RECORD_BYTES, Journal } = await import("@oxreact/dom/journal");

const hex = (buffer, length) => Buffer.from(buffer, 0, length).toString("hex");
let pending = [];
const journal = new Journal((buffer, length) => {
  pending.push(hex(buffer, length));
  return new DataView(buffer).getUint32(0, true) / RECORD_BYTES;
});
const DOCUMENT_ID = 1;
const document = bootstrapDocument(journal, DOCUMENT_ID, 0, []);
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
const html = document.appendChild(document.createElement("html"));
html.appendChild(document.createElement("head"));
const body = html.appendChild(document.createElement("body"));
const container = body.appendChild(document.createElement("div"));
container.id = args.container;
journal.flush();
const prelude = pending;
pending = [];

const React = require("react");
const { createRoot } = require("react-dom/client");
const { flushSync } = require("react-dom");
const reactVersion = require("react/package.json").version;
const reactDomVersion = require("react-dom/package.json").version;

// Transpile and load the component module unmodified.
const modulePath = resolve(args.module);
const source = readFileSync(modulePath, "utf8");
const { outputText } = ts.transpileModule(source, {
  fileName: modulePath,
  compilerOptions: { jsx: ts.JsxEmit.ReactJSX, module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
});
const moduleRequire = (spec) => {
  if (spec.endsWith(".css")) return {};
  return require(spec);
};
const exports = {};
new Function("require", "exports", "module", outputText)(moduleRequire, exports, { exports });
const Component = exports[args.export];
if (typeof Component !== "function") throw new Error(`no export ${args.export} in ${args.module}`);

const script = JSON.parse(readFileSync(resolve(args.script), "utf8"));
const checkpoints = [];
const turn = () => new Promise((done) => setImmediate(done));
async function checkpoint(name) {
  await turn();
  journal.flush();
  checkpoints.push({ name, batches: pending, html: container.innerHTML });
  pending = [];
}

// Selector matching is the engine's job in @oxreact/dom; walk the tree.
function findTestId(node, id) {
  for (let child = node.firstElementChild; child !== null; child = child.nextElementSibling) {
    if (child.getAttribute("data-testid") === id) return child;
    const found = findTestId(child, id);
    if (found !== null) return found;
  }
  return null;
}

let failure;
const root = createRoot(container, { onUncaughtError(error) { failure = error; } });
flushSync(() => root.render(React.createElement(React.StrictMode, null, React.createElement(Component))));
await checkpoint("mount");
for (const step of script.steps) {
  if (step.op === "click") {
    for (let i = 0; i < (step.repeat ?? 1); i++) {
      const target = findTestId(container, step.target);
      if (target === null) throw new Error(`no element with data-testid ${step.target}`);
      target.click();
      // A discrete event's sync work runs in a microtask; let it finish.
      await turn();
      journal.flush();
    }
  } else if (step.op === "checkpoint") {
    await checkpoint(step.name);
  } else if (step.op === "unmount") {
    root.unmount();
    await checkpoint("unmount");
  } else {
    throw new Error(`unknown step ${JSON.stringify(step)}`);
  }
}

if (failure !== undefined) throw failure;
const trace = {
  engine: `react@${reactVersion}+react-dom@${reactDomVersion} on @oxreact/dom (NODE_ENV=production)`,
  prelude,
  document: DOCUMENT_ID,
  container: 0,
  checkpoints,
};
const text = JSON.stringify(trace);
if (args.out) writeFileSync(args.out, text);
else process.stdout.write(text);
