// SPDX-License-Identifier: MIT
// Tests for M0 / A-F / M8 absolute budgets, relative regression gates,
// size objectives (50% target + moved-bytes detection + ledger ingestion),
// noise/inconclusiveness handling, and missing-evidence detection.

import assert from "node:assert/strict";
import test from "node:test";

import { frameUploads, poolUploads } from "../../../scripts/aot/benchmark-uploads.mjs";
import { exitCodeForVerdict, formatSummaryMarkdown } from "../../../scripts/aot/benchmark.mjs";
import { evaluateGates, evaluateSizeComparison, ingestLedgers } from "../../../scripts/aot/benchmark-gates.mjs";

const MIB = 1024 * 1024;
const BASE_SHA = "a".repeat(64);
const CAND_SHA = "b".repeat(64);

function measuredUploads() {
  const gpuUploads = frameUploads([
    { gpuUploadCount: 1, gpuUploadBytes: 96 },
    { gpuUploadCount: 0, gpuUploadBytes: 0 },
  ]);
  return poolUploads(Array.from({ length: 10 }, () => ({ valid: true, gpuUploads })));
}

function makePassingPairedReport() {
  return {
    schemaVersion: 1,
    mode: "paired",
    environment: {
      git: { head: "abcd" },
      host: { platform: "linux", arch: "x64", platformId: "linux-x64", cpuWeight: 10000 },
      display: { adapter: "hardware", headless: false, lavapipe: false, panHz: 180, typingHz: 60 },
      excalidraw: { head: "a2ec2889", clean: true },
    },
    artifacts: {
      baseline: {
        variant: "A",
        engineId: "v8",
        profile: "dist",
        stripped: true,
        runtimeSha256: BASE_SHA,
        runtimeBytes: 78 * MIB,
        runtimeWithHelpersBytes: 78 * MIB,
        packBytes: 22 * MIB,
        wholeBytes: 100 * MIB,
        helperBytes: 0,
        verification: { passed: true, errors: [], warnings: [] },
      },
      candidate: {
        variant: "B",
        engineId: "quickjs-ng",
        profile: "dist",
        stripped: true,
        runtimeSha256: CAND_SHA,
        runtimeBytes: 34 * MIB,
        runtimeWithHelpersBytes: 34 * MIB,
        packBytes: 22 * MIB,
        wholeBytes: 56 * MIB,
        helperBytes: 0,
        verification: { passed: true, errors: [], warnings: [] },
      },
    },
    pairVerification: { mode: "paired", passed: true, errors: [], warnings: [] },
    fixtures: {
      sizes: {
        counter: {
          baseline: { runtimeBytes: 78 * MIB, appBytes: 1 * MIB, wholeBytes: 79 * MIB, runtimeSha256: BASE_SHA },
          candidate: { runtimeBytes: 34 * MIB, appBytes: 1 * MIB, wholeBytes: 35 * MIB, runtimeSha256: CAND_SHA },
        },
        "virtual-list": {
          baseline: { runtimeBytes: 78 * MIB, appBytes: 2 * MIB, wholeBytes: 80 * MIB, runtimeSha256: BASE_SHA },
          candidate: { runtimeBytes: 34 * MIB, appBytes: 2 * MIB, wholeBytes: 36 * MIB, runtimeSha256: CAND_SHA },
        },
      },
    },
    workloads: {
      startupCold: {
        status: "measured",
        baseline: { valid: true, firstPresentedFrameMs: { n: 10, median: 120, cv: 0.04 } },
        candidate: { valid: true, firstPresentedFrameMs: { n: 10, median: 118, cv: 0.04 } },
        paired: { firstPresentedFrameMs: { pairs: 10, droppedPairs: 0, medianDeltaPct: -1.67, ci95MedianDeltaPct: [-3.5, 0.5] } },
        noise: { baseline: { status: "quiet" }, candidate: { status: "quiet" } },
        missingEvidence: [],
      },
      startupWarm: {
        status: "measured",
        baseline: { valid: true, firstPresentedFrameMs: { n: 10, median: 88, cv: 0.03 } },
        candidate: { valid: true, firstPresentedFrameMs: { n: 10, median: 90, cv: 0.03 } },
        paired: { firstPresentedFrameMs: { pairs: 10, droppedPairs: 0, medianDeltaPct: 2.27, ci95MedianDeltaPct: [0.5, 4.1] } },
        noise: { baseline: { status: "quiet" }, candidate: { status: "quiet" } },
        missingEvidence: [],
      },
      memoryWarm: {
        status: "measured",
        baseline: { valid: true, peakProcessTreeRssBytes: { n: 10, median: 310 * MIB, cv: 0.01 } },
        candidate: { valid: true, peakProcessTreeRssBytes: { n: 10, median: 260 * MIB, cv: 0.01 } },
        paired: { peakProcessTreeRssBytes: { pairs: 10, droppedPairs: 0, medianDeltaPct: -16.13, ci95MedianDeltaPct: [-18.0, -14.2] } },
        noise: { baseline: { status: "quiet" }, candidate: { status: "quiet" } },
        missingEvidence: [],
      },
      memoryCold: {
        status: "measured",
        reportOnly: true,
        baseline: { valid: true, peakProcessTreeRssBytes: { n: 10, median: 540 * MIB, cv: 0.02 } },
        candidate: { valid: true, peakProcessTreeRssBytes: { n: 10, median: 490 * MIB, cv: 0.02 } },
        noise: { baseline: { status: "quiet" }, candidate: { status: "quiet" } },
        missingEvidence: [],
      },
      pan: {
        status: "measured",
        baseline: { valid: true, runCount: 10, gpuUploads: measuredUploads(), minDeadlineRatio: 0.99, medianDeadlineRatio: 1.0, frameBudgetMissesTotal: 3 },
        candidate: { valid: true, runCount: 10, gpuUploads: measuredUploads(), minDeadlineRatio: 0.9867, medianDeadlineRatio: 0.9967, frameBudgetMissesTotal: 5 },
        paired: { deadlineRatio: { pairs: 10, droppedPairs: 0, medianDiffPp: -0.33, ci95MedianDiff: [-0.007, 0.001] } },
        noise: { baseline: { status: "quiet" }, candidate: { status: "quiet" } },
        missingEvidence: [],
      },
      typing: {
        status: "measured",
        baseline: {
          valid: true,
          targets: {
            excalidraw: { valid: true, runs: 10, gpuUploads: measuredUploads(), count: 1000, p50Ms: 25.0, p95Ms: 31.6, perRunP95Ms: Array(10).fill(31.6), maxMs: 34.0 },
            textarea: { valid: true, runs: 10, gpuUploads: measuredUploads(), count: 1000, p50Ms: 15.0, p95Ms: 15.6, maxMs: 17.0 },
          },
        },
        candidate: {
          valid: true,
          targets: {
            excalidraw: { valid: true, runs: 10, gpuUploads: measuredUploads(), count: 1000, p50Ms: 25.2, p95Ms: 32.1, perRunP95Ms: Array(10).fill(32.1), maxMs: 35.0 },
            textarea: { valid: true, runs: 10, gpuUploads: measuredUploads(), count: 1000, p50Ms: 15.1, p95Ms: 15.8, maxMs: 17.5 },
          },
        },
        paired: {
          targets: {
            excalidraw: { p95Ms: { pairs: 10, droppedPairs: 0, medianDeltaPct: 1.58, ci95MedianDeltaPct: [-0.5, 3.8] } },
          },
        },
        noise: { excalidraw: { baseline: { status: "quiet" }, candidate: { status: "quiet" } } },
        missingEvidence: [],
      },
    },
  };
}

