// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";

import { mergeWptUiShards, planWptUiShards, uiExpectations } from "../../../scripts/aot/matrix-lanes.mjs";
import { sha256File } from "../../../scripts/aot/matrix-pack.mjs";
import {
  collectLockfileProvenance,
  collectMatrixProvenance,
  verifyCatalogProvenance,
  verifySignedArtifactProvenance,
} from "../../../scripts/aot/matrix-provenance.mjs";
import {
  MATRIX_SCHEMA_VERSION,
  PROMOTION_REQUIRED_LANES,
  buildDomainSummaries,
  compareMatrixAgainstV8,
  evaluateMatrixGates,
  mergeMatrixReports,
} from "../../../scripts/aot/matrix-report.mjs";
import { REPO_ROOT } from "../../../scripts/aot/matrix-runtime.mjs";
import { collectResult } from "../../wpt/lanes.mjs";
import { loadCases as loadWptUiCases, loadExpected as loadWptUiExpected } from "../../wpt/ui/run.mjs";

const COMPACT_RT = {
  valid: true,
  runtimeKind: "compact",
  variant: "C",
  expectedEngine: "quickjs-ng",
  detectedKind: "compact",
  detectedEngine: "quickjs-ng",
  engineVersion: "quickjs-ng/0.18.0-test",
  sha256: "c".repeat(64),
  sizeBytes: 40_000_000,
  protocols: { testControl: true, compactHeadless: true, aotDescriptor: true },
  errors: [],
};

const V8_RT = {
  valid: true,
  runtimeKind: "v8",
  variant: "A",
  expectedEngine: "v8",
  detectedKind: "v8",
  detectedEngine: "v8",
  engineVersion: "oxreact-runtime 0.6.1",
  sha256: "a".repeat(64),
  sizeBytes: 120_000_000,
  protocols: { testControl: true, compactHeadless: false, aotDescriptor: false },
  errors: [],
};

function makeMinimalReport({ runtime = COMPACT_RT, lanes = {}, preset = "smoke", trackedUnchanged = true } = {}) {
  return {
    schemaVersion: MATRIX_SCHEMA_VERSION,
    generatedAt: "2026-12-19T12:00:00.000Z",
    preset,
    outDir: "/tmp/matrix-test",
    environment: { platform: "linux", arch: "x64" },
    cli: { path: "/bin/oxreact", exists: true, sha256: "b".repeat(64), sizeBytes: 1000 },
    runtime: {
      requestedKind: runtime.runtimeKind,
      variant: runtime.variant,
      binaryPath: `/bin/${runtime.runtimeKind}`,
      verification: runtime,
    },
    trackedResults: {
      unchanged: trackedUnchanged,
      checkedFiles: 25,
      added: [],
      removed: [],
      modified: trackedUnchanged ? [] : ["tests/results/wpt-ui/native.json"],
    },
    lanes,
  };
}

test("planWptUiShards covers all upstream native WPT UI cases disjointly and preserves ?query IDs", () => {
  const inventory = loadWptUiCases();
  const plan = planWptUiShards(inventory, "native", { shardSize: 35 });

  assert.equal(plan.duplicatePlannedIds.length, 0);
  assert.ok(plan.expectedIds.length >= 360, `expected >= 360 native UI WPT cases, got ${plan.expectedIds.length}`);
  assert.ok(plan.shards.length >= 10, `expected multiple shards, got ${plan.shards.length}`);
  assert.ok(plan.shards.every((s) => s.cases.length > 0 && s.cases.length <= 35));

  // Verify ?query parameters are preserved verbatim and every case appears exactly once.
  const flattened = plan.shards.flatMap((s) => s.cases);
  assert.deepEqual(flattened, plan.expectedIds);
  assert.equal(new Set(flattened).size, flattened.length);
  assert.ok(flattened.some((id) => id.includes("?mouse")), "expected ?mouse query case to be preserved");

  // Clean merge passes with exact totals.
  const shardReports = plan.shards.map((shard) => ({
    shard,
    timedOut: false,
    exitCode: 0,
    durationMs: 100,
    report: {
      status: "passing",
      passed: shard.cases.length,
      failed: 0,
      subtestsTotal: shard.cases.length * 2,
      subtestsPassed: shard.cases.length * 2,
      stale: [],
      cases: shard.cases.map((file) => ({
        file,
        pass: true,
        subtestsTotal: 2,
        subtestsPassed: 2,
        subtests: [],
      })),
    },
  }));
  const merged = mergeWptUiShards({
    engine: "native",
    expectedIds: plan.expectedIds,
    shardReports,
    inventory,
  });
  assert.equal(merged.status, "passing");
  assert.equal(merged.total, plan.expectedIds.length);
  assert.equal(merged.passed, plan.expectedIds.length);
  assert.equal(merged.missingCaseIds.length, 0);
  assert.equal(merged.duplicateCaseIds.length, 0);
  assert.equal(merged.zeroCaseFailure, false);
});

