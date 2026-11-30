// SPDX-License-Identifier: MIT
// Unit tests for the Excalidraw release report (verdict gating and schema completeness).

import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";

import { repoRoot } from "./build.mjs";
import { compareCheckpoints } from "./flow/state.mjs";
import { scratchTempDir } from "./platform.mjs";
import { computeVerdict, generateExcalidrawSummary, summarizeMemory, summarizeTyping, withoutHome } from "./summary.mjs";

function passingE2eLeg() {
  return {
    nativeMode: "gating",
    nativeStatus: "passing",
    sameFlow: true,
    domComparison: { status: "passing", matched: 20, total: 20, mismatched: 0 },
    chromium: { status: "passing" },
    native: { status: "passing" },
  };
}

function allPassingReport() {
  return {
    packaging: { status: "passing" },
    startup: { status: "passing" },
    e2e: {
      headless: passingE2eLeg(),
      windowed: passingE2eLeg(),
    },
    scenes: {
      chromium: { status: "passing" },
      native: { status: "passing" },
      nativeByAdapter: {
        software: { status: "passing" },
        auto: { status: "passing" },
      },
    },
    pan: { status: "passing" },
    memory: { status: "passing" },
    typing: { status: "passing" },
    checks: { checkSh: "passed", lavapipe: "passed" },
  };
}

function measuredMemory(overrides = {}) {
  return {
    status: "measured",
    method: "VmHWM",
    runs: 3,
    valid: true,
    invalidReasons: [],
    medianPeakBytes: 300 * 1024 * 1024,
    medianPeakMiB: 300,
    limitBytes: 400 * 1024 * 1024,
    passed: true,
    samples: [{ peakBytes: 290 * 1024 * 1024 }, { peakBytes: 300 * 1024 * 1024 }, { peakBytes: 310 * 1024 * 1024 }],
    ...overrides,
  };
}

function measuredTyping(overrides = {}) {
  const target = { runs: 3, valid: true, invalidReasons: [], count: 300, p50Ms: 18, p95Ms: 32, maxMs: 40, passed: true };
  return {
    status: "measured",
    refreshHz: 60,
    limitP95Ms: 50,
    valid: true,
    passed: true,
    targets: { excalidraw: { ...target }, textarea: { ...target, p95Ms: 16 } },
    ...overrides,
  };
}

test("compareCheckpoints fails on DOM or scene drift between Chromium and native", () => {
  const base = {
    dom: {
      excalidraw: true,
      canvases: 2,
      toolbarButtons: 12,
      dark: false,
      theme: null,
      libraryOpen: false,
      wysiwyg: null,
      zoomText: "100%",
      canvasFilled: true,
      canvas: { x: 0, y: 0, width: 1280, height: 800 },
    },
    elements: ["rectangle"],
    texts: [],
    appTheme: "light",
  };
  const ok = compareCheckpoints(
    [{ id: "draw-rectangle", status: "pass", checkpoint: base }],
    [{ id: "draw-rectangle", status: "pass", checkpoint: structuredClone(base) }],
  );
  assert.equal(ok.passed, true);
  assert.equal(ok.matched, 1);
  assert.equal(ok.mismatched, 0);

  const drifted = structuredClone(base);
  drifted.dom.dark = true;
  const bad = compareCheckpoints(
    [{ id: "draw-rectangle", status: "pass", checkpoint: base }],
    [{ id: "draw-rectangle", status: "pass", checkpoint: drifted }],
  );
  assert.equal(bad.passed, false);
  assert.equal(bad.mismatched, 1);
  assert.equal(bad.mismatches[0].diffs[0].field, "dom.dark");
});