test("evaluateGates passes a clean full-evidence paired report (cold memory over 416 MiB is report-only)", () => {
  const report = makePassingPairedReport();
  const gates = evaluateGates(report);
  assert.equal(gates.verdict, "pass");
  assert.equal(gates.promotionAllowed, true);
  assert.equal(exitCodeForVerdict(gates.verdict), 0);
  assert.equal(gates.absolute.memoryCold.status, "report-only");
  assert.equal(gates.size.met50PctRuntimeObjective, true);
  assert.equal(gates.size.wholeSmaller, true);
  assert.equal(gates.size.movedBytesDetected, false);
});

test("GPU upload evidence survives JSON and is revalidated for both roles and targets", () => {
  const report = JSON.parse(JSON.stringify(makePassingPairedReport()));
  const gates = evaluateGates(report);
  const markdown = formatSummaryMarkdown({ ...report, gates });
  assert.match(markdown, /baseline pan GPU uploads across 10 runs and 20 frames .*10 writes, 960 B/);
  assert.match(markdown, /candidate typing textarea GPU uploads/);
  assert.match(markdown, /Vello-internal/);
  for (const mutate of [
    (wl) => { delete wl.pan.baseline.gpuUploads; },
    (wl) => { wl.pan.candidate.gpuUploads.uploadBytesTotal++; },
    (wl) => { wl.pan.candidate.gpuUploads.runs.pop(); },
    (wl) => { wl.pan.baseline.gpuUploads.runs[0][0][1] = -1; },
    (wl) => { delete wl.typing.candidate.targets.textarea.gpuUploads; },
    (wl) => { wl.typing.baseline.targets.excalidraw.gpuUploads.scope = "rendered"; },
    (wl) => { wl.typing.candidate.targets.excalidraw.gpuUploads.perFrameUploadCount.n = 5; },
  ]) {
    const changed = structuredClone(report);
    mutate(changed.workloads);
    const result = evaluateGates(changed);
    assert.equal(result.promotionAllowed, false);
    assert.equal(result.verdict, "missing-evidence");
    assert.ok(result.missingEvidence.some((gap) => gap.includes("GPU upload")));
  }
});

