// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";

import { CATEGORIES } from "../../../scripts/aot/ledger-common.mjs";
import {
  compareLedgers,
  measureArtifact,
  summarizePairedResults,
} from "../../../scripts/aot/ledger-lib.mjs";
import {
  assertCliError,
  makePack,
  makeTempDir,
  repoRoot,
  runLedger,
} from "./helpers.mjs";

function categoriesWith(v8 = 0, rest = 0) {
  const categories = Object.fromEntries(CATEGORIES.map((category) => [category, 0]));
  categories.v8 = v8;
  categories.unknown = rest;
  return categories;
}

function fakeLedger({ runtimeBytes, packBytes = 0, wholeExecutableBytes = runtimeBytes, installedBundleBytes, wholeBytes, compressedBytes = null, compressedByMethod = {}, categories = null, label = null, variant = null }) {
  const installed = installedBundleBytes ?? wholeBytes;
  return {
    schemaVersion: 1,
    kind: "ledger",
    generatedAt: "2026-01-01T00:00:00.000Z",
    fixture: null,
    label,
    variant,
    artifact: { path: `/fake/${label ?? "app"}`, kind: "binary", runtime: { bytes: runtimeBytes } },
    distribution: { runtimeBytes, packBytes },
    runtimeBytes,
    appBytes: packBytes,
    packBytes,
    wholeExecutableBytes,
    installedBundleBytes: installed,
    wholeBytes,
    helperBytes: 0,
    compressedBytes,
    compressedByMethod,
    attribution: categories ? { totalBytes: runtimeBytes, categories } : null,
    warnings: [],
  };
}

const sampleReport = {
  mode: "paired",
  gates: { verdict: "pass", promotionAllowed: true },
  workloads: {
    "startup-cold": {
      status: "measured",
      paired: { medianDeltaPct: -3.25, ci95Pct: [-4.1, -2.2], noiseStatus: "low" },
      summary: { n: 10, median: 100, mean: 101, p50: 100, p95: 120, min: 90, max: 130, sd: 4 },
      raw: [1, 2, 3],
    },
    typing: { status: "missing-evidence", paired: null },
  },
};

test("paired benchmark result summaries keep deltas and drop raw arrays", () => {
  const summary = summarizePairedResults(sampleReport, "report.json");
  assert.equal(summary.kind, "benchmark-report");
  assert.equal(summary.source, "report.json");
  assert.equal(summary.mode, "paired");
  assert.equal(summary.verdict, "pass");
  assert.equal(summary.promotionAllowed, true);
  assert.equal(summary.workloads["startup-cold"].status, "measured");
  assert.equal(summary.workloads["startup-cold"].medianDeltaPct, -3.25);
  assert.equal(summary.workloads["startup-cold"].noiseStatus, "low");
  assert.deepEqual(summary.workloads["startup-cold"].ci95Pct, [-4.1, -2.2]);
  assert.equal(summary.workloads["startup-cold"].workloadSummary.n, 10);
  assert.equal(summary.workloads["startup-cold"].raw, undefined);
  assert.equal(summary.workloads.typing.status, "missing-evidence");

  assert.equal(summarizePairedResults(null), null);
  const arraySummary = summarizePairedResults([{ name: "a", value: 1 }], "arr");
  assert.equal(arraySummary.kind, "array");
  assert.equal(arraySummary.results.length, 1);
  const fixturesSummary = summarizePairedResults({ label: "M0", fixtures: { counter: { note: "kept" } } }, "f");
  assert.equal(fixturesSummary.kind, "fixtures");
  assert.deepEqual(fixturesSummary.fixtures.counter, { note: "kept" });
  const provided = summarizePairedResults({ custom: 7 }, "raw");
  assert.equal(provided.kind, "provided");
  assert.deepEqual(provided.results, { custom: 7 });
});

