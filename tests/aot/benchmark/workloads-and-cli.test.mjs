// SPDX-License-Identifier: MIT
// Integration tests exercising real child-process invocations, interleaved
// cold/warm execution, process-tree RSS summation, frame timeline extraction,
// build timing/memory measurement, and CLI subcommands (verify/run/evaluate/reproduce).

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";

import {
  extractFrameMetricsFromTimeline,
  measureBuildMetrics,
  readProcessTreeRss,
  runInterleavedStartup,
  runProcessTreeMemorySample,
} from "../../../scripts/aot/benchmark-workloads.mjs";
import { inspectArtifact } from "../../../scripts/aot/benchmark-variants.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const BENCHMARK_CLI = path.resolve(__dirname, "../../../scripts/aot/benchmark.mjs");

function makeMockRuntime(filePath, { engine = "v8", delayColdMs = 35, delayWarmMs = 15, failOnRun = false } = {}) {
  const isV8 = engine === "v8";
  const body = `#!/usr/bin/env node
import fs from "node:fs";
import path from "node:path";
const args = process.argv.slice(2);
if (args.includes("--aot-descriptor")) {
  if (${JSON.stringify(isV8)}) { console.error("unknown flag --aot-descriptor"); process.exit(2); }
  console.log(JSON.stringify({ schema: 1, engine: ${JSON.stringify(engine)}, engineBuild: "mock-1.0", runtime: "compact", parser: true }));
  process.exit(0);
}
if (args.includes("--version")) {
  console.log(${JSON.stringify(isV8 ? "oxreact-runtime 0.6.1" : "oxreact-compact 0.1.0")});
  process.exit(0);
}
if (args.includes("--third-party-notices")) {
  if (${JSON.stringify(isV8)}) { console.log("Google V8 (rusty_v8)"); process.exit(0); }
  process.exit(2);
}
if (${JSON.stringify(failOnRun)}) {
  console.error("simulated runtime crash");
  process.exit(42);
}
const cacheDir = process.env.XDG_CACHE_HOME;
const cacheMarker = cacheDir ? path.join(cacheDir, "oxreact-bench-warm.marker") : null;
const isWarm = Boolean(cacheMarker && fs.existsSync(cacheMarker) && process.env.MESA_SHADER_CACHE_DISABLE !== "true");
if (cacheMarker && process.env.MESA_SHADER_CACHE_DISABLE !== "true") {
  fs.mkdirSync(cacheDir, { recursive: true });
  fs.writeFileSync(cacheMarker, "warm");
}
const sleepMs = isWarm ? ${delayWarmMs} : ${delayColdMs};
setTimeout(() => {
  if (${JSON.stringify(isV8)}) {
    console.error("oxreact-startup pack-v8-and-event-loop 5.100 ms");
    console.error("oxreact-startup first-resource-drain-and-latch 0.900 ms");
    console.error("oxreact-startup first-render-encode 0.800 ms");
    console.error("oxreact-runtime presented its first frame");
  } else {
    console.error("oxreact-startup pack-compact-init 2.400 ms");
    console.error("oxreact-startup first-resource-drain-and-latch 0.700 ms");
    console.error("oxreact-startup first-render-encode 0.650 ms");
    console.error("oxreact-compact presented its first frame");
  }
  if (args.includes("--headless")) {
    console.log(JSON.stringify({ engine: ${JSON.stringify(engine)}, results: [], shutdown: true }));
  }
  process.exit(0);
}, sleepMs);
`;
  fs.writeFileSync(filePath, body, "utf8");
  fs.chmodSync(filePath, 0o755);
  return filePath;
}

test("readProcessTreeRss sums parent, child, and grandchild /proc RSS accurately", () => {
  const fakeFs = {
    "/proc/100/status": "VmHWM:\t10000 kB\nVmRSS:\t8000 kB\n",
    "/proc/100/task/100/children": "200 201\n",
    "/proc/200/status": "VmHWM:\t4000 kB\nVmRSS:\t3000 kB\n",
    "/proc/200/task/200/children": "300\n",
    "/proc/201/status": "VmHWM:\t2000 kB\nVmRSS:\t1500 kB\n",
    "/proc/201/task/201/children": "",
    "/proc/300/status": "VmHWM:\t1000 kB\nVmRSS:\t500 kB\n",
    "/proc/300/task/300/children": "",
  };
  const fakeDirs = {
    "/proc/100/task": ["100"],
    "/proc/200/task": ["200"],
    "/proc/201/task": ["201"],
    "/proc/300/task": ["300"],
  };
  const snap = readProcessTreeRss(100, {
    platform: "linux",
    readFile: (p) => {
      if (!(p in fakeFs)) throw new Error("ENOENT");
      return fakeFs[p];
    },
    readdir: (p) => {
      if (!(p in fakeDirs)) throw new Error("ENOENT");
      return fakeDirs[p];
    },
  });
  assert.equal(snap.processCount, 4);
  assert.deepEqual(snap.childPids, [200, 201, 300]);
  assert.equal(snap.rootVmHwmBytes, 10000 * 1024);
  assert.equal(snap.childRssBytes, (3000 + 1500 + 500) * 1024);
  assert.equal(snap.totalRssBytes, (8000 + 3000 + 1500 + 500) * 1024);
});