test("evaluateGates fails on absolute budget regressions (startup, typing, pan, warm memory, 150 MiB size)", () => {
  // Startup >= 1500 ms
  const slowStartup = makePassingPairedReport();
  slowStartup.workloads.startupWarm.candidate.firstPresentedFrameMs.median = 1520;
  assert.equal(evaluateGates(slowStartup).verdict, "fail");
  assert.equal(evaluateGates(slowStartup).absolute.startup.status, "fail");

  // Typing p95 > 50 ms
  const slowTyping = makePassingPairedReport();
  slowTyping.workloads.typing.candidate.targets.excalidraw.p95Ms = 52.4;
  assert.equal(evaluateGates(slowTyping).verdict, "fail");
  assert.equal(evaluateGates(slowTyping).absolute.typing.status, "fail");

  // Pan < 95%
  const jankyPan = makePassingPairedReport();
  jankyPan.workloads.pan.candidate.minDeadlineRatio = 0.93;
  assert.equal(evaluateGates(jankyPan).verdict, "fail");
  assert.equal(evaluateGates(jankyPan).absolute.pan.status, "fail");

  // Warm memory > 416 MiB (tracks overrun explicitly)
  const fatMem = makePassingPairedReport();
  fatMem.workloads.memoryWarm.candidate.peakProcessTreeRssBytes.median = 440 * MIB;
  const memGates = evaluateGates(fatMem);
  assert.equal(memGates.verdict, "fail");
  assert.equal(memGates.absolute.memoryWarm.status, "fail");
  assert.equal(memGates.absolute.memoryWarm.overrunMiB, 24);

  // Packed binary >= 150 MiB
  const hugeBin = makePassingPairedReport();
  hugeBin.artifacts.candidate.wholeBytes = 155 * MIB;
  assert.equal(evaluateGates(hugeBin).verdict, "fail");
  assert.equal(evaluateGates(hugeBin).absolute.packedSize.status, "fail");
});

test("evaluateGates enforces relative regression gates (+5% startup/typing, -1pp pan, <=0% RSS)", () => {
  const slowRel = makePassingPairedReport();
  slowRel.workloads.startupWarm.paired.firstPresentedFrameMs = {
    pairs: 10, droppedPairs: 0, medianDeltaPct: 6.4,
    ci95MedianDeltaPct: [5.2, 7.8],
  };
  const g1 = evaluateGates(slowRel);
  assert.equal(g1.verdict, "fail");
  assert.equal(g1.relative.startupWarm.status, "fail");

  const memGrow = makePassingPairedReport();
  memGrow.workloads.memoryWarm.paired.peakProcessTreeRssBytes = {
    pairs: 10, droppedPairs: 0, medianDeltaPct: 1.5,
    ci95MedianDeltaPct: [0.4, 2.5],
  };
  const g2 = evaluateGates(memGrow);
  assert.equal(g2.verdict, "fail");
  assert.equal(g2.relative.memoryWarm.status, "fail");

  const panDrop = makePassingPairedReport();
  panDrop.workloads.pan.paired.deadlineRatio = {
    pairs: 10, droppedPairs: 0, medianDiffPp: -1.4,
    ci95MedianDiff: [-0.02, -0.011],
  };
  const g3 = evaluateGates(panDrop);
  assert.equal(g3.verdict, "fail");
  assert.equal(g3.relative.panOnTime.status, "fail");
});

