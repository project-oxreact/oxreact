// SPDX-License-Identifier: MIT
// End-to-end tests of the VM-free native app (see native.mjs). They need
// target/debug/oxreact-roots, oxreact-roots-app (`cargo build -p
// oxreact-roots --features native --bins`) and the oxreact CLI; without
// them they skip, unless OXREACT_ROOTS_REQUIRE_NATIVE=1 makes that a
// failure. Pixels against the V8 runtime also need OXREACT_GPU_TESTS=1.
//
//   node --test tests/aot/roots/native.test.mjs

import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import test from "node:test";

import { binaries, repo, runFixture } from "./native.mjs";

const outDir = resolve(repo, "target/aot/roots/runs");
const fixtures = resolve(repo, "tests/aot/roots/fixtures");
const missing = Object.entries(binaries())
  .filter(([name, path]) => name !== "runtime" && !existsSync(path))
  .map(([name, path]) => `${name}: ${path}`);

function gate(t) {
  if (missing.length === 0) return true;
  if (process.env.OXREACT_ROOTS_REQUIRE_NATIVE === "1") assert.fail(`missing binaries:\n${missing.join("\n")}`);
  t.skip(`missing binaries (${missing.join(", ")})`);
  return false;
}

const equalEverywhere = (summary) => {
  const diverged = summary.react.checkpoints.filter((c) => !c.equal);
  assert.equal(summary.react.equal, true, JSON.stringify(diverged, null, 2));
};

test("the counter app matches React through hit-tested clicks", { timeout: 300_000 }, async (t) => {
  if (!gate(t)) return;
  const summary = await runFixture({ fixture: "counter", outDir });
  assert.equal(summary.eligible, true);
  equalEverywhere(summary);
  assert.ok(summary.native.inputMessages > 40);
  assert.equal(summary.react.checkpoints.at(-1).name, "unmount");
});

test("the counter app matches React through the keyboard, hover and focus fixup", { timeout: 300_000 }, async (t) => {
  if (!gate(t)) return;
  const summary = await runFixture({ fixture: "counter", outDir, script: join(fixtures, "counter/keyboard.json") });
  equalEverywhere(summary);
});

test("the keyed list app matches React", { timeout: 300_000 }, async (t) => {
  if (!gate(t)) return;
  const summary = await runFixture({ fixture: "list", outDir });
  equalEverywhere(summary);
});

test("the reducer app matches React through clicks, keys and boundary updates", { timeout: 300_000 }, async (t) => {
  if (!gate(t)) return;
  const clicks = await runFixture({ fixture: "reducer", outDir });
  assert.equal(clicks.eligible, true);
  equalEverywhere(clicks);
  // Lists that shrink and grow move buttons under the stationary pointer:
  // the host re-hit-tests after presenting and logs boundary updates.
  const native = JSON.parse(readFileSync(join(clicks.work, "native.json"), "utf8"));
  const boundaries = native.input.filter((m) => m.type === "pointer" && m.boundary === true);
  assert.ok(boundaries.length > 0, "boundary updates were delivered");
  // React without them keeps hover on the old elements: the comparison sees it.
  const dropped = { ...native, input: native.input.filter((m) => !(m.type === "pointer" && m.boundary === true)) };
  const dir = mkdtempSync(join(outDir, "no-boundary-"));
  writeFileSync(join(dir, "native.json"), JSON.stringify(dropped));
  const replay = spawnSync(process.execPath, [
    join(repo, "tests/aot/roots/react-replay.mjs"),
    "--module", join(fixtures, "reducer/App.tsx"), "--export", "Checklist",
    "--recording", join(dir, "native.json"), "--out", join(dir, "replay.json"),
  ], { encoding: "utf8", timeout: 120_000 });
  assert.equal(replay.status, 0, replay.stderr);
  const compared = spawnSync(binaries().roots, ["compare", join(clicks.work, "native.json"), join(dir, "replay.json")], {
    encoding: "utf8", timeout: 60_000,
  });
  assert.equal(compared.status, 1, compared.stderr);
  const first = JSON.parse(compared.stdout).checkpoints.find((c) => !c.equal);
  assert.match(first.divergence.detail, /element state/);
  const keys = await runFixture({ fixture: "reducer", outDir, script: join(fixtures, "reducer/keyboard.json") });
  equalEverywhere(keys);
});

test("the comparison detects a native run that diverges from React", { timeout: 300_000 }, async (t) => {
  if (!gate(t)) return;
  const summary = await runFixture({ fixture: "counter", outDir, script: join(fixtures, "counter/keyboard.json") });
  const b = binaries();
  const native = JSON.parse(readFileSync(join(summary.work, "native.json"), "utf8"));
  // React sees one fewer Space press than the native app handled.
  const space = native.input.findIndex((m) => m.type === "key" && m.key === " ");
  assert.ok(space >= 0);
  const tampered = { ...native, input: native.input.filter((_, i) => i !== space && i !== space + 1) };
  const dir = mkdtempSync(join(outDir, "tampered-"));
  writeFileSync(join(dir, "native.json"), JSON.stringify(tampered));
  const replay = spawnSync(process.execPath, [
    join(repo, "tests/aot/roots/react-replay.mjs"),
    "--module", join(fixtures, "counter/App.tsx"), "--export", "Counter",
    "--recording", join(dir, "native.json"), "--out", join(dir, "replay.json"),
  ], { encoding: "utf8", timeout: 120_000 });
  assert.equal(replay.status, 0, replay.stderr);
  const compared = spawnSync(b.roots, ["compare", join(summary.work, "native.json"), join(dir, "replay.json")], {
    encoding: "utf8", timeout: 60_000,
  });
  assert.equal(compared.status, 1, compared.stderr);
  const report = JSON.parse(compared.stdout);
  const first = report.checkpoints.find((c) => !c.equal);
  assert.equal(first.name, "space-disables-focused");
});

test("an app the analyzer refuses gets no VM-free output", { timeout: 120_000 }, (t) => {
  if (!gate(t)) return;
  const dir = mkdtempSync(join(outDir, "refused-"));
  // The real counter app is undeclared: nothing is compiled or written.
  const r = spawnSync(binaries().roots, ["app", join(repo, "apps/counter"), "--out", join(dir, "web")], {
    encoding: "utf8", timeout: 60_000,
  });
  assert.equal(r.status, 3, r.stderr);
  assert.equal(JSON.parse(r.stdout).eligible, false);
  assert.equal(existsSync(join(dir, "web")), false);
});

test("pixels match the V8 runtime running the React build", { timeout: 900_000 }, async (t) => {
  if (!gate(t)) return;
  if (process.env.OXREACT_GPU_TESTS !== "1") return t.skip("set OXREACT_GPU_TESTS=1");
  if (!existsSync(binaries().runtime)) return t.skip(`no V8 runtime at ${binaries().runtime}`);
  for (const [fixture, script] of [
    ["counter", undefined], ["list", undefined], ["counter", join(fixtures, "counter/keys.json")],
    ["reducer", undefined], ["reducer", join(fixtures, "reducer/keyboard.json")],
  ]) {
    const summary = await runFixture({ fixture, outDir, script, v8: true });
    equalEverywhere(summary);
    assert.equal(summary.v8.pass, true, JSON.stringify(summary.v8.checkpoints.filter((c) => !c.pass), null, 2));
  }
});