test("computeVerdict passes only when every native leg and both checks pass", () => {
  const full = allPassingReport();
  assert.deepEqual(computeVerdict(full), { verdict: "passing", blockers: [] });

  const mutations = [
    ["packaging", (r) => { r.packaging.status = "failing"; }],
    ["startup", (r) => { r.startup.status = "failing"; }],
    ["e2e.headless.native", (r) => { r.e2e.headless.native.status = "failing"; }],
    ["e2e.headless.nativeMode", (r) => { r.e2e.headless.nativeMode = "report-only"; }],
    ["e2e.headless.domComparison", (r) => { r.e2e.headless.domComparison.status = "failing"; }],
    ["e2e.windowed.native", (r) => { r.e2e.windowed.native.status = "failing"; }],
    ["e2e.windowed.nativeMode", (r) => { r.e2e.windowed.nativeMode = "report-only"; }],
    ["e2e.windowed.domComparison", (r) => { r.e2e.windowed.domComparison.status = "failing"; }],
    ["scenes.native", (r) => { r.scenes.native.status = "blocked"; }],
    ["scenes.nativeByAdapter.software", (r) => { r.scenes.nativeByAdapter.software.status = "failing"; }],
    ["scenes.nativeByAdapter.auto", (r) => { r.scenes.nativeByAdapter.auto.status = "not-run"; }],
    ["pan", (r) => { r.pan.status = "failing"; }],
    ["pan", (r) => { r.pan.reportOnly = true; }],
    ["memory", (r) => { r.memory.status = "failing"; }],
    ["memory", (r) => { delete r.memory; }],
    ["typing", (r) => { r.typing.status = "invalid"; }],
    ["typing", (r) => { delete r.typing; }],
    ["checks.checkSh", (r) => { r.checks.checkSh = "not-recorded"; }],
    ["checks.lavapipe", (r) => { r.checks.lavapipe = "not-recorded"; }],
  ];

  for (const [label, mutate] of mutations) {
    const copy = structuredClone(full);
    mutate(copy);
    const out = computeVerdict(copy);
    assert.equal(out.verdict, "blocked", `expected blocked when ${label} is not passing`);
    assert.ok(out.blockers.some((entry) => entry.startsWith(label)), `expected blocker for ${label}: ${out.blockers}`);
  }
});

test("generateExcalidrawSummary folds in packaging, startup, e2e, scenes, and pan without dirtying results", () => {
  const outPath = path.join(repoRoot, "target/excalidraw/summary-test.json");
  const report = generateExcalidrawSummary({
    outPath,
    checkSh: "passed",
    lavapipe: "passed",
  });

  assert.equal(fs.existsSync(outPath), true);
  assert.equal(report.packaging.status, "passing");
  assert.equal(report.packaging.noPatches, true);
  assert.equal(report.packaging.oneBinary, true);
  assert.equal(report.packaging.systemLibsOnly, true);
  assert.equal(report.startup.status, "passing");
  assert.ok(report.startup.medianMs < 1500);
  assert.equal(report.e2e.headless.chromium.passed, 20);
  assert.equal(report.e2e.headless.native.passed, 20);
  assert.equal(report.e2e.windowed.chromium.passed, 20);
  assert.equal(report.e2e.windowed.native.passed, 20);
  assert.equal(report.scenes.chromium.passed, 10);
  assert.equal(
    report.pan.status,
    report.pan.passed ? "passing" : report.pan.valid ? "failing" : "invalid",
  );

  if (report.verdict === "passing") {
    assert.equal(report.scenes.native.status, "passing");
    assert.equal(report.scenes.nativeByAdapter.software.status, "passing");
    assert.equal(report.scenes.nativeByAdapter.auto.status, "passing");
    assert.equal(report.pan.status, "passing");
  } else {
    assert.equal(report.verdict, "blocked");
    assert.ok(report.blockers.length > 0);
  }
});

test("generateExcalidrawSummary ignores platform-suffixed reports", () => {
  const inputDir = scratchTempDir(repoRoot, "excalidraw-summary-platform-");
  try {
    fs.copyFileSync(
      path.join(repoRoot, "tests/results/excalidraw/packaging.json"),
      path.join(inputDir, "packaging.json"),
    );
    fs.writeFileSync(
      path.join(inputDir, "packaging-macos.json"),
      JSON.stringify({
        pass: false,
        expectedTag: "v0.18.1",
        submodule: { clean: false, matchesTag: false },
        binary: {},
        libraries: {},
        smoke: {},
      }),
    );
    fs.mkdirSync(path.join(inputDir, "scenes"));
    fs.writeFileSync(
      path.join(inputDir, "scenes", "summary.json"),
      JSON.stringify({
        status: "passing",
        total: 10,
        passed: 10,
        failed: 0,
        tolerance: { maxChannelDelta: 8, maxDiffRatio: 0.005 },
        native: { status: "passing", total: 10, passed: 10, failed: 0, scenes: [] },
      }),
    );
    fs.mkdirSync(path.join(inputDir, "scenes-macos"));
    fs.writeFileSync(
      path.join(inputDir, "scenes-macos", "summary.json"),
      JSON.stringify({ status: "failing", total: 10, passed: 0, failed: 10, scenes: [] }),
    );

    const report = generateExcalidrawSummary({ inputDir, outPath: null });
    assert.equal(report.packaging.status, "passing");
    assert.equal(report.scenes.chromium.status, "passing");
    assert.equal(report.scenes.chromium.passed, 10);
  } finally {
    fs.rmSync(inputDir, { recursive: true, force: true });
  }
});