test("evaluateGates marks noisy or CI-straddling comparisons inconclusive and blocks promotion", () => {
  const straddle = makePassingPairedReport();
  straddle.workloads.startupCold.paired.firstPresentedFrameMs = {
    pairs: 10, droppedPairs: 0, medianDeltaPct: 3.1,
    ci95MedianDeltaPct: [-0.8, 7.2],
  };
  const g1 = evaluateGates(straddle);
  assert.equal(g1.verdict, "inconclusive");
  assert.equal(g1.promotionAllowed, false);
  assert.equal(exitCodeForVerdict(g1.verdict), 2);
  assert.equal(g1.relative.startupCold.status, "inconclusive");

  const noisy = makePassingPairedReport();
  noisy.workloads.memoryWarm.noise.candidate = { status: "noisy" };
  const g2 = evaluateGates(noisy);
  assert.equal(g2.verdict, "inconclusive");
  assert.equal(g2.promotionAllowed, false);
});

test("size comparison detects moved bytes, reports 50% objective separately, and ingests ledger", () => {
  // Moved bytes: runtime shrank 55% but whole executable grew (missed size goal!)
  const moved = evaluateSizeComparison({
    baseline: { variant: "A", runtimeBytes: 80 * MIB, wholeBytes: 100 * MIB },
    candidate: { variant: "C", runtimeBytes: 36 * MIB, wholeBytes: 104 * MIB },
  });
  assert.equal(moved.runtimeReductionPct, 55);
  assert.equal(moved.met50PctRuntimeObjective, true);
  assert.equal(moved.movedBytesDetected, true);
  assert.equal(moved.status, "fail");

  // 40% reduction (below 50% objective) but smaller whole distribution -> passes size delta, reports objective=false
  const partial = evaluateSizeComparison({
    baseline: { variant: "A", runtimeBytes: 80 * MIB, wholeBytes: 100 * MIB },
    candidate: { variant: "B", runtimeBytes: 48 * MIB, wholeBytes: 68 * MIB },
  });
  assert.equal(partial.runtimeReductionPct, 40);
  assert.equal(partial.met50PctRuntimeObjective, false);
  assert.equal(partial.wholeSmaller, true);
  assert.equal(partial.status, "pass");

  // Ledger override supplies exact runtime, app, whole, installed, and compressed bytes
  const withLedger = evaluateSizeComparison({
    baseline: { variant: "A", runtimeBytes: 1, wholeBytes: 1 },
    candidate: { variant: "B", runtimeBytes: 1, wholeBytes: 1 },
    ledger: {
      variants: {
        A: { runtimeBytes: 75 * MIB, appBytes: 25 * MIB, wholeExecutableBytes: 100 * MIB, compressedBytes: 35 * MIB },
        B: { runtimeBytes: 30 * MIB, appBytes: 25 * MIB, wholeExecutableBytes: 55 * MIB, compressedBytes: 20 * MIB },
      },
    },
  });
  assert.equal(withLedger.baseline.source, "ledger");
  assert.equal(withLedger.runtimeReductionPct, 60);
  assert.equal(withLedger.candidate.compressedMiB, 20);
  assert.equal(withLedger.status, "pass");
});