test("mergeWptUiShards fails closed on duplicates, missing cases, timeouts, stale expectations, and zero cases", () => {
  const shardA = { id: "uievents-shard-1-of-2", subset: "uievents", cases: ["a.html?mouse", "b.html"] };
  const shardB = { id: "uievents-shard-2-of-2", subset: "uievents", cases: ["c.html"] };
  const expectedIds = ["a.html?mouse", "b.html", "c.html"];

  // 1. Duplicate case ID across shards
  const dup = mergeWptUiShards({
    engine: "native",
    expectedIds,
    shardReports: [
      {
        shard: shardA,
        report: {
          cases: [
            { file: "a.html?mouse", pass: true, subtestsTotal: 1, subtestsPassed: 1, subtests: [] },
            { file: "b.html", pass: true, subtestsTotal: 1, subtestsPassed: 1, subtests: [] },
          ],
          stale: [],
        },
      },
      {
        shard: shardB,
        report: {
          cases: [
            { file: "b.html", pass: true, subtestsTotal: 1, subtestsPassed: 1, subtests: [] },
            { file: "c.html", pass: true, subtestsTotal: 1, subtestsPassed: 1, subtests: [] },
          ],
          stale: [],
        },
      },
    ],
  });
  assert.equal(dup.status, "failing");
  assert.deepEqual(dup.duplicateCaseIds, ["b.html"]);
  assert.match(dup.firstDivergence.operation, /duplicate-case/);

  // 2. Missing/skipped case
  const missing = mergeWptUiShards({
    engine: "native",
    expectedIds,
    shardReports: [
      {
        shard: shardA,
        report: {
          cases: [{ file: "a.html?mouse", pass: true, subtestsTotal: 1, subtestsPassed: 1, subtests: [] }],
          stale: [],
        },
      },
      {
        shard: shardB,
        report: {
          cases: [{ file: "c.html", pass: true, subtestsTotal: 1, subtestsPassed: 1, subtests: [] }],
          stale: [],
        },
      },
    ],
  });
  assert.equal(missing.status, "failing");
  assert.deepEqual(missing.missingCaseIds, ["b.html"]);
  assert.match(missing.firstDivergence.operation, /missing-case/);

  // 3. Timed-out shard
  const timedOut = mergeWptUiShards({
    engine: "native",
    expectedIds,
    shardReports: [
      {
        shard: shardA,
        report: {
          cases: [
            { file: "a.html?mouse", pass: true, subtestsTotal: 1, subtestsPassed: 1, subtests: [] },
            { file: "b.html", pass: true, subtestsTotal: 1, subtestsPassed: 1, subtests: [] },
          ],
          stale: [],
        },
      },
      { shard: shardB, timedOut: true, report: null, error: "timed out" },
    ],
  });
  assert.equal(timedOut.status, "failing");
  assert.deepEqual(timedOut.timedOutShards, ["uievents-shard-2-of-2"]);

  // 4. Zero-case false success guard
  const zero = mergeWptUiShards({ engine: "native", expectedIds: [], shardReports: [] });
  assert.equal(zero.status, "failing");
  assert.equal(zero.zeroCaseFailure, true);

  // 5. Stale expected failure
  const stale = mergeWptUiShards({
    engine: "native",
    expectedIds: ["a.html?mouse"],
    shardReports: [
      {
        shard: { id: "s1", subset: "uievents", cases: ["a.html?mouse"] },
        report: {
          cases: [{ file: "a.html?mouse", pass: true, subtestsTotal: 1, subtestsPassed: 1, subtests: [] }],
          stale: ["a.html?mouse"],
        },
      },
    ],
  });
  assert.equal(stale.status, "failing");
  assert.deepEqual(stale.stale, ["a.html?mouse"]);
});