test("summarizeMemory gates the median peak on its limit and needs valid runs", () => {
  assert.deepEqual(summarizeMemory(null).status, "not-run");
  assert.equal(summarizeMemory({ status: "not-run", reason: "no windows" }).reason, "no windows");

  const passing = summarizeMemory(measuredMemory());
  assert.equal(passing.status, "passing");
  assert.equal(passing.limitBytes, 400 * 1024 * 1024);
  assert.deepEqual(passing.peaksBytes, [290, 300, 310].map((mib) => mib * 1024 * 1024));

  const over = summarizeMemory(measuredMemory({ medianPeakBytes: 401 * 1024 * 1024, passed: false }));
  assert.equal(over.status, "failing");
  // The summary re-checks the limit, whatever the run recorded.
  assert.equal(summarizeMemory(measuredMemory({ medianPeakBytes: 401 * 1024 * 1024 })).status, "failing");

  const invalid = summarizeMemory(measuredMemory({ valid: false, invalidReasons: ["run 2: the workload failed"] }));
  assert.equal(invalid.status, "invalid");
  assert.deepEqual(invalid.invalidReasons, ["run 2: the workload failed"]);
});

test("summarizeTyping passes only when every target's p95 is within the limit", () => {
  assert.equal(summarizeTyping(null).status, "not-run");

  const passing = summarizeTyping(measuredTyping());
  assert.equal(passing.status, "passing");
  assert.equal(passing.targets.excalidraw.p95Ms, 32);
  assert.equal(passing.targets.textarea.status, "passing");

  const slow = measuredTyping();
  slow.targets.excalidraw.p95Ms = 51;
  assert.equal(summarizeTyping(slow).status, "failing");
  assert.equal(summarizeTyping(slow).targets.excalidraw.status, "failing");

  const invalid = measuredTyping();
  invalid.targets.textarea.valid = false;
  invalid.targets.textarea.invalidReasons = ["run 1: 3 keys have no presented frame after them"];
  assert.equal(summarizeTyping(invalid).status, "invalid");

  const missing = measuredTyping();
  delete missing.targets.textarea;
  assert.equal(summarizeTyping(missing).status, "not-run");
  assert.equal(summarizeTyping(missing).targets.textarea.status, "not-run");
});

test("generateExcalidrawSummary folds memory.json and typing.json into the verdict", () => {
  const inputDir = scratchTempDir(repoRoot, "excalidraw-summary-budgets-");
  try {
    const empty = generateExcalidrawSummary({ inputDir, outPath: null });
    assert.equal(empty.memory.status, "not-run");
    assert.equal(empty.typing.status, "not-run");
    assert.ok(empty.blockers.includes("memory: not-run"));
    assert.ok(empty.blockers.includes("typing: not-run"));

    fs.writeFileSync(path.join(inputDir, "memory.json"), JSON.stringify(measuredMemory()));
    fs.writeFileSync(path.join(inputDir, "typing.json"), JSON.stringify(measuredTyping()));
    const measured = generateExcalidrawSummary({ inputDir, outPath: null });
    assert.equal(measured.memory.status, "passing");
    assert.equal(measured.typing.status, "passing");
    assert.ok(!measured.blockers.some((entry) => entry.startsWith("memory") || entry.startsWith("typing")));
  } finally {
    fs.rmSync(inputDir, { recursive: true, force: true });
  }
});

test("reports write the home directory as ~", () => {
  const home = path.join(path.sep, "home", "demo");
  assert.equal(withoutHome(path.join(home, ".cache", "chrome"), home), `~${path.sep}.cache${path.sep}chrome`);
  assert.equal(withoutHome(home, home), "~");
  assert.equal(withoutHome(path.join(path.sep, "usr", "bin", "chromium"), home), path.join(path.sep, "usr", "bin", "chromium"));
  assert.equal(withoutHome(`${home}2${path.sep}chrome`, home), `${home}2${path.sep}chrome`);
  assert.equal(withoutHome(null, home), null);
});
