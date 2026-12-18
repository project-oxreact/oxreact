// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";

import { buildMatrixInventory, parseMatrixArgs } from "../../../scripts/aot/matrix.mjs";
import { REPO_ROOT, resolveDefaultOxreactBin, resolveDefaultRuntimeBin, runCommand } from "../../../scripts/aot/matrix-runtime.mjs";

const MATRIX_CLI = path.join(REPO_ROOT, "scripts/aot/matrix.mjs");

test("parseMatrixArgs handles defaults, presets, variants, and rejects invalid inputs", () => {
  const def = parseMatrixArgs([]);
  assert.equal(def.command, "run");
  assert.equal(def.preset, "smoke");
  assert.equal(def.runtimeKind, "v8");
  assert.equal(def.variant, "A");
  assert.equal(def.milestone, "M3");

  const compactM8 = parseMatrixArgs(["run", "--preset", "m8", "--runtime-kind", "compact", "--variant", "B", "--lavapipe"]);
  assert.equal(compactM8.runtimeKind, "compact");
  assert.equal(compactM8.variant, "B");
  assert.equal(compactM8.milestone, "M8");
  assert.equal(compactM8.lavapipe, true);
  assert.equal(compactM8.requireComplete, true);

  assert.throws(() => parseMatrixArgs(["bogus"]), /Unknown command/);
  assert.throws(() => parseMatrixArgs(["run", "--preset", "bogus"]), /Unknown preset/);
  assert.throws(() => parseMatrixArgs(["run", "--lanes", "nonexistent"]), /Unknown lane/);
  assert.throws(() => parseMatrixArgs(["run", "--variant", "Z"]), /Unknown --variant/);
  assert.throws(() => parseMatrixArgs(["run", "--runtime-kind", "wasm"]), /Unknown --runtime-kind/);
});

test("buildMatrixInventory captures complete React 18/19, WPT, apps, Workbench, frames, and Excalidraw inventory", () => {
  const inv = buildMatrixInventory(REPO_ROOT);
  assert.equal(inv.schemaVersion, 1);
  assert.equal(inv.react["18.3.1"].passing, 476);
  assert.equal(inv.react["18.3.1"].excluded, 36);
  assert.equal(inv.react["19.0.0"].passing, 520);
  assert.equal(inv.react["19.0.0"].excluded, 41);
  assert.equal(inv.react["19.3.1"].passing, 525);
  assert.equal(inv.react["19.3.1"].excluded, 42);
  assert.equal(inv.wpt.domFiles, 90);
  assert.equal(inv.wpt.canvasFiles, 66);
  assert.equal(inv.apps.libraryApps.length, 14);
  assert.equal(inv.apps.workbench, "workbench");
  assert.equal(inv.apps.frames.app, "frame-preview");
  assert.equal(inv.apps.frames.reftests.length, 4);
  assert.equal(inv.apps.excalidraw.e2eCheckpoints, 20);
  assert.equal(inv.apps.excalidraw.canonicalScenes, 10);
});

test("CLI inventory, verify wrong-runtime refusal, and isolated fast matrix run", { timeout: 90_000 }, async (t) => {
  const invRes = await runCommand(process.execPath, [MATRIX_CLI, "inventory"], { timeoutMs: 15_000 });
  assert.equal(invRes.code, 0, invRes.stderr);
  const inv = JSON.parse(invRes.stdout);
  assert.equal(inv.react["19.0.0"].passing, 520);

  const v8Bin = resolveDefaultRuntimeBin("v8", REPO_ROOT);
  const oxreactBin = resolveDefaultOxreactBin(REPO_ROOT);
  if (!fs.existsSync(v8Bin) || !fs.existsSync(oxreactBin)) {
    t.skip("requires built oxreact CLI and V8 runtime binary");
    return;
  }

  // Supplying V8 runtime for --runtime-kind compact MUST exit 1 and refuse lanes.
  const outBad = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-matrix-badrt-"));
  const outGood = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-matrix-good-"));
  try {
    const badRes = await runCommand(
      process.execPath,
      [
        MATRIX_CLI,
        "run",
        "--runtime-kind",
        "compact",
        "--variant",
        "C",
        "--runtime",
        v8Bin,
        "--lanes",
        "react-inventory",
        "--inventory-only-react",
        "--out",
        outBad,
        "--json",
      ],
      { timeoutMs: 30_000 },
    );
    assert.equal(badRes.code, 1);
    const badReport = JSON.parse(badRes.stdout);
    assert.equal(badReport.runtime.verification.valid, false);
    assert.equal(badReport.gates.verdict, "fail");
    assert.deepEqual(Object.keys(badReport.lanes), [], "must not execute lanes when runtime verification fails");
    assert.equal(badReport.firstDivergence.lane, "runtime-verification");

    // Fast isolated run: react-inventory + filtered wpt-dom + negatives.
    const goodRes = await runCommand(
      process.execPath,
      [
        MATRIX_CLI,
        "run",
        "--runtime-kind",
        "v8",
        "--variant",
        "A",
        "--runtime",
        v8Bin,
        "--oxreact-bin",
        oxreactBin,
        "--lanes",
        "react-inventory,wpt-dom,negatives",
        "--inventory-only-react",
        "--wpt-filter",
        "Event-dispatch-order-at-target",
        "--out",
        outGood,
        "--json",
      ],
      { timeoutMs: 60_000 },
    );
    assert.equal(goodRes.code, 0, goodRes.stderr);
    const report = JSON.parse(goodRes.stdout);
    assert.equal(report.schemaVersion, 1);
    assert.equal(report.runtime.verification.valid, true);
    assert.equal(report.trackedResults.unchanged, true);
    assert.equal(report.lanes["react-inventory"].status, "passing");
    assert.equal(report.lanes["wpt-dom"].status, "passing");
    assert.equal(report.lanes.negatives.status, "passing");
    assert.equal(report.gates.scopedVerdict, "pass");
    assert.equal(report.gates.promotionVerdict, "missing-evidence");
    assert.equal(report.gates.promotionAllowed, false);
    assert.ok(fs.existsSync(path.join(outGood, "report.json")));
    assert.ok(fs.existsSync(path.join(outGood, "summary.md")));

    // `evaluate --require-complete` on the partial report must return exit 2 (missing-evidence).
    const evalRes = await runCommand(
      process.execPath,
      [
        MATRIX_CLI,
        "evaluate",
        "--milestone",
        "M8",
        "--require-complete",
        "--report",
        path.join(outGood, "report.json"),
      ],
      { timeoutMs: 15_000 },
    );
    assert.equal(evalRes.code, 2, evalRes.stderr);
    const evalJson = JSON.parse(evalRes.stdout);
    assert.equal(evalJson.gates.verdict, "missing-evidence");
    assert.equal(evalJson.gates.promotionAllowed, false);
  } finally {
    fs.rmSync(outBad, { recursive: true, force: true });
    fs.rmSync(outGood, { recursive: true, force: true });
  }
});