test("provenance verifies catalog/audit SHA-256 binding and separates production vs ephemeral signing", () => {
  const lockfiles = collectLockfileProvenance(REPO_ROOT);
  assert.equal(lockfiles.complete, true);
  assert.ok(lockfiles.files["Cargo.lock"].sha256);

  const tmp = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-matrix-prov-"));
  try {
    const rtPath = path.join(tmp, "oxreact-compact");
    fs.writeFileSync(rtPath, Buffer.from("fake-compact-binary"));
    const rtSha = sha256File(rtPath);
    const rtSize = fs.statSync(rtPath).size;

    const catalogPath = path.join(tmp, "catalog.json");
    const auditPath = path.join(tmp, "oxreact-compact.audit.json");
    fs.writeFileSync(
      catalogPath,
      JSON.stringify({ schema: 1, revision: "abc123", toolchain: "1.95.0", variants: ["oxreact-compact"] }),
    );
    fs.writeFileSync(
      auditPath,
      JSON.stringify({
        schema: "oxreact-v8-exclusion-audit/1",
        milestone: "M8",
        verdict: "pass",
        passed: true,
        evidence: { binary: { sha256: rtSha, v8Detected: false } },
      }),
    );

    const okCat = verifyCatalogProvenance({ runtimeBin: rtPath, runtimeSha256: rtSha });
    assert.equal(okCat.valid, true);
    assert.equal(okCat.status, "verified");

    // SHA-256 mismatch fails closed
    const badShaCat = verifyCatalogProvenance({ runtimeBin: rtPath, runtimeSha256: "f".repeat(64) });
    assert.equal(badShaCat.valid, false);
    assert.ok(badShaCat.errors.some((e) => e.includes("SHA-256 mismatch")));

    // V8 leak in audit fails closed
    fs.writeFileSync(
      auditPath,
      JSON.stringify({
        schema: "oxreact-v8-exclusion-audit/1",
        verdict: "pass",
        passed: true,
        evidence: { binary: { sha256: rtSha, v8Detected: true } },
      }),
    );
    const v8LeakCat = verifyCatalogProvenance({ runtimeBin: rtPath, runtimeSha256: rtSha });
    assert.equal(v8LeakCat.valid, false);

    // Ephemeral rollback signing report -> valid, ephemeralOnly=true, productionSigned=false
    const rollbackPath = path.join(tmp, "rollback.json");
    fs.writeFileSync(
      rollbackPath,
      JSON.stringify({
        schema: "oxreact-aot-release-rollback/1",
        cases: [{ id: "signing:ephemeral-signed-release", passed: true, status: "pass", observed: { key: "ephemeral" } }],
      }),
    );
    const eph = verifySignedArtifactProvenance({
      signingPaths: [rollbackPath],
      boundArtifacts: [{ label: "runtime", sha256: rtSha, sizeBytes: rtSize }],
    });
    assert.equal(eph.valid, true);
    assert.equal(eph.ephemeralOnly, true);
    assert.equal(eph.productionSigned, false);

    // CLI ML-DSA-65 signature fragment with tampered size fails closed
    const sigFrag = path.join(tmp, "sig.json");
    fs.writeFileSync(
      sigFrag,
      JSON.stringify({
        app: "excalidraw",
        version: "0.6.1",
        target: "linux-x64",
        sha256: rtSha,
        size: rtSize + 999,
        signature: "ml-dsa-65:QUFBQQ==",
      }),
    );
    const badSizeSig = verifySignedArtifactProvenance({
      signingPaths: [sigFrag],
      boundArtifacts: [{ label: "runtime", sha256: rtSha, sizeBytes: rtSize }],
    });
    assert.equal(badSizeSig.valid, false);
    assert.ok(badSizeSig.errors.some((e) => e.includes("size mismatch")));

    // Production signing report -> productionSigned=true
    const prodSigPath = path.join(tmp, "prod-signing.json");
    fs.writeFileSync(
      prodSigPath,
      JSON.stringify({
        schema: "oxreact-aot-release-signing/1",
        production: true,
        ephemeral: false,
        signed: true,
        verified: true,
        artifacts: [{ platform: "linux-x64", sha256: rtSha, signature: "ml-dsa-65:QUFBQQ==", verified: true }],
      }),
    );
    const prod = verifySignedArtifactProvenance({
      signingPaths: [prodSigPath],
      boundArtifacts: [{ label: "runtime", sha256: rtSha, sizeBytes: rtSize }],
    });
    assert.equal(prod.valid, true);
    assert.equal(prod.productionSigned, true);
    assert.equal(prod.ephemeralOnly, false);

    // Verify real finish catalog if present on disk
    const finishRuntime = path.join(REPO_ROOT, "target/aot/finish/catalog/oxreact-compact");
    const finishCatalog = path.join(REPO_ROOT, "target/aot/finish/catalog/catalog.json");
    if (fs.existsSync(finishRuntime) && fs.existsSync(finishCatalog)) {
      const realProv = collectMatrixProvenance({
        repoRoot: REPO_ROOT,
        runtimeBin: finishRuntime,
        runtimeSha256: sha256File(finishRuntime),
        runtimeSizeBytes: fs.statSync(finishRuntime).size,
        catalogPath: finishCatalog,
      });
      assert.equal(realProv.valid, true);
      assert.equal(realProv.catalog.status, "verified");
    }
  } finally {
    fs.rmSync(tmp, { recursive: true, force: true });
  }
});

