// SPDX-License-Identifier: MIT
// Live receiver differential for the unchanged virtual-list app. Use a compact
// template built with --features uiir and an ordinary developer template.
// timeout 180s node tests/aot/uiir/host.mjs --binary <uiir> --default-binary <plain> \
//   --pack <virtual-list.oxpak> [--pixels] [--out target/aot/uiir-host]
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";

const { values } = parseArgs({
  options: {
    binary: { type: "string" },
    "default-binary": { type: "string" },
    pack: { type: "string" },
    plan: { type: "string", default: fileURLToPath(new URL("virtual-list-rows.uiir", import.meta.url)) },
    out: { type: "string", default: "target/aot/uiir-host" },
    pixels: { type: "boolean" },
  },
});
assert.ok(values.binary && values.pack && values["default-binary"],
  "specify --binary, --default-binary and --pack");
const plan = path.resolve(values.plan);
const pack = path.resolve(values.pack);
fs.mkdirSync(values.out, { recursive: true });
const out = fs.mkdtempSync(path.resolve(values.out, "live-"));
const corrupt = path.join(out, "truncated.uiir");
// A truncated version 1 header. No module data comes from the app.
fs.writeFileSync(corrupt, Buffer.from("OXUIIR\x00\x01\x01\x00", "binary"));

// These functions run in the app realm. Assign stable test IDs to DOM objects
// to detect differences in replacement order, even for identical text.
function observe() {
  const ids = new WeakMap();
  let next = 0;
  const id = (node) => {
    if (!ids.has(node)) ids.set(node, ++next);
    return ids.get(node);
  };
  const changes = [];
  const observer = new MutationObserver((records) => {
    for (const r of records) {
      changes.push([r.type, id(r.target), r.attributeName, r.oldValue,
        Array.from(r.addedNodes, id), Array.from(r.removedNodes, id)]);
    }
  });
  observer.observe(document.querySelector("main"), {
    childList: true, attributes: true, attributeOldValue: true,
    characterData: true, characterDataOldValue: true, subtree: true,
  });
  globalThis.listProbe = { id, changes };
  return Object.keys(__oxreact).filter((k) => /uiir/i.test(k));
}

function snapshot() {
  const { id, changes } = globalThis.listProbe;
  const box = document.querySelector('[data-testid="scroll-container"]');
  const rect = (el) => {
    const r = el.getBoundingClientRect();
    return [r.x, r.y, r.width, r.height];
  };
  const [x, y] = rect(box);
  const hit = document.elementFromPoint(x + 90, y + 20).closest("[data-index]");
  return {
    top: box.scrollTop, height: box.scrollHeight, box: rect(box),
    hit: Number(hit.dataset.index), active: document.activeElement.tagName,
    first: document.querySelector('[data-testid="first-visible-row"]').textContent,
    rows: Array.from(box.querySelectorAll("[data-index]"), (el) => [
      Number(el.dataset.index), id(el), el.textContent, rect(el), getComputedStyle(el).backgroundColor,
    ]),
    changes: changes.splice(0),
  };
}

const steps = [];
const marks = new Map();
function mark(name, step) {
  marks.set(name, steps.length);
  steps.push(step);
}
function checkpoint(name) {
  steps.push({ wait: 35 });
  mark(name, { eval: "(" + snapshot + ")()" });
  mark(name + "-accessibility", { a11y: true });
  if (values.pixels) steps.push({ screenshot: name + ".png" });
}
function wheel(count, delta) {
  for (let i = 0; i < count; ++i) steps.push({ wheel: [360, 241, 0, delta] }, { wait: 12 });
}

const scroller = 'document.querySelector(\'[data-testid="scroll-container"]\')';
steps.push({ wait: 40 });
mark("hooks", { eval: "(" + observe + ")()" });
checkpoint("top");
wheel(24, 400);
checkpoint("scrolled");
steps.push({ resize: [660, 640] });
checkpoint("resized");
steps.push({ eval: scroller + ".scrollTop = 1e9" });
checkpoint("end");
wheel(4, -400);
checkpoint("back");
steps.push({ resize: [800, 600] }, { eval: scroller + ".scrollTop = 0" });
checkpoint("returned");

// Load the same packaged app in a child. Navigate to a workload with no
// applicable template, exceed probation, then navigate back to a fresh plan.
steps.push({ eval: `(() => {
  const frame = document.createElement("iframe");
  frame.src = "/index.html";
  document.body.appendChild(frame);
  globalThis.preview = frame;
})()` });
const childRows = 'Array.from(preview.contentDocument.querySelectorAll("[data-index]"), el => el.textContent)';
steps.push({ wait: 100 });
mark("child", { eval: childRows });
steps.push({ eval: 'preview.srcdoc = "<body>unrelated"' }, { wait: 40 });
mark("guard", { eval: `(() => {
  const body = preview.contentDocument.body;
  for (let i = 0; i < 8400; ++i) body.setAttribute("data-probe", String(i));
  return [body.offsetWidth, body.getAttribute("data-probe")];
})()` });
steps.push({ eval: 'preview.removeAttribute("srcdoc")' }, { wait: 100 });
mark("replacement", { eval: childRows });
steps.push({ eval: "preview.remove()" });

