// SPDX-License-Identifier: MIT
// Unit tests for statistics, percentiles, paired bootstrap CIs, noise checks,
// M0 reproducibility, and environment pinning.

import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";

import { assertSafeOutputDir } from "../../../scripts/aot/benchmark.mjs";
import {
  compareEnvironmentPins,
  detectStrippedBinary,
  sha256DirectoryManifest,
  sha256File,
} from "../../../scripts/aot/benchmark-env.mjs";
import {
  buildInterleavedSchedule,
  comparePaired,
  evaluateNoise,
  evaluateReproducibility,
  median,
  percentileNearestRank,
  relativeReductionPct,
  summarizeDistribution,
} from "../../../scripts/aot/benchmark-stats.mjs";

test("percentiles and distribution summary handle normal, single, and empty inputs", () => {
  const empty = summarizeDistribution([]);
  assert.equal(empty.n, 0);
  assert.equal(empty.median, null);
  assert.equal(empty.p95, null);

  const single = summarizeDistribution([42.5]);
  assert.equal(single.n, 1);
  assert.equal(single.median, 42.5);
  assert.equal(single.sd, 0);

  // 100 values 1..100: nearest-rank p50 = 50, p95 = 95, p99 = 99; linear median = 50.5
  const seq = Array.from({ length: 100 }, (_, i) => i + 1);
  assert.equal(percentileNearestRank(seq, 0.5), 50);
  assert.equal(percentileNearestRank(seq, 0.95), 95);
  assert.equal(percentileNearestRank(seq, 0.99), 99);
  assert.equal(median(seq), 50.5);

  const dist = summarizeDistribution(seq, { digits: 2 });
  assert.equal(dist.n, 100);
  assert.equal(dist.min, 1);
  assert.equal(dist.max, 100);
  assert.equal(dist.median, 50.5);
  assert.equal(dist.p95, 95);
  assert.equal(dist.p99, 99);
  assert.ok(dist.iqr > 49 && dist.iqr < 50);
  assert.ok(dist.cv > 0.5);
});

test("buildInterleavedSchedule alternates ab-ba and rejects invalid inputs", () => {
  const sched = buildInterleavedSchedule(4, "ab-ba");
  assert.equal(sched.length, 8);
  assert.deepEqual(
    sched.map((s) => `${s.pair}:${s.role}`),
    [
      "1:baseline",
      "1:candidate",
      "2:candidate",
      "2:baseline",
      "3:baseline",
      "3:candidate",
      "4:candidate",
      "4:baseline",
    ],
  );

  const fixed = buildInterleavedSchedule(2, "ab");
  assert.deepEqual(
    fixed.map((s) => `${s.pair}:${s.role}`),
    ["1:baseline", "1:candidate", "2:baseline", "2:candidate"],
  );

  assert.throws(() => buildInterleavedSchedule(-1), /non-negative integer/);
  assert.throws(() => buildInterleavedSchedule(2, "random"), /unsupported interleaving order/);
});

test("comparePaired computes deterministic paired deltas, CIs, and handles dropped pairs", () => {
  const base = [100, 102, 98, 101, 99, 100, 103, 97, 101, 99];
  const cand = [80, 82, 78, 81, 79, 80, 83, 77, 81, 79];

  const r1 = comparePaired(base, cand, { seed: 42, resamples: 1000 });
  const r2 = comparePaired(base, cand, { seed: 42, resamples: 1000 });
  assert.deepEqual(r1, r2, "bootstrap CI must be deterministic for a fixed seed");
  assert.equal(r1.pairs, 10);
  assert.equal(r1.droppedPairs, 0);
  assert.equal(r1.medianDiff, -20);
  assert.equal(r1.medianDeltaPct, -20);
  assert.equal(r1.improvedPairs, 10);
  assert.equal(r1.regressedPairs, 0);
  assert.ok(r1.ci95MedianDeltaPct[0] < -15 && r1.ci95MedianDeltaPct[1] < -15);

  // Dropped pairs with nulls are excluded instead of treated as zero.
  const withNulls = comparePaired([100, null, 100], [90, 85, 92], { seed: 7 });
  assert.equal(withNulls.pairs, 2);
  assert.equal(withNulls.droppedPairs, 1);
  assert.equal(withNulls.medianDiff, -9);
});

test("evaluateNoise distinguishes quiet, noisy, and insufficient sample sets", () => {
  const quiet = summarizeDistribution([100, 101, 99, 100.5, 99.5, 100.2]);
  assert.equal(evaluateNoise(quiet, "startup").status, "quiet");

  const noisy = summarizeDistribution([60, 140, 75, 190, 55, 165]);
  const noisyRes = evaluateNoise(noisy, "startup");
  assert.equal(noisyRes.status, "noisy");
  assert.ok(noisyRes.reasons.length > 0);

  const tiny = summarizeDistribution([100, 101]);
  assert.equal(evaluateNoise(tiny, "startup").status, "insufficient");
});

test("relativeReductionPct implements oxreact-aot.md size formula", () => {
  assert.equal(relativeReductionPct(100, 50), 50);
  assert.equal(relativeReductionPct(80_000_000, 32_000_000), 60);
  assert.equal(relativeReductionPct(100, 110), -10);
  assert.equal(relativeReductionPct(0, 10), null);
  assert.equal(relativeReductionPct(null, 10), null);
});