test("evaluateGates distinguishes missing evidence (<10 pairs, lavapipe, missing workloads) and invalid runs", () => {
  const shortRun = makePassingPairedReport();
  shortRun.workloads.startupCold.candidate.firstPresentedFrameMs.n = 3;
  const g1 = evaluateGates(shortRun);
  assert.equal(g1.verdict, "missing-evidence");
  assert.equal(g1.promotionAllowed, false);
  assert.equal(exitCodeForVerdict(g1.verdict), 2);
  assert.ok(g1.missingEvidence.some((m) => m.includes("cold startup")));

  const lavapipeRun = makePassingPairedReport();
  lavapipeRun.environment.display.lavapipe = true;
  lavapipeRun.environment.display.adapter = "software";
  const g2 = evaluateGates(lavapipeRun);
  assert.equal(g2.verdict, "missing-evidence");
  assert.ok(g2.missingEvidence.some((m) => m.includes("lavapipe")));

  const dirtySubmodule = makePassingPairedReport();
  dirtySubmodule.environment.excalidraw.clean = false;
  const g3 = evaluateGates(dirtySubmodule);
  assert.equal(g3.verdict, "invalid");
  assert.equal(exitCodeForVerdict(g3.verdict), 1);

  const badVariant = makePassingPairedReport();
  badVariant.pairVerification = { passed: false, errors: ["distinct-binaries: identical SHA-256"] };
  assert.equal(evaluateGates(badVariant).verdict, "invalid");
});

test("three-fixture size gate enforces counter, virtual-list, and excalidraw with ledger binding", () => {
  // Missing counter & virtual-list -> missing-evidence, promotion blocked
  const missingTwo = makePassingPairedReport();
  delete missingTwo.fixtures;
  const gMissing = evaluateGates(missingTwo);
  assert.equal(gMissing.verdict, "missing-evidence");
  assert.equal(gMissing.promotionVerdict, "blocked");
  assert.equal(gMissing.promotionAllowed, false);
  assert.deepEqual(gMissing.size.missingFixtures, ["counter", "virtual-list"]);
  assert.equal(gMissing.size.allThreeFixturesSmaller, false);
  assert.equal(gMissing.size.met50PctRuntimeObjective, true);

  // Larger virtual-list candidate -> fail
  const largerVL = makePassingPairedReport();
  largerVL.fixtures.sizes["virtual-list"].candidate.wholeBytes = 85 * MIB;
  const gFail = evaluateGates(largerVL);
  assert.equal(gFail.verdict, "fail");
  assert.equal(gFail.promotionVerdict, "fail");
  assert.deepEqual(gFail.size.failedFixtures, ["virtual-list"]);

  // Real ledger-delta (compare) across all 3 fixtures passes when runtime SHA-256s match
  const makeDelta = (fixture, baseWhole, candWhole, baseSha = BASE_SHA, candSha = CAND_SHA) => ({
    schemaVersion: 1,
    kind: "ledger-delta",
    baseline: {
      variant: "A",
      fixture,
      artifact: { runtime: { sha256: baseSha } },
      runtimeBytes: 90 * MIB,
      packBytes: baseWhole - 90 * MIB,
      wholeExecutableBytes: baseWhole,
      wholeBytes: baseWhole,
    },
    candidate: {
      variant: "C",
      fixture,
      artifact: { runtime: { sha256: candSha } },
      runtimeBytes: 41 * MIB,
      packBytes: candWhole - 41 * MIB,
      wholeExecutableBytes: candWhole,
      wholeBytes: candWhole,
    },
    delta: { wholeDeltaBytes: candWhole - baseWhole },
  });

  const rep = makePassingPairedReport();
  delete rep.fixtures;
  rep.artifacts.candidate.variant = "C";
  const ledgers = [
    makeDelta("counter", 91 * MIB, 42 * MIB),
    makeDelta("virtual-list", 92 * MIB, 43 * MIB),
    makeDelta("excalidraw", 102 * MIB, 58 * MIB),
  ];
  const gLedger = evaluateGates(rep, { ledgers });
  assert.equal(gLedger.verdict, "pass");
  assert.equal(gLedger.promotionVerdict, "pass");
  assert.equal(gLedger.size.allThreeFixturesSmaller, true);
  assert.equal(gLedger.size.fixtures.counter.wholeSmaller, true);
  assert.equal(gLedger.size.fixtures["virtual-list"].wholeSmaller, true);
  assert.equal(gLedger.size.fixtures.excalidraw.wholeSmaller, true);
  assert.equal(gLedger.size.met50PctRuntimeObjective, true);

  // Mismatched ledger runtime SHA-256 -> fails closed (invalid)
  const badLedgers = [
    makeDelta("counter", 91 * MIB, 42 * MIB, BASE_SHA, "f".repeat(64)),
    makeDelta("virtual-list", 92 * MIB, 43 * MIB),
    makeDelta("excalidraw", 102 * MIB, 58 * MIB),
  ];
  const ingestedBad = ingestLedgers(badLedgers, {
    expectedBaselineVariant: "A",
    expectedCandidateVariant: "C",
    expectedBaselineRuntimeSha256: BASE_SHA,
    expectedCandidateRuntimeSha256: CAND_SHA,
  });
  assert.ok(ingestedBad.bindingErrors.some((e) => e.includes("counter")));
  const gBadLedger = evaluateGates(rep, { ledgers: badLedgers });
  assert.equal(gBadLedger.verdict, "invalid");
  assert.equal(gBadLedger.promotionAllowed, false);
});