test("real process-tree RSS measurement detects live child process allocations on Linux", { skip: process.platform !== "linux" }, async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-bench-tree-"));
  try {
    const childScript = path.join(dir, "tree-parent.mjs");
    fs.writeFileSync(
      childScript,
      `#!/usr/bin/env node
import { spawn } from "node:child_process";
const holdParent = Buffer.alloc(6 * 1024 * 1024, 1);
const sub = spawn(process.execPath, ["-e", "const b = Buffer.alloc(12 * 1024 * 1024, 2); setTimeout(() => process.exit(b[0] === 2 ? 0 : 1), 250);"]);
sub.on("exit", (code) => process.exit(holdParent[0] === 1 ? (code ?? 0) : 1));
`,
    );
    fs.chmodSync(childScript, 0o755);

    const res = await runProcessTreeMemorySample({
      artifact: { resolvedPath: childScript },
      rssIntervalMs: 25,
      timeoutMs: 10_000,
    });
    assert.equal(res.valid, true);
    assert.ok(res.observedChildPids.length >= 1, "must observe real spawned grandchild process");
    assert.ok(res.maxChildRssBytes > 8 * 1024 * 1024, `expected child RSS > 8 MiB, got ${res.maxChildRssBytes}`);
    assert.ok(res.peakProcessTreeRssBytes > res.rootVmHwmBytes, "process-tree peak must include child RSS");
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("runInterleavedStartup executes real cold & warm ab-ba pairs and surfaces crash failures", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-bench-startup-"));
  try {
    const binA = makeMockRuntime(path.join(dir, "bin-a.mjs"), { engine: "v8", delayColdMs: 40, delayWarmMs: 15 });
    const binB = makeMockRuntime(path.join(dir, "bin-b.mjs"), { engine: "quickjs-ng", delayColdMs: 20, delayWarmMs: 10 });
    const binCrash = makeMockRuntime(path.join(dir, "bin-crash.mjs"), { engine: "quickjs-ng", failOnRun: true });

    const artA = inspectArtifact({ binaryPath: binA, variant: "A" });
    const artB = inspectArtifact({ binaryPath: binB, variant: "B" });
    const artCrash = inspectArtifact({ binaryPath: binCrash, variant: "B" });

    // Interleaved cold run
    const cold = await runInterleavedStartup({
      artifacts: { baseline: artA, candidate: artB },
      cacheState: "cold",
      pairs: 3,
      order: "ab-ba",
      workDir: path.join(dir, "work-cold"),
      adapter: "auto",
      timeoutMs: 10_000,
    });
    assert.equal(cold.status, "measured");
    assert.equal(cold.baseline.valid, true);
    assert.equal(cold.candidate.valid, true);
    assert.deepEqual(
      cold.raw.executionLog.map((e) => `${e.pair}:${e.role}`),
      ["1:baseline", "1:candidate", "2:candidate", "2:baseline", "3:baseline", "3:candidate"],
    );
    assert.equal(cold.baseline.phaseMediansMs["pack-v8-and-event-loop"], 5.1);
    assert.equal(cold.candidate.phaseMediansMs["pack-compact-init"], 2.4);
    assert.equal(cold.raw.executionLog.every((e) => e.cacheBefore.files === 0), true, "cold runs must start with empty cache");
    assert.ok(cold.paired.firstPresentedFrameMs.medianDiff < 0, "mock compact should measure faster than mock V8");

    // Interleaved warm run: warmup populates cache marker before pair 1
    const warm = await runInterleavedStartup({
      artifacts: { baseline: artA, candidate: artB },
      cacheState: "warm",
      pairs: 2,
      order: "ab-ba",
      workDir: path.join(dir, "work-warm"),
      adapter: "auto",
      timeoutMs: 10_000,
    });
    assert.equal(warm.baseline.valid, true);
    assert.equal(warm.candidate.valid, true);
    assert.equal(warm.raw.executionLog.every((e) => e.cacheBefore.files >= 1), true, "warm runs must observe pre-warmed cache");

    // Crash failure case
    const crashed = await runInterleavedStartup({
      artifacts: { baseline: artA, candidate: artCrash },
      cacheState: "cold",
      pairs: 1,
      workDir: path.join(dir, "work-crash"),
      adapter: "auto",
      timeoutMs: 10_000,
    });
    assert.equal(crashed.candidate.valid, false);
    assert.ok(crashed.candidate.invalidReasons.some((r) => r.includes("code 42")));
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("extractFrameMetricsFromTimeline computes CPU stages, misses, and GPU upload evidence", () => {
  const periodNs = (1000 / 60) * 1e6;
  const makeFrames = (withExplicitUploads) =>
    Array.from({ length: 10 }, (_, idx) => {
      const vsyncNs = 1_000_000 + idx * periodNs;
      const late = idx === 9;
      return {
        sequence: idx + 1,
        epoch: 1,
        vsyncNs,
        deadlineNs: vsyncNs + 12e6,
        latchNs: vsyncNs + 12.1e6,
        latchEndNs: vsyncNs + 12.6e6,
        paintStartNs: vsyncNs + 1e6,
        commitSequence: idx + 1,
        commitNs: vsyncNs + (late ? 15e6 : 4e6),
        encodeEndNs: vsyncNs + 14.1e6,
        submitNs: vsyncNs + 15.0e6,
        rendered: true,
        ...(withExplicitUploads ? { gpuUploadCount: 3, gpuUploadBytes: 4096 } : {}),
      };
    });

  // Without explicit GPU upload counters -> distinguishes missingEvidence honestly
  const noUploads = extractFrameMetricsFromTimeline(
    { adapter: "MockGPU", wheelNs: [1_000_000], frames: makeFrames(false), dropped: 0 },
    null,
    { slots: 10, targetHz: 60 },
  );
  assert.equal(noUploads.valid, true);
  assert.equal(noUploads.onTimeSlots, 9);
  assert.equal(noUploads.frameBudgetMisses, 1);
  assert.equal(noUploads.deadlineRatio, 0.9);
  assert.equal(noUploads.stagesMs.paint.median, 3);
  assert.equal(noUploads.stagesMs.encode.median, 1.5);
  assert.equal(noUploads.gpuUploads.explicitCountersAvailable, false);
  assert.equal(noUploads.gpuUploads.uploadCountTotal, null);
  assert.equal(noUploads.gpuUploads.proxies.renderedFrames, 10);
  assert.ok(noUploads.missingEvidence.some((m) => m.includes("GPU upload")));

  // With explicit GPU upload counters -> aggregates exact counts & bytes
  const withUploads = extractFrameMetricsFromTimeline(
    { adapter: "MockGPU", wheelNs: [1_000_000], frames: makeFrames(true), dropped: 0 },
    null,
    { slots: 10, targetHz: 60 },
  );
  assert.equal(withUploads.gpuUploads.explicitCountersAvailable, true);
  assert.equal(withUploads.gpuUploads.uploadCountTotal, 30);
  assert.equal(withUploads.gpuUploads.uploadBytesTotal, 40960);
  assert.equal(withUploads.missingEvidence.length, 0);

  // Malformed timeline fails closed
  assert.equal(extractFrameMetricsFromTimeline(null).valid, false);
});

test("measureBuildMetrics measures real command wall time, cache size, and peak RSS", async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-bench-build-"));
  try {
    const cacheDir = path.join(dir, "cache");
    fs.mkdirSync(cacheDir, { recursive: true });
    const res = await measureBuildMetrics({
      buildCommand: [
        process.execPath,
        "-e",
        `const fs = require("node:fs"); fs.writeFileSync(${JSON.stringify(path.join(cacheDir, "entry.bin"))}, Buffer.alloc(65536)); setTimeout(() => process.exit(0), 60);`,
      ],
      cacheDir,
      timeoutMs: 10_000,
    });
    assert.equal(res.source, "measured-command");
    assert.equal(res.passed, true);
    assert.ok(res.buildTimeMs >= 40);
    assert.equal(res.cacheSizeBytes, 65536);
    if (process.platform === "linux") {
      assert.ok(res.compilerPeakMemoryBytes > 0);
    }
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("benchmark.mjs CLI executes verify, run, evaluate, and reproduce end to end", () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-bench-cli-"));
  try {
    const binA = makeMockRuntime(path.join(dir, "runtime-v8.mjs"), { engine: "v8", delayColdMs: 25, delayWarmMs: 12 });
    const binB = makeMockRuntime(path.join(dir, "runtime-qjs.mjs"), { engine: "quickjs-ng", delayColdMs: 15, delayWarmMs: 8 });
    // Pad binA slightly so A > B in bytes (otherwise B fails wholeSmaller vs A)
    fs.appendFileSync(binA, `\n// ${"x".repeat(4096)}\n`);

    // 1. verify positive
    const verifyOut = execFileSync(
      process.execPath,
      [BENCHMARK_CLI, "verify", "--baseline", binA, "--baseline-variant", "A", "--candidate", binB, "--candidate-variant", "B", "--skip-slow-env-probes"],
      { encoding: "utf8", timeout: 15_000 },
    );
    const verifyJson = JSON.parse(verifyOut);
    assert.equal(verifyJson.pairVerification.passed, true);

    // 2. verify negative (V8 passed as compact B) -> exits 1
    assert.throws(
      () =>
        execFileSync(
          process.execPath,
          [BENCHMARK_CLI, "verify", "--baseline", binA, "--baseline-variant", "A", "--candidate", binA, "--candidate-variant", "B", "--skip-slow-env-probes"],
          { encoding: "utf8", timeout: 15_000, stdio: "pipe" },
        ),
      (err) => err.status === 1,
    );

    // 3. run paired startup-cold & startup-warm with 3 pairs -> exits 2 (missing-evidence for pan/typing/memory & <10 pairs)
    const runDir = path.join(dir, "run1");
    let runExit = 0;
    try {
      execFileSync(
        process.execPath,
        [
          BENCHMARK_CLI,
          "run",
          "--baseline", binA,
          "--baseline-variant", "A",
          "--candidate", binB,
          "--candidate-variant", "B",
          "--workloads", "startup-cold,startup-warm",
          "--pairs", "3",
          "--adapter", "auto",
          "--skip-slow-env-probes",
          "--out", runDir,
        ],
        { encoding: "utf8", timeout: 30_000, stdio: "pipe" },
      );
    } catch (err) {
      runExit = err.status;
    }
    assert.equal(runExit, 2, "partial benchmark must exit 2 (missing-evidence), never falsely pass");
    assert.equal(fs.existsSync(path.join(runDir, "report.json")), true);
    assert.equal(fs.existsSync(path.join(runDir, "raw-samples.json")), true);
    assert.equal(fs.existsSync(path.join(runDir, "summary.md")), true);

    const report = JSON.parse(fs.readFileSync(path.join(runDir, "report.json"), "utf8"));
    assert.equal(report.schemaVersion, 1);
    assert.equal(report.mode, "paired");
    assert.ok(
      ["missing-evidence", "inconclusive"].includes(report.gates.verdict),
      `expected missing-evidence or inconclusive under load, got ${report.gates.verdict}`,
    );
    assert.equal(report.gates.promotionAllowed, false);
    assert.ok(report.gates.missingEvidence.some((m) => m.includes("cold startup")));
    assert.ok(report.gates.missingEvidence.some((m) => m.includes("pan")));
    assert.equal(report.workloads.startupCold.baseline.runs, 3);
    assert.equal(report.workloads.startupCold.candidate.runs, 3);

    // 4. evaluate subcommand on saved report.json
    let evalStdout = "";
    let evalExit = 0;
    try {
      evalStdout = execFileSync(
        process.execPath,
        [BENCHMARK_CLI, "evaluate", "--report", path.join(runDir, "report.json")],
        { encoding: "utf8", timeout: 15_000, stdio: "pipe" },
      );
    } catch (err) {
      evalExit = err.status;
      evalStdout = String(err.stdout ?? "");
    }
    assert.equal(evalExit, 2);
    assert.equal(JSON.parse(evalStdout).verdict, report.gates.verdict);

    // 5. reproduce subcommand: identical report vs itself (partial-reproducible -> exit 2), and drifted copy -> exit 1
    const report2Path = path.join(dir, "report-drifted.json");
    const drifted = structuredClone(report);
    drifted.workloads.startupWarm.candidate.firstPresentedFrameMs.median = 500;
    fs.writeFileSync(report2Path, JSON.stringify(drifted, null, 2));

    let reproExit = 0;
    let reproOut = "";
    try {
      reproOut = execFileSync(
        process.execPath,
        [BENCHMARK_CLI, "reproduce", "--first", path.join(runDir, "report.json"), "--second", report2Path],
        { encoding: "utf8", timeout: 15_000, stdio: "pipe" },
      );
    } catch (err) {
      reproExit = err.status;
      reproOut = String(err.stdout ?? "");
    }
    assert.equal(reproExit, 1);
    assert.equal(JSON.parse(reproOut).status, "drifted");
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("headless RSS diagnostics cannot be mixed with release adapter sampling", {
  skip: process.platform !== "linux",
}, (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-headless-rss-"));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const driver = path.join(path.dirname(BENCHMARK_CLI), "benchmark-memory-driver.mjs");
  for (const flag of ["--samples", "--lavapipe"]) {
    assert.throws(() => execFileSync(process.execPath, [driver, "unused", dir, "--headless-rss", flag],
      { timeout: 15_000, stdio: "pipe" }), /headless-rss uses process accounting only/);
    assert.deepEqual(fs.readdirSync(dir), []);
  }
});
