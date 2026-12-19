// SPDX-License-Identifier: MIT
// The React side of the hot-loop measurement: upstream React and react-dom
// (production build) on @oxreact/dom under Node's V8, clicking one button
// N times. Each click is `element.click()` inside flushSync, so React's
// render and commit and @oxreact/dom's journal encoding finish within the
// timed region: the work the compiled runtime's dispatch replaces. The
// engine's apply, layout and paint are not included on either side here
// (`oxreact-roots-app --bench` reports them separately for the native app).
//
//   node tests/aot/roots/bench-react.mjs --module <App.tsx> --export <name>
//        --target <data-testid> [--clicks 2000] [--warmup 200]

import { createRequire } from "node:module";
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";

process.env.NODE_ENV = "production";
const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, "../../..");
const args = Object.fromEntries(
  process.argv.slice(2).reduce((pairs, value, i, all) => (i % 2 === 0 ? [...pairs, [value.slice(2), all[i + 1]]] : pairs), []),
);
for (const k of ["module", "export", "target"]) if (!args[k]) throw new Error(`--${k} is required`);
const clicks = Number(args.clicks ?? 2000);
const warmup = Number(args.warmup ?? 200);

const require = createRequire((process.env.OXREACT_REACT_DIR ?? repo) + "/");
const ts = createRequire(repo + "/")("typescript");
const { bootstrapDocument, installDocumentBindings, installDOM } = await import("@oxreact/dom");
const { RECORD_BYTES, Journal } = await import("@oxreact/dom/journal");

let records = 0;
let batches = 0;
const journal = new Journal((buffer) => {
  const n = new DataView(buffer).getUint32(0, true) / RECORD_BYTES;
  records += n;
  batches++;
  return n;
});
const document = bootstrapDocument(journal, 1, 0, []);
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
container.id = "root";
journal.flush();

const React = require("react");
const { createRoot } = require("react-dom/client");
const { flushSync } = require("react-dom");
const source = readFileSync(resolve(args.module), "utf8");
const { outputText } = ts.transpileModule(source, {
  fileName: resolve(args.module),
  compilerOptions: { jsx: ts.JsxEmit.ReactJSX, module: ts.ModuleKind.CommonJS, target: ts.ScriptTarget.ES2022 },
});
const exports = {};
new Function("require", "exports", "module", outputText)((s) => (s.endsWith(".css") ? {} : require(s)), exports, { exports });
const root = createRoot(container);
flushSync(() => root.render(React.createElement(exports[args.export])));
journal.flush();

function find(node) {
  for (let child = node.firstElementChild; child !== null; child = child.nextElementSibling) {
    if (child.getAttribute("data-testid") === args.target) return child;
    const found = find(child);
    if (found !== null) return found;
  }
  return null;
}
const click = () => {
  const target = find(container);
  if (target === null) throw new Error(`no element with data-testid ${args.target}`);
  flushSync(() => target.click());
  journal.flush();
};
for (let i = 0; i < warmup; i++) click();
records = 0;
batches = 0;
const started = process.hrtime.bigint();
for (let i = 0; i < clicks; i++) click();
const elapsed = Number(process.hrtime.bigint() - started) / 1e3;
process.stdout.write(`${JSON.stringify({
  engine: `react@${require("react/package.json").version} on @oxreact/dom, Node ${process.version}`,
  clicks,
  warmup,
  target: args.target,
  perClickUs: elapsed / clicks,
  recordsPerClick: records / clicks,
  batchesPerClick: batches / clicks,
})}\n`);