test("mergeMatrixReports enforces identical runtime SHA-256 and domains isolate frames failure", () => {
  const rep1 = makeMinimalReport({
    lanes: {
      "wpt-dom": { status: "passing", totalFiles: 90, totalSubtests: 1184, passed: 1184 },
      "react-apps": { status: "passing", total: 2, passed: 2, apps: [] },
      "interactive-apps": { status: "passing", total: 2, passed: 2, apps: [] },
      "library-apps": { status: "passing", total: 14, passed: 14, apps: [] },
      workbench: { status: "passing", total: 1, passed: 1, apps: [] },
      excalidraw: {
        status: "passing",
        e2e: { status: "passing", domComparison: { total: 20, matched: 20 }, engines: { native: { passed: 20 } } },
        scenes: { status: "passing", total: 10, passed: 10 },
      },
      negatives: { status: "passing", passed: 17, total: 17, cases: [{ category: "aot-corruption", compact: { ran: true } }] },
    },
  });
  const rep2 = makeMinimalReport({
    lanes: {
      frames: {
        status: "failing",
        firstDivergence: { lane: "frames", operation: "frame-preview", reason: "cross-document iframe missing" },
        framePreview: { pass: false, error: "cross-document iframe missing" },
        iframesReftest: { pass: false, error: "mismatch" },
        compatTests: [],
      },
    },
  });

  const merged = mergeMatrixReports(
    [
      { path: "rep1.json", report: rep1 },
      { path: "rep2.json", report: rep2 },
    ],
    { milestone: "M8", requireComplete: true },
  );
  // Independent per-domain diagnostics keep passing domains visible while promotionAllowed stays false!
  assert.equal(merged.domains.excalidraw.status, "pass");
  assert.equal(merged.domains.negatives.status, "pass");
  assert.equal(merged.domains.existingApplications.nonFrameApps.status, "pass");
  assert.equal(merged.domains.existingApplications.frames.status, "fail");
  assert.equal(merged.domains.existingApplications.status, "fail");
  assert.equal(merged.gates.promotionAllowed, false);
  assert.equal(merged.gates.verdict, "fail");

  // Mixing a different runtime SHA-256 or V8 report fails closed
  const v8Rep = makeMinimalReport({ runtime: V8_RT, lanes: { "wpt-canvas": { status: "passing" } } });
  assert.throws(
    () => mergeMatrixReports([{ path: "rep1.json", report: rep1 }, { path: "v8.json", report: v8Rep }]),
    /SHA-256 mismatch/,
  );

  // Duplicate lane without preferLatest fails closed
  assert.throws(
    () => mergeMatrixReports([{ path: "rep1.json", report: rep1 }, { path: "rep1b.json", report: rep1 }]),
    /Conflicting duplicate lane/,
  );
});