test("compare computes relative deltas, size objectives, moved bytes and category deltas", () => {
  const baseline = fakeLedger({
    runtimeBytes: 1000, packBytes: 200, wholeExecutableBytes: 1200,
    wholeBytes: 1200, compressedBytes: 600, compressedByMethod: { "xz-9": 600 },
    categories: categoriesWith(700, 300), label: "baseline", variant: "A",
  });
  const candidate = fakeLedger({
    runtimeBytes: 400, packBytes: 300, wholeExecutableBytes: 700,
    wholeBytes: 700, compressedBytes: 380, compressedByMethod: { "xz-9": 380, "zstd-19": 400 },
    categories: categoriesWith(250, 150), label: "candidate", variant: "B",
  });
  const delta = compareLedgers(baseline, candidate, {
    pairedResults: sampleReport, pairedSource: "report.json",
  });
  assert.equal(delta.kind, "ledger-delta");
  assert.equal(delta.delta.metrics.runtimeBytes.deltaBytes, -600);
  assert.equal(delta.delta.metrics.runtimeBytes.deltaPct, -60);
  assert.equal(delta.delta.metrics.runtimeBytes.reductionPct, 60);
  assert.equal(delta.delta.metrics.wholeBytes.deltaBytes, -500);
  assert.equal(delta.delta.runtimeReductionPct, 60);
  assert.equal(delta.delta.wholeReductionPct, 41.666667);
  assert.equal(delta.delta.wholeDeltaBytes, -500);
  assert.equal(delta.delta.wholeSmaller, true);
  assert.equal(delta.delta.movedBytesDetected, false);
  assert.equal(delta.delta.met50PctRuntimeObjective, true);
  assert.equal(delta.delta.compression["xz-9"].reductionPct, 36.666667);
  assert.equal(delta.delta.compression["zstd-19"].baseline, null);
  assert.equal(delta.delta.compression["zstd-19"].candidate, 400);
  assert.equal(delta.delta.compression["zstd-19"].deltaPct, null);
  assert.equal(delta.delta.categories.v8.reductionPct, 64.285714);
  assert.equal(delta.delta.categories.unknown.deltaBytes, -150);
  // Benchmark block compatibility: numeric compressed size on the summary.
  assert.equal(typeof delta.baseline.compressedBytes, "number");
  assert.equal(delta.baseline.compressedBytes, 600);
  assert.equal(delta.candidate.compressedBytes, 380);
  assert.equal(delta.candidate.compressedByMethod["zstd-19"], 400);
  assert.equal(delta.pairedFixtureResults.kind, "benchmark-report");
  assert.equal(delta.pairedFixtureResults.workloads["startup-cold"].medianDeltaPct, -3.25);

  const moved = compareLedgers(
    fakeLedger({ runtimeBytes: 1000, wholeBytes: 2000 }),
    fakeLedger({ runtimeBytes: 400, wholeBytes: 2100 }),
  );
  assert.equal(moved.delta.movedBytesDetected, true);
  assert.equal(moved.delta.wholeSmaller, false);
  assert.equal(moved.delta.runtimeReductionPct, 60);
  assert.equal(moved.delta.wholeReductionPct, -5);

  const zero = compareLedgers(
    fakeLedger({ runtimeBytes: 0, wholeBytes: 0 }),
    fakeLedger({ runtimeBytes: 10, wholeBytes: 10 }),
  );
  assert.equal(zero.delta.metrics.runtimeBytes.deltaPct, null);
  assert.equal(zero.delta.metrics.runtimeBytes.reductionPct, null);
  assert.equal(zero.delta.runtimeReductionPct, null);
  assert.equal(zero.delta.wholeSmaller, false);
  assert.equal(zero.delta.met50PctRuntimeObjective, null);
});