test("headless-rss memory diagnostics and release binding failures never pass release gates", () => {
  // Diagnostic headless-rss memory is explicitly excluded from 416 MiB windowed gate
  const diagMem = makePassingPairedReport();
  diagMem.workloads.memoryWarm.diagnostic = "headless-rss";
  diagMem.workloads.memoryWarm.promotionEligible = false;
  const gDiag = evaluateGates(diagMem);
  assert.equal(gDiag.verdict, "missing-evidence");
  assert.equal(gDiag.promotionAllowed, false);
  assert.equal(gDiag.absolute.memoryWarm.status, "missing-evidence");
  assert.equal(gDiag.absolute.memoryWarm.diagnosticOnly, true);
  assert.equal(gDiag.absolute.memoryWarm.diagnosticMedianPeakMiB, 260);
  assert.equal(gDiag.absolute.memoryWarm.medianPeakMiB, null);

  // Release binding mismatch fails closed as invalid
  const badBind = makePassingPairedReport();
  badBind.releaseBinding = {
    evidenceProvided: true,
    bound: false,
    passed: false,
    platform: "linux-x64",
    errors: ["release-compact-sha256: mismatch"],
    warnings: [],
  };
  const gBind = evaluateGates(badBind);
  assert.equal(gBind.verdict, "invalid");
  assert.equal(gBind.promotionVerdict, "fail");
  assert.equal(gBind.promotionAllowed, false);
  assert.equal(gBind.releaseBinding.status, "invalid");
});

test("small or incomplete pairs, missing intervals, and baseline noise block promotion", () => {
  const old = makePassingPairedReport();
  old.workloads.pan.paired.deadlineRatio.pairs = 3;
  old.workloads.typing.paired.targets.excalidraw.p95Ms.pairs = 3;
  const gates = evaluateGates(old);
  assert.equal(gates.relative.panOnTime.ci95DiffPp, null);
  assert.equal(gates.relative.typingP95.ci95Pct, null);
  assert.equal(gates.relative.panOnTime.status, "inconclusive");
  assert.equal(gates.relative.typingP95.status, "inconclusive");
  assert.equal(gates.promotionAllowed, false);

  for (const mutate of [
    (w) => { w.startupCold.noise.baseline.status = "noisy"; },
    (w) => { w.startupWarm.paired.firstPresentedFrameMs.droppedPairs = 1; },
    (w) => { w.memoryWarm.paired.peakProcessTreeRssBytes.ci95MedianDeltaPct = null; },
    (w) => { w.pan.paired.deadlineRatio.ci95MedianDiff = [0.01, -0.001]; },
    (w) => { delete w.pan.noise.candidate; },
    (w) => { w.typing.baseline.targets.excalidraw.perRunP95Ms[0] = 90; },
    (w) => { w.typing.candidate.targets.excalidraw.perRunP95Ms.pop(); },
    (w) => { w.typing.candidate.targets.excalidraw.p95Ms = 33.2; },
  ]) {
    const changed = makePassingPairedReport();
    mutate(changed.workloads);
    assert.equal(evaluateGates(changed).promotionAllowed, false, String(mutate));
  }
});

test("a fast warm launch cannot mask an absolute cold startup failure", () => {
  const report = makePassingPairedReport();
  report.workloads.startupCold.candidate.firstPresentedFrameMs.median = 1500;
  const result = evaluateGates(report);
  assert.equal(result.absolute.startup.source, "startupCold");
  assert.equal(result.absolute.startup.status, "fail");
  assert.equal(result.promotionAllowed, false);
});
