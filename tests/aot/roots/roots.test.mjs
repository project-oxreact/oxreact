// SPDX-License-Identifier: MIT
// Tests for the compiled-root tooling in this directory: the omission
// scanner must detect what it looks for and fail closed, and the React
// harness must refuse bad input instead of recording a partial trace.
//
//   node --test tests/aot/roots/

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import { FORBIDDEN_CRATES, MARKERS, main, mainApp, present, scan } from "./omission.mjs";

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, "../../..");

test("the scanner finds every marker it lists and nothing in clean bytes", () => {
  for (const [subsystem, markers] of Object.entries(MARKERS)) {
    for (const marker of markers) {
      const counts = scan(Buffer.concat([Buffer.from("\0prefix\0"), Buffer.from(marker), Buffer.from("\0")]));
      assert.ok(present(counts, subsystem), `${subsystem}: ${marker}`);
    }
  }
  const clean = scan(Buffer.from("compiled root fault: nothing else here"));
  for (const subsystem of Object.keys(MARKERS)) assert.equal(present(clean, subsystem), false, subsystem);
});

test("engine and compiler crates are forbidden in the runtime graph", () => {
  for (const name of ["v8", "rquickjs", "rquickjs-sys", "oxc_parser", "oxreact-js", "oxreact-compact", "oxreact-host", "oxreact-compiler"]) {
    assert.ok(FORBIDDEN_CRATES.test(name), name);
  }
  for (const name of ["serde_json", "oxreact-journal", "oxreact-types", "oxreact-roots"]) {
    assert.equal(FORBIDDEN_CRATES.test(name), false, name);
  }
});

test("missing inputs fail closed", () => {
  const dir = mkdtempSync(join(tmpdir(), "oxreact-roots-"));
  const out = join(dir, "omission.json");
  const code = main(["--roots-bin", join(dir, "none"), "--reference", join(dir, "none"), "--analyzer", join(dir, "none"), "--out", out]);
  assert.equal(code, 1);
  const evidence = JSON.parse(readFileSync(out, "utf8"));
  assert.equal(evidence.ok, false);
  assert.ok(evidence.failures.some((f) => f.startsWith("missing roots-bin")));
  assert.deepEqual(evidence.omitted, []);
});

test("a binary carrying an engine marker is reported", () => {
  const dir = mkdtempSync(join(tmpdir(), "oxreact-roots-"));
  const fake = join(dir, "runner");
  writeFileSync(fake, "compiled root fault ... v8::Isolate ...");
  const out = join(dir, "omission.json");
  const code = main(["--roots-bin", fake, "--reference", join(dir, "none"), "--analyzer", join(dir, "none"), "--out", out]);
  assert.equal(code, 1);
  const evidence = JSON.parse(readFileSync(out, "utf8"));
  assert.ok(evidence.failures.some((f) => f.startsWith("V8 engine marker found")), evidence.failures.join("\n"));
});

test("the app scan requires the renderer it keeps and rejects engine markers", () => {
  const dir = mkdtempSync(join(tmpdir(), "oxreact-roots-"));
  const out = join(dir, "app.json");
  const none = join(dir, "none");
  const evidenceFor = (contents) => {
    const app = join(dir, "app");
    writeFileSync(app, contents);
    assert.equal(mainApp(["--app-bin", app, "--analyzer", none, "--oxreact", none, "--out", out]), 1);
    return JSON.parse(readFileSync(out, "utf8"));
  };
  // Missing inputs fail closed even when the binary looks clean.
  let evidence = evidenceFor("oxreact-roots-app stylo wgpu");
  assert.ok(evidence.failures.some((f) => f.startsWith("missing analyzer")));
  assert.equal(evidence.failures.some((f) => f.includes("marker")), false, evidence.failures.join("\n"));
  // An engine marker fails; so does a missing renderer (the positive control).
  evidence = evidenceFor("oxreact-roots-app stylo wgpu JS_NewRuntime");
  assert.ok(evidence.failures.includes(`QuickJS engine marker found in ${join(dir, "app")}`), evidence.failures.join("\n"));
  evidence = evidenceFor("oxreact-roots-app wgpu");
  assert.ok(evidence.failures.some((f) => f.startsWith("positive control: no Style engine (Stylo)")));
});

function harness(args) {
  return spawnSync("node", ["scripts/with-timeout.mjs", "60", "node", "tests/aot/roots/react-trace.mjs", ...args], { cwd: repo, encoding: "utf8" });
}

test("the React harness rejects a missing export and an unknown step", () => {
  const counter = "tests/aot/roots/fixtures/counter";
  let r = harness(["--module", `${counter}/App.tsx`, "--export", "Nope", "--container", "root", "--script", `${counter}/script.json`]);
  assert.notEqual(r.status, 0);
  assert.match(r.stderr, /no export Nope/);
  const dir = mkdtempSync(join(tmpdir(), "oxreact-roots-"));
  const script = join(dir, "script.json");
  writeFileSync(script, JSON.stringify({ steps: [{ op: "hover", target: "inc" }] }));
  r = harness(["--module", `${counter}/App.tsx`, "--export", "Counter", "--container", "root", "--script", script]);
  assert.notEqual(r.status, 0);
  assert.match(r.stderr, /unknown step/);
  writeFileSync(script, JSON.stringify({ steps: [{ op: "click", target: "missing" }] }));
  r = harness(["--module", `${counter}/App.tsx`, "--export", "Counter", "--container", "root", "--script", script]);
  assert.notEqual(r.status, 0);
  assert.match(r.stderr, /no element with data-testid missing/);
});