function launch(binary, args, env, name) {
  const childEnv = { ...process.env, XDG_DATA_HOME: out };
  delete childEnv.OXREACT_UIIR_PLAN;
  delete childEnv.OXREACT_UIIR_STATS;
  const result = spawnSync(path.resolve(binary), [
    "--headless", "--pack", pack, "--width", "800", "--height", "600", ...args,
  ], {
    env: { ...childEnv, ...env }, timeout: 60_000, maxBuffer: 32 << 20, encoding: "utf8",
  });
  if (result.error) throw result.error;
  assert.equal(result.signal, null, name);
  fs.writeFileSync(path.join(out, name + ".log"), result.stderr);
  return result;
}

const statsKey = "OXREACT_UIIR_STATS ";
function run(name, binary, env, trace) {
  const filename = path.join(out, name + "-trace.json");
  fs.writeFileSync(filename, JSON.stringify(trace.map((s) => s.screenshot
    ? { screenshot: path.join(out, name + "-" + s.screenshot) } : s)));
  const result = launch(binary, ["--trace", filename], env, name);
  assert.equal(result.status, 0, result.stderr);
  const { results, engine, shutdown, bytecodeManifest } = JSON.parse(result.stdout);
  assert.equal(engine, "quickjs-ng");
  assert.equal(shutdown, true);
  assert.equal(results.length, trace.length);
  const stats = result.stderr.split("\n").filter((s) => s.startsWith(statsKey))
    .map((s) => JSON.parse(s.slice(statsKey.length)));
  const report = { results, stats, bytecodeManifest };
  fs.writeFileSync(path.join(out, name + ".json"), JSON.stringify(report));
  return report;
}

const statsEnv = { OXREACT_UIIR_STATS: "1" };
const invalidEnv = { ...statsEnv, OXREACT_UIIR_PLAN: corrupt };
const bad = launch(values.binary, ["--eval", "1"], invalidEnv, "invalid");
assert.notEqual(bad.status, 0);
assert.match(bad.stderr, /OXREACT_UIIR_PLAN .*invalid UIIR module/);
assert.equal(bad.stdout, "");
const muted = run("quiet", values.binary, { OXREACT_UIIR_PLAN: plan }, [{ eval: "1" }]);
assert.deepEqual(muted.stats, []);
const plain = run("plain", values.binary, statsEnv, steps);
const original = run("default", values["default-binary"], invalidEnv, steps);
const enabled = run("enabled", values.binary, { ...statsEnv, OXREACT_UIIR_PLAN: plan }, steps);
assert.deepEqual(original.stats, []);
assert.deepEqual(plain.stats, []);
assert.equal(original.bytecodeManifest, enabled.bytecodeManifest);
assert.equal(plain.bytecodeManifest, enabled.bytecodeManifest);
for (const [i, step] of steps.entries()) {
  assert.deepEqual(original.results[i], plain.results[i], "feature-only difference at step " + i);
  assert.deepEqual(enabled.results[i], plain.results[i], "planned difference at step " + i);
  if (step.screenshot) {
    const png = (prefix) => fs.readFileSync(path.join(out, prefix + "-" + step.screenshot));
    assert.ok(png("enabled").equals(png("plain")), step.screenshot);
    assert.ok(png("default").equals(png("plain")), step.screenshot);
  }
}

const at = (name) => plain.results[marks.get(name)];
assert.deepEqual(at("hooks"), []);
assert.equal(at("top").hit, 0);
assert.equal(at("top").height, 400000);
assert.ok(at("scrolled").rows[0][0] > at("top").rows.at(-1)[0]);
assert.ok(at("scrolled").changes.length > 0);
assert.ok(at("resized").box[2] < at("scrolled").box[2]);
assert.equal(at("end").rows.at(-1)[0], 9999);
assert.ok(at("back").top < at("end").top);
assert.equal(at("returned").top, 0);
assert.deepEqual(at("returned").rows.map((r) => r[0]), at("top").rows.map((r) => r[0]));
assert.ok(at("top-accessibility").length > at("top").rows.length);
assert.ok(at("child").length > 0);
assert.equal(at("guard")[1], "8399");
assert.deepEqual(at("replacement"), at("child"));

const { stats, bytecodeManifest } = enabled;
assert.equal(new Set(stats.map((s) => s.document)).size, stats.length);
const root = stats.find((s) => s.document === 0);
assert.ok(root && root.records >= 8192 && root.matched_records > 0 && !root.disabled);
const children = stats.filter((s) => s.document !== 0 && s.instances > 0);
assert.equal(children.length, 2);
const off = stats.filter((s) => s.disabled);
assert.equal(off.length, 1);
assert.ok(children[0].document < off[0].document && off[0].document < children[1].document);
assert.equal(off[0].matched_records, 0);
for (const s of stats) {
  assert.equal(s.committed_batches, s.batches);
  assert.equal(s.committed_records, s.records);
  assert.ok(s.matched_records <= s.records);
}
for (const s of [root, ...children]) {
  assert.ok(s.planned_batches > 0 && s.instances > 0 && s.matched_records > 0);
}
console.log(JSON.stringify({ out, pack, plan, bytecodeManifest, steps: steps.length, pixels: !!values.pixels, stats }, null, 2));
