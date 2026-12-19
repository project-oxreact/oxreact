// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import fs from "node:fs";
import test from "node:test";

import { compareBenchmarkReports, parseCliArgs } from "../../../scripts/aot/benchmark.mjs";
import { summarizePeaks, workloadDetails } from "../../../scripts/aot/benchmark-attribution.mjs";
import {
  MIN_CONFIDENCE_PAIRS, comparePaired, evaluateNoise, percentileNearestRank, round, summarizeDistribution,
} from "../../../scripts/aot/benchmark-stats.mjs";

test("recorded Linux pairs retain dispersion, and 300 keys or slots do not supply 300 independent runs", () => {
  const { measurements } = JSON.parse(fs.readFileSync(new URL("./results/linux-x64-instrumented.json", import.meta.url)));
  const roles = ["baseline", "candidate"];
  const values = (key, map) => roles.map((role) => measurements[key]
    .filter((r) => r.valid && r.role === role && (!r.target || r.target === "excalidraw"))
    .sort((a, b) => a.pair - b.pair).map(map));
  const cold = comparePaired(...values("startupCold", (r) => r.firstPresentedFrameMs));
  assert.equal(round(cold.medianDeltaPct, 2), 198.63);
  assert.equal(cold.candidate.min, 629.46);
  assert.equal(evaluateNoise(cold.candidate, "startup").status, "noisy");
  assert.ok(cold.ci95MedianDeltaPct[0] > 5);

  const pan = comparePaired(...values("pan", (r) => r.deadlineRatio), { digits: 4 });
  assert.equal(pan.pairs, 3);
  assert.equal(pan.ci95MedianDiff, null);
  assert.equal(pan.bootstrapResamples, 0);
  const lines = workloadDetails("pan", { paired: { deadlineRatio: pan } });
  assert.match(lines.join(" "), /Observed pair changes \[-5, -0.33\] pp, interval unavailable/);

  const keys = values("typing", (r) => r.latenciesMs);
  const p95s = keys.map((runs) => runs.map((keys) => round(percentileNearestRank(keys, 0.95), 1)));
  const typing = comparePaired(...p95s);
  assert.deepEqual(p95s, [[37.4, 36.2, 32.7], [27.9, 27, 29]]);
  assert.equal(typing.ci95MedianDeltaPct, null);
  assert.equal(typing.ci95PairedDeltaPct, null);
  assert.equal(evaluateNoise(typing.candidate, "typing").status, "quiet");
  assert.equal(evaluateNoise(summarizeDistribution(keys[1].flat()), "typing").status, "noisy");
});

test("confidence floor applies after dropping incomplete pairs and keeps the budget boundary precise", () => {
  const base = Array(MIN_CONFIDENCE_PAIRS).fill(100000);
  const cand = base.map((x) => x + 1);
  const result = comparePaired(base, cand);
  assert.ok(result.medianDeltaPct > 0);
  assert.ok(result.ci95MedianDeltaPct[1] > 0);
  cand[1] = null;
  assert.equal(comparePaired(base, cand).ci95MedianDeltaPct, null);
  const opts = parseCliArgs(["run"]);
  for (const n of [opts.interactionPairs, opts.panRuns, opts.typingRuns]) assert.equal(n, 10);
});

test("peak attribution distinguishes concurrent tree samples, corrections and sparse GPU checkpoints", () => {
  const stats = summarizePeaks([
    { sampledPeakTreeRssBytes: 90, rootVmHwmBytes: 85, maxChildRssBytes: 15, peakProcessTreeRssBytes: 100,
      phases: [{ id: "draw", processTreeRssBytes: 88 }], sampledMaxBytes: { gpu: { allocatedBytes: 20 } } },
    { sampledPeakTreeRssBytes: 100, rootVmHwmBytes: 100, maxChildRssBytes: 0, peakProcessTreeRssBytes: 100,
      phases: [{ id: "draw", processTreeRssBytes: 92 }] },
  ]);
  assert.equal(stats.correctedRuns, 1);
  assert.equal(stats.maxCorrectionBytes, 10);
  assert.equal(stats.sampledTreeMedianBytes, 95);
  assert.equal(stats.childPeakMedianBytes, 7.5);
  assert.equal(stats.checkpointTreeMedianBytes.draw, 90);
  assert.equal(stats.gpuAllocatedMedianBytes, 20);
  assert.equal(stats.gpuReservedMedianBytes, null);
  assert.equal(summarizePeaks([]).maxCorrectionBytes, null);
});

test("reproduction needs separate captures with the same artifact, settings and both roles inside bounds", () => {
  const side = {
    firstPresentedFrameMs: { median: 200 }, firstWorkingInteractionMs: { median: 320 },
    peakProcessTreeRssBytes: { median: 300 * 1048576 }, medianDeadlineRatio: 1,
    targets: { excalidraw: { p95Ms: 30 } },
  };
  const first = {
    generatedAt: "2026-12-01T12:00:00Z", mode: "paired", config: { order: "ab-ba" },
    artifacts: { baseline: { sha256: "a".repeat(64) }, candidate: { sha256: "b".repeat(64) } },
    environment: { lockfiles: { "Cargo.lock": { sha256: "1" } } },
    workloads: Object.fromEntries(["startupCold", "startupWarm", "interactionCold", "interactionWarm",
      "memoryCold", "memoryWarm", "pan", "typing"].map((k) =>
      [k, { baseline: structuredClone(side), candidate: structuredClone(side) }])),
  };
  const second = { ...structuredClone(first), generatedAt: "2026-12-02T12:00:00Z" };
  assert.equal(compareBenchmarkReports(first, first).passed, false);
  assert.equal(compareBenchmarkReports(first, second).passed, true);
  for (const change of [
    (r) => { r.artifacts.baseline.sha256 = "c".repeat(64); },
    (r) => { r.config.order = "ab"; },
    (r) => { r.environment.lockfiles["Cargo.lock"].sha256 = "2"; },
    (r) => { r.environment.display = { nvidiaDriver: "other" }; },
  ]) {
    const changed = structuredClone(second);
    change(changed);
    assert.equal(compareBenchmarkReports(first, changed).status, "env-mismatch");
  }
  second.workloads.memoryCold.baseline.peakProcessTreeRssBytes.median *= 1.2;
  assert.equal(compareBenchmarkReports(first, second).status, "drifted");
});
