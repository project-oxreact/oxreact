// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";

import {
  PROMOTION_REQUIRED_LANES,
  collectKnownExceptions,
  evaluateMatrixGates,
  exitCodeForVerdict,
  extractFirstDivergence,
  renderMatrixSummaryMarkdown,
  snapshotTrackedResults,
  verifyTrackedResultsUnchanged,
} from "../../../scripts/aot/matrix-report.mjs";

const OK_RUNTIME = {
  valid: true,
  runtimeKind: "v8",
  variant: "A",
  detectedEngine: "v8",
  engineVersion: "oxreact-runtime 0.6.1 (v8)",
  sha256: "a".repeat(64),
  errors: [],
};

test("tracked-results immutability guard catches modified, added, and removed files", () => {
  const fakeRepo = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-matrix-guard-"));
  try {
    const resDir = path.join(fakeRepo, "tests/results/excalidraw");
    const rtDir = path.join(fakeRepo, "tests/react-dom/runtime");
    fs.mkdirSync(resDir, { recursive: true });
    fs.mkdirSync(rtDir, { recursive: true });
    fs.writeFileSync(path.join(resDir, "e2e.json"), '{"ok":true}\n');
    fs.writeFileSync(path.join(rtDir, "results.json"), '{"pass":41}\n');

    const before = snapshotTrackedResults(fakeRepo);
    assert.equal(before.size, 2);
    assert.equal(verifyTrackedResultsUnchanged(before, snapshotTrackedResults(fakeRepo)).unchanged, true);

    // Mutate one, add one, remove one.
    fs.writeFileSync(path.join(resDir, "e2e.json"), '{"ok":false}\n');
    fs.writeFileSync(path.join(resDir, "new.json"), "{}\n");
    fs.rmSync(path.join(rtDir, "results.json"));

    const diff = verifyTrackedResultsUnchanged(before, snapshotTrackedResults(fakeRepo));
    assert.equal(diff.unchanged, false);
    assert.deepEqual(diff.modified, ["tests/results/excalidraw/e2e.json"]);
    assert.deepEqual(diff.added, ["tests/results/excalidraw/new.json"]);
    assert.deepEqual(diff.removed, ["tests/react-dom/runtime/results.json"]);

    const gates = evaluateMatrixGates({
      milestone: "M3",
      runtimeVerification: OK_RUNTIME,
      trackedResults: diff,
      lanes: { "wpt-dom": { status: "passing" } },
    });
    assert.equal(gates.verdict, "invalid");
    assert.equal(gates.promotionAllowed, false);
    assert.equal(exitCodeForVerdict(gates.verdict), 1);

    const div = extractFirstDivergence({
      runtimeVerification: OK_RUNTIME,
      trackedResults: diff,
      lanes: {},
    });
    assert.equal(div.lane, "isolation-guard");
    assert.match(div.operation, /e2e\.json/);
  } finally {
    fs.rmSync(fakeRepo, { recursive: true, force: true });
  }
});