test("compareMatrixAgainstV8 detects regressions vs V8 report and committed baselines", () => {
  const v8Baseline = makeMinimalReport({
    runtime: V8_RT,
    lanes: {
      "react-apps": {
        status: "passing",
        total: 2,
        passed: 2,
        apps: [
          { app: "counter", pass: true },
          { app: "todomvc", pass: true },
        ],
      },
      frames: { status: "passing" },
    },
  });
  const compactCandidate = makeMinimalReport({
    runtime: COMPACT_RT,
    lanes: {
      "react-apps": {
        status: "failing",
        total: 2,
        passed: 1,
        apps: [
          { app: "counter", pass: true },
          { app: "todomvc", pass: false, error: "checkpoint mismatch" },
        ],
      },
      frames: {
        status: "failing",
        firstDivergence: { lane: "frames", operation: "frame-preview", reason: "iframe realm missing" },
        framePreview: { pass: false, error: "iframe realm missing" },
        iframesReftest: { pass: true },
        compatTests: [],
      },
    },
  });

  const cmp = compareMatrixAgainstV8(compactCandidate, v8Baseline);
  assert.equal(cmp.status, "regressions-found");
  assert.equal(cmp.baselineSource, "v8-matrix-report");
  assert.equal(cmp.regressionsCount, 2);
  assert.equal(cmp.regressions[0].id, "todomvc");

  // Committed V8 baseline comparison mode
  const committedCmp = compareMatrixAgainstV8(compactCandidate, null, { repoRoot: REPO_ROOT });
  assert.equal(committedCmp.status, "regressions-found");
  assert.equal(committedCmp.baselineSource, "committed-v8-baselines");
  assert.ok(committedCmp.regressions.some((r) => r.id === "frame-preview"));

  // Rejects non-V8 baseline
  assert.throws(() => compareMatrixAgainstV8(compactCandidate, compactCandidate), /V8 Variant A/);
});