test("evaluateReproducibility validates M0 two-run reproducibility and catches drift or env mismatch", () => {
  const run1 = {
    startupColdMedianMs: 120,
    startupWarmMedianMs: 88,
    interactionColdMedianMs: 820,
    interactionWarmMedianMs: 345,
    memoryColdMedianPeakBytes: 440 * 1024 * 1024,
    memoryWarmMedianPeakBytes: 310 * 1024 * 1024,
    typingExcalidrawP95Ms: 31.5,
    panMedianOnTimeRatio: 1.0,
  };
  const run2Good = {
    startupColdMedianMs: 124,
    startupWarmMedianMs: 90,
    interactionColdMedianMs: 820,
    interactionWarmMedianMs: 345,
    memoryColdMedianPeakBytes: 440 * 1024 * 1024,
    memoryWarmMedianPeakBytes: 314 * 1024 * 1024,
    typingExcalidrawP95Ms: 32.8,
    panMedianOnTimeRatio: 0.9967,
  };
  const good = evaluateReproducibility(run1, run2Good, { envComparison: { matched: true, differences: [] } });
  assert.equal(good.passed, true);
  assert.equal(good.status, "reproducible");

  const run2Drifted = { ...run2Good, startupWarmMedianMs: 145 };
  const drifted = evaluateReproducibility(run1, run2Drifted, { envComparison: { matched: true, differences: [] } });
  assert.equal(drifted.passed, false);
  assert.equal(drifted.status, "drifted");
  assert.ok(drifted.reasons.some((r) => r.includes("startup-warm")));

  const envBad = evaluateReproducibility(run1, run2Good, {
    envComparison: {
      matched: false,
      differences: [{ field: "display.adapter", first: "hardware", second: "software", severity: "error" }],
    },
  });
  assert.equal(envBad.passed, false);
  assert.equal(envBad.status, "env-mismatch");
});

test("environment pin hashing, ELF stripped detection, and pin comparison work accurately", () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-bench-env-"));
  try {
    const f1 = path.join(dir, "a.txt");
    const f2 = path.join(dir, "sub", "b.txt");
    fs.mkdirSync(path.dirname(f2), { recursive: true });
    fs.writeFileSync(f1, "hello");
    fs.writeFileSync(f2, "world");

    const m1 = sha256DirectoryManifest(dir);
    assert.equal(m1.exists, true);
    assert.equal(m1.fileCount, 2);
    assert.equal(m1.totalBytes, 10);
    assert.equal(sha256File(f1).length, 64);

    // Modify one byte -> manifest digest must change.
    fs.writeFileSync(f2, "World");
    const m2 = sha256DirectoryManifest(dir);
    assert.notEqual(m1.sha256, m2.sha256);

    // Synthetic ELF64 stripped (no section headers) vs unstripped (contains SHT_SYMTAB = 2)
    const strippedPath = path.join(dir, "stripped.elf");
    const elfStripped = Buffer.alloc(64);
    elfStripped.set([0x7f, 0x45, 0x4c, 0x46, 2, 1, 1], 0); // ELF64 LE
    fs.writeFileSync(strippedPath, elfStripped);
    assert.equal(detectStrippedBinary(strippedPath), true);

    const unstrippedPath = path.join(dir, "unstripped.elf");
    const elfUnstripped = Buffer.alloc(64 + 64 * 2);
    elfUnstripped.set([0x7f, 0x45, 0x4c, 0x46, 2, 1, 1], 0);
    elfUnstripped.writeBigUInt64LE(64n, 40); // e_shoff = 64
    elfUnstripped.writeUInt16LE(64, 58); // e_shentsize = 64
    elfUnstripped.writeUInt16LE(2, 60); // e_shnum = 2
    elfUnstripped.writeUInt32LE(2, 64 + 64 + 4); // section 1 sh_type = SHT_SYMTAB (2)
    fs.writeFileSync(unstrippedPath, elfUnstripped);
    assert.equal(detectStrippedBinary(unstrippedPath), false);

    // compareEnvironmentPins detects hard vs warning mismatches
    const pinA = {
      host: { platform: "linux", arch: "x64", cpuModel: "Ryzen", cpuGovernor: "performance" },
      display: { adapter: "hardware", headless: false, lavapipe: false, panHz: 180, typingHz: 60, viewport: { width: 1280, height: 800 } },
      appInputs: { indexHtmlSha256: "aaa", dist: { sha256: "bbb" }, scenes: { sha256: "ccc" } },
      excalidraw: { head: "abc", clean: true },
    };
    const pinB = structuredClone(pinA);
    pinB.host.cpuGovernor = "powersave";
    const warnOnly = compareEnvironmentPins(pinA, pinB);
    assert.equal(warnOnly.matched, true);
    assert.equal(warnOnly.exactMatch, false);

    const pinC = structuredClone(pinA);
    pinC.appInputs.dist.sha256 = "zzz";
    const hardDiff = compareEnvironmentPins(pinA, pinC);
    assert.equal(hardDiff.matched, false);
    assert.ok(hardDiff.differences.some((d) => d.field === "appInputs.dist.sha256" && d.severity === "error"));

    // Guard against writing into pinned tests/results/
    assert.throws(() => assertSafeOutputDir("tests/results/excalidraw"), /pinned reports/);
    assert.throws(() => assertSafeOutputDir("tests/results"), /pinned reports/);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