test("evaluateMatrixGates distinguishes scoped pass, missing-evidence, fail, and full M8 pass", () => {
  const unchanged = { unchanged: true, checkedFiles: 10, added: [], removed: [], modified: [] };

  // Scoped smoke run passes locally, but promotionAllowed stays false until all lanes run.
  const partialGates = evaluateMatrixGates({
    milestone: "M3",
    runtimeVerification: OK_RUNTIME,
    trackedResults: unchanged,
    lanes: {
      "wpt-dom": { status: "passing", passed: 203, totalSubtests: 203, passRate: 1 },
      negatives: { status: "passing", passed: 17, total: 17, cases: [] },
    },
    requireComplete: false,
  });
  assert.equal(partialGates.scopedVerdict, "pass");
  assert.equal(partialGates.promotionVerdict, "missing-evidence");
  assert.equal(partialGates.promotionAllowed, false);
  assert.equal(exitCodeForVerdict(partialGates.verdict), 0);

  // Same partial lanes with requireComplete=true yields missing-evidence (exit 2).
  const strictPartial = evaluateMatrixGates({
    milestone: "M8",
    runtimeVerification: OK_RUNTIME,
    trackedResults: unchanged,
    lanes: { "wpt-dom": { status: "passing" } },
    requireComplete: true,
  });
  assert.equal(strictPartial.verdict, "missing-evidence");
  assert.equal(exitCodeForVerdict(strictPartial.verdict), 2);

  // Complete passing M8 run yields promotionAllowed=true.
  const fullLanes = {};
  for (const name of PROMOTION_REQUIRED_LANES) {
    fullLanes[name] = { status: "passing" };
  }
  fullLanes["react-inventory"] = {
    status: "passing",
    versions: [
      { version: "18.3.1", nodeLane: { executed: true }, runtimeLane: { executed: true } },
      { version: "19.0.0", nodeLane: { executed: true }, runtimeLane: { executed: true } },
      { version: "19.3.1", nodeLane: { executed: true }, runtimeLane: { executed: true } },
    ],
    exceptions: [{ reactVersion: "18.3.1", nodeLaneExcluded: 36, runtimeLaneKnownFailures: [{ name: "x" }] }],
  };
  fullLanes.workbench = {
    status: "passing",
    exceptions: [{ app: "workbench", kind: "screenshotsReportOnly", reason: "Glyph positions", screenshotsPassed: 0, screenshotsTotal: 3 }],
  };
  fullLanes.excalidraw = { status: "passing", e2e: { status: "passing" }, scenes: { status: "passing" } };
  fullLanes.negatives = { status: "passing", cases: [], passed: 17, total: 17, aotLiveRuntimeChecks: "6/6" };

  const fullGates = evaluateMatrixGates({
    milestone: "M8",
    runtimeVerification: OK_RUNTIME,
    trackedResults: unchanged,
    lanes: fullLanes,
    requireComplete: true,
  });
  assert.equal(fullGates.verdict, "pass");
  assert.equal(fullGates.promotionAllowed, true);
  assert.equal(fullGates.missingEvidence.length, 0);

  // Preserved exceptions stay visible in report & markdown without failing the gate.
  const exceptions = collectKnownExceptions(fullLanes);
  assert.equal(exceptions.apps.length, 1);
  assert.equal(exceptions.apps[0].app, "workbench");

  const md = renderMatrixSummaryMarkdown({
    generatedAt: "2026-12-19T00:00:00.000Z",
    preset: "m8",
    runtime: { requestedKind: "v8", variant: "A", binaryPath: "/bin/v8", verification: OK_RUNTIME },
    cli: { path: "/bin/oxreact", version: "oxreact 0.6.1", sha256: "b".repeat(64) },
    trackedResults: unchanged,
    firstDivergence: null,
    exceptions,
    gates: fullGates,
    lanes: fullLanes,
  });
  assert.match(md, /Preserved Known Exceptions/);
  assert.match(md, /workbench/);
});

test("extractFirstDivergence surfaces exact lane, operation, engineVersion, and runtime digest", () => {
  const unchanged = { unchanged: true, checkedFiles: 5, added: [], removed: [], modified: [] };
  const div = extractFirstDivergence({
    runtimeVerification: OK_RUNTIME,
    trackedResults: unchanged,
    lanes: {
      "wpt-dom": { status: "passing" },
      excalidraw: {
        status: "failing",
        firstDivergence: {
          lane: "excalidraw",
          operation: "e2e/step:draw-text",
          engineVersion: OK_RUNTIME.engineVersion,
          reason: "expected text element",
        },
      },
    },
  });
  assert.equal(div.lane, "excalidraw");
  assert.equal(div.operation, "e2e/step:draw-text");
  assert.equal(div.engineVersion, OK_RUNTIME.engineVersion);
  assert.equal(div.runtimeSha256, OK_RUNTIME.sha256);
});