test("evaluateMatrixGates blocks zero-case false success, partial filters, provenance failure, and incomplete scenes", () => {
  const unchanged = { unchanged: true, checkedFiles: 10, added: [], removed: [], modified: [] };
  const fullLanes = {};
  for (const name of PROMOTION_REQUIRED_LANES) fullLanes[name] = { status: "passing" };
  fullLanes["react-inventory"] = {
    status: "passing",
    versions: [
      { version: "18.3.1", nodeLane: { executed: true }, runtimeLane: { executed: true } },
      { version: "19.0.0", nodeLane: { executed: true }, runtimeLane: { executed: true } },
      { version: "19.3.1", nodeLane: { executed: true }, runtimeLane: { executed: true } },
    ],
  };
  fullLanes.excalidraw = {
    status: "passing",
    e2e: { status: "passing", domComparison: { total: 20, matched: 20 }, engines: { native: { passed: 20 } } },
    scenes: { status: "passing", total: 10, passed: 9 },
  };
  fullLanes.negatives = { status: "passing", cases: [{ category: "aot-corruption", compact: { ran: true } }] };

  // Incomplete scenes (9/10) blocks promotion
  const incompleteScenes = evaluateMatrixGates({
    milestone: "M8",
    runtimeVerification: COMPACT_RT,
    trackedResults: unchanged,
    lanes: fullLanes,
    requireComplete: true,
  });
  assert.equal(incompleteScenes.promotionAllowed, false);
  assert.ok(incompleteScenes.missingEvidence.some((m) => m.includes("9/10")));

  // Partial filter blocks promotion even if lane passed
  fullLanes.excalidraw.scenes = { status: "passing", total: 10, passed: 10 };
  fullLanes["wpt-canvas"] = { status: "passing", partialFilter: true };
  const partialFilterGate = evaluateMatrixGates({
    milestone: "M8",
    runtimeVerification: COMPACT_RT,
    trackedResults: unchanged,
    lanes: fullLanes,
    requireComplete: true,
  });
  assert.equal(partialFilterGate.promotionAllowed, false);
  assert.ok(partialFilterGate.missingEvidence.some((m) => m.includes("partial filter")));

  // Zero-case guard flips passing -> fail
  fullLanes["wpt-canvas"] = { status: "passing", zeroCaseFailure: true };
  const zeroGate = evaluateMatrixGates({
    milestone: "M8",
    runtimeVerification: COMPACT_RT,
    trackedResults: unchanged,
    lanes: fullLanes,
    requireComplete: false,
  });
  assert.equal(zeroGate.verdict, "fail");
  assert.ok(zeroGate.blockers.some((b) => b.includes("zero-case")));

  // Provenance failure fails gate even if all lanes pass
  fullLanes["wpt-canvas"] = { status: "passing" };
  const badProvGate = evaluateMatrixGates({
    milestone: "M8",
    runtimeVerification: COMPACT_RT,
    trackedResults: unchanged,
    provenance: { valid: false, errors: ["catalog audit SHA-256 mismatch"] },
    lanes: fullLanes,
    requireComplete: true,
  });
  assert.equal(badProvGate.verdict, "fail");
  assert.equal(badProvGate.promotionAllowed, false);

  // Domain summary helper includes accessibility status cleanly
  const domains = buildDomainSummaries({
    lanes: fullLanes,
    accessibility: { status: "passing", passed: true, reportPath: "/tmp/a11y.json" },
    runtimeVerification: COMPACT_RT,
  });
  assert.equal(domains.accessibilityAndInput.status, "pass");
  assert.equal(domains.reactAndDom.status, "pass");
});

test("compact requires eight iframe subtests and both popover invoker pages without adding exceptions", () => {
  const before = loadWptUiExpected();
  assert.deepEqual(uiExpectations("v8"), before);
  const compact = uiExpectations("compact", "linux");
  assert.deepEqual(uiExpectations("v8"), before);
  assert.deepEqual(compact.chromium, before.chromium);
  assert.deepEqual(compact.node, before.node);
  const removed = Object.keys(before.native).filter(key => !(key in compact.native));
  const pages = [
    "html/semantics/popovers/popover-invoking-attribute-hint.html",
    "html/semantics/popovers/popover-invoking-attribute.html",
  ];
  assert.deepEqual(removed.filter(key => !key.includes("::")).sort(), pages);
  for (const page of pages) {
    assert(!Object.keys(compact.native).some(key => key.startsWith(page + "::")));
  }
  assert.equal(removed.length, 10);
  assert.equal(removed.filter(key => key.includes("promise-job-incumbent.html::")).length, 7);
  assert.equal(removed.filter(key => key.includes("registries/per-document.html::Discarding")).length, 1);
  for (const [key, reason] of Object.entries(compact.native)) assert.equal(before.native[key], reason);
});

test("Windows compact requires the contextmenu popover to remain open after button release", () => {
  const file = "html/semantics/popovers/popover-light-dismiss-contextmenu.html";
  const name = "Popovers should not be light dismissed during contextmenu event.";
  const expected = uiExpectations("compact", "linux");
  assert.deepEqual(uiExpectations("compact", "darwin"), expected);
  assert.ok(expected.native[`${file}::${name}`]);
  delete expected.native[`${file}::${name}`];
  const windows = uiExpectations("compact", "win32");
  assert.deepEqual(windows, expected);
  assert.deepEqual(uiExpectations("v8", "win32"), loadWptUiExpected());

  const result = status => collectResult(file, { tests: [{ name, status }] }, windows.native);
  assert.equal(result(0).pass, true);
  assert.equal(result(0).stale, false);
  assert.equal(result(1).pass, false);
});