test("compare CLI validates files and accepts paired benchmark reports", () => {
  const dir = makeTempDir();
  try {
    const base = fakeLedger({ runtimeBytes: 100, wholeBytes: 100, label: "a" });
    const cand = fakeLedger({ runtimeBytes: 50, wholeBytes: 60, label: "b" });
    const basePath = path.join(dir, "base.json");
    const candPath = path.join(dir, "cand.json");
    const pairedPath = path.join(dir, "paired.json");
    const outPath = path.join(dir, "delta.json");
    fs.writeFileSync(basePath, JSON.stringify(base));
    fs.writeFileSync(candPath, JSON.stringify(cand));
    fs.writeFileSync(pairedPath, JSON.stringify(sampleReport));
    const result = runLedger([
      "compare", "--baseline", basePath, "--candidate", candPath,
      "--paired", pairedPath, "--out", outPath,
    ]);
    assert.equal(result.status, 0, result.stderr);
    const parsed = JSON.parse(result.stdout);
    assert.equal(parsed.kind, "ledger-delta");
    assert.equal(parsed.delta.runtimeReductionPct, 50);
    assert.equal(parsed.delta.met50PctRuntimeObjective, true);
    assert.equal(parsed.pairedFixtureResults.kind, "benchmark-report");
    assert.deepEqual(JSON.parse(fs.readFileSync(outPath, "utf8")), parsed);

    assertCliError(runLedger(["compare", "--baseline", basePath]), "BAD_ARGUMENT");
    assertCliError(runLedger(["compare", "--baseline", path.join(dir, "missing.json"), "--candidate", candPath]), "MISSING_FILE");
    const badJson = path.join(dir, "bad.json");
    fs.writeFileSync(badJson, "{not json");
    assertCliError(runLedger(["compare", "--baseline", badJson, "--candidate", candPath]), "MALFORMED_LEDGER");
    const wrongKind = path.join(dir, "wrong.json");
    fs.writeFileSync(wrongKind, JSON.stringify({ schemaVersion: 1, kind: "something-else" }));
    assertCliError(runLedger(["compare", "--baseline", wrongKind, "--candidate", candPath]), "MALFORMED_LEDGER");
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("measured pack pair compares compression and distribution sizes end to end", async () => {
  const dir = makeTempDir();
  try {
    const baselinePack = makePack([
      { path: "/app.js", mime: "text/javascript; charset=utf-8", data: Buffer.alloc(800, 0x61) },
      { path: "/index.html", mime: "text/html; charset=utf-8", data: Buffer.alloc(150, 0x62) },
    ]);
    const candidatePack = makePack([
      { path: "/app.js", mime: "text/javascript; charset=utf-8", data: Buffer.alloc(300, 0x61) },
      { path: "/index.html", mime: "text/html; charset=utf-8", data: Buffer.alloc(80, 0x62) },
    ]);
    const baselinePath = path.join(dir, "baseline.oxpak");
    const candidatePath = path.join(dir, "candidate.oxpak");
    fs.writeFileSync(baselinePath, baselinePack);
    fs.writeFileSync(candidatePath, candidatePack);
    const baseline = await measureArtifact({ artifactPath: baselinePath, compression: "gzip-9", label: "A", variant: "A" });
    const candidate = await measureArtifact({ artifactPath: candidatePath, compression: "gzip-9", label: "B", variant: "B" });
    const baselineJson = path.join(dir, "baseline.json");
    const candidateJson = path.join(dir, "candidate.json");
    fs.writeFileSync(baselineJson, JSON.stringify(baseline));
    fs.writeFileSync(candidateJson, JSON.stringify(candidate));
    const result = runLedger(["compare", "--baseline", baselineJson, "--candidate", candidateJson]);
    assert.equal(result.status, 0, result.stderr);
    const parsed = JSON.parse(result.stdout);
    assert.equal(parsed.baseline.wholeBytes, baseline.wholeBytes);
    assert.equal(parsed.candidate.wholeBytes, candidate.wholeBytes);
    assert.ok(parsed.delta.wholeDeltaBytes < 0);
    assert.equal(parsed.delta.wholeSmaller, true);
    assert.equal(parsed.delta.compression["gzip-9"].baseline, baseline.compressedBytes);
    assert.equal(parsed.delta.compression["gzip-9"].candidate, candidate.compressedBytes);
    assert.equal(parsed.delta.compression["gzip-9"].deltaBytes, candidate.compressedBytes - baseline.compressedBytes);
    assert.equal(typeof parsed.delta.compression["gzip-9"].reductionPct, "number");
    assert.equal(parsed.delta.metrics.packBytes.deltaBytes, candidate.wholeBytes - baseline.wholeBytes);
    assert.equal(parsed.delta.runtimeReductionPct, 0);
    assert.equal(parsed.delta.met50PctRuntimeObjective, false);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("suite measures fixture pairs, relative deltas and paired fixture results", async () => {
  const dir = makeTempDir();
  try {
    const baselinePack = makePack([
      { path: "/index.html", mime: "text/html; charset=utf-8", data: Buffer.alloc(500, 0x61) },
    ]);
    const candidatePack = makePack([
      { path: "/index.html", mime: "text/html; charset=utf-8", data: Buffer.alloc(200, 0x61) },
    ]);
    const basePath = path.join(dir, "base.oxpak");
    const candPath = path.join(dir, "cand.oxpak");
    fs.writeFileSync(basePath, baselinePack);
    fs.writeFileSync(candPath, candidatePack);
    const baseLedger = await measureArtifact({ artifactPath: basePath, compression: "none", label: "base-ledger", variant: "A" });
    const candLedger = await measureArtifact({ artifactPath: candPath, compression: "none", label: "cand-ledger", variant: "B" });
    const baseLedgerPath = path.join(dir, "base-ledger.json");
    const candLedgerPath = path.join(dir, "cand-ledger.json");
    fs.writeFileSync(baseLedgerPath, JSON.stringify(baseLedger));
    fs.writeFileSync(candLedgerPath, JSON.stringify(candLedger));
    const manifest = {
      schemaVersion: 1,
      label: "fixture suite",
      compression: "none",
      pairedResults: "benchmark-report.json",
      fixtures: [
        {
          name: "counter",
          kind: "react-counter",
          description: "conditional counter fixture",
          baseline: { artifact: "base.oxpak", label: "A", variant: "A" },
          candidate: { artifact: "cand.oxpak", variant: "B" },
          pairedResults: { medianDeltaPct: -1.5, note: "inline fixture evidence" },
        },
        {
          name: "virtual-list",
          baseline: "base-ledger.json",
          candidate: "cand-ledger.json",
          pairedFixtureResults: { custom: "declared evidence" },
        },
      ],
    };
    const manifestPath = path.join(dir, "manifest.json");
    const reportPath = path.join(dir, "benchmark-report.json");
    const outPath = path.join(dir, "suite-out.json");
    fs.writeFileSync(manifestPath, JSON.stringify(manifest));
    fs.writeFileSync(reportPath, JSON.stringify(sampleReport));
    const result = runLedger(["suite", "--manifest", manifestPath, "--out", outPath]);
    assert.equal(result.status, 0, result.stderr);
    const parsed = JSON.parse(result.stdout);
    assert.equal(parsed.kind, "ledger-suite");
    assert.equal(parsed.label, "fixture suite");
    assert.equal(parsed.fixtures.length, 2);
    const counter = parsed.fixtures[0];
    assert.equal(counter.name, "counter");
    assert.equal(counter.metadata.kind, "react-counter");
    assert.equal(counter.metadata.description, "conditional counter fixture");
    assert.equal(counter.baseline.wholeBytes, baselinePack.length);
    assert.equal(counter.candidate.wholeBytes, candidatePack.length);
    assert.equal(counter.delta.kind, "ledger-delta");
    assert.ok(counter.delta.delta.metrics.wholeBytes.deltaBytes < 0);
    assert.equal(counter.delta.pairedFixtureResults.kind, "provided");
    assert.equal(counter.delta.pairedFixtureResults.results.medianDeltaPct, -1.5);

    const list = parsed.fixtures[1];
    assert.equal(list.baseline.fixture, "virtual-list");
    assert.equal(list.candidate.fixture, "virtual-list");
    assert.equal(list.delta.delta.metrics.wholeBytes.reductionPct, counter.delta.delta.metrics.wholeBytes.reductionPct);
    assert.deepEqual(list.delta.pairedFixtureResults, { custom: "declared evidence" });
    assert.equal(parsed.pairedFixtureResults.kind, "benchmark-report");
    assert.equal(parsed.pairedFixtureResults.source, reportPath);
    assert.equal(parsed.pairedFixtureResults.workloads["startup-cold"].medianDeltaPct, -3.25);
    assert.deepEqual(JSON.parse(fs.readFileSync(outPath, "utf8")), parsed);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("suite manifest validation and malformed inputs fail closed", async () => {
  const dir = makeTempDir();
  try {
    const pack = makePack([{ path: "/a.txt", mime: "text/plain; charset=utf-8", data: Buffer.from("a") }]);
    fs.writeFileSync(path.join(dir, "a.oxpak"), pack);
    const runManifest = (name, value) => {
      const p = path.join(dir, name);
      fs.writeFileSync(p, typeof value === "string" ? value : JSON.stringify(value));
      return runLedger(["suite", "--manifest", p]);
    };
    assertCliError(runLedger(["suite", "--manifest", path.join(dir, "missing.json")]), "MISSING_FILE");
    assertCliError(runLedger(["suite"]), "BAD_ARGUMENT");
    assertCliError(runManifest("bad.json", "{bad"), "MALFORMED_MANIFEST");
    assertCliError(runManifest("no-fixtures.json", { schemaVersion: 1 }), "MALFORMED_MANIFEST");
    assertCliError(runManifest("bad-name.json", { fixtures: [{ baseline: { artifact: "a.oxpak" }, candidate: { artifact: "a.oxpak" } }] }), "MALFORMED_MANIFEST");
    assertCliError(runManifest("missing-side.json", { fixtures: [{ name: "x", baseline: { artifact: "a.oxpak" } }] }), "MALFORMED_MANIFEST");
    assertCliError(runManifest("missing-artifact.json", { fixtures: [{ name: "x", baseline: {}, candidate: { artifact: "a.oxpak" } }] }), "MALFORMED_MANIFEST");
    assertCliError(runManifest("missing-file.json", { fixtures: [{ name: "x", baseline: { artifact: "nope.oxpak" }, candidate: { artifact: "a.oxpak" } }] }), "MISSING_FILE");
    assertCliError(runManifest("bad-ledger.json", { fixtures: [{ name: "x", baseline: "not-json.json", candidate: "not-json.json" }] }), "MISSING_FILE");
    fs.writeFileSync(path.join(dir, "wrong-ledger.json"), JSON.stringify({ kind: "ledger", schemaVersion: 2 }));
    assertCliError(runManifest("wrong-ledger-manifest.json", { fixtures: [{ name: "x", baseline: "wrong-ledger.json", candidate: "wrong-ledger.json" }] }), "MALFORMED_LEDGER");
    const badCompression = runManifest("bad-compression.json", { compression: "nope", fixtures: [{ name: "x", baseline: { artifact: "a.oxpak" }, candidate: { artifact: "a.oxpak" } }] });
    assertCliError(badCompression, "BAD_ARGUMENT");
    // Explicit CLI --compression still overrides the manifest default.
    fs.writeFileSync(path.join(dir, "ok.json"), JSON.stringify({ fixtures: [{ name: "x", baseline: { artifact: "a.oxpak" }, candidate: { artifact: "a.oxpak" } }] }));
    const override = runLedger(["suite", "--manifest", path.join(dir, "ok.json"), "--compression", "none", "--out", path.join(dir, "ok-out.json")]);
    assert.equal(override.status, 0, override.stderr);
    void repoRoot;
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
