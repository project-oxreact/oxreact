// SPDX-License-Identifier: MIT
// Unit tests for the peak-memory parsers and report (no window required).

import assert from "node:assert/strict";
import fs from "node:fs";
import test from "node:test";

import {
  COLD_CACHE_ENV,
  MEMORY_LIMIT_BYTES,
  MEMORY_WORKLOAD,
  childProcesses,
  formatMemoryRun,
  formatMemorySeries,
  memorySnapshot,
  parseProcStatus,
  peakResident,
  readLavapipeTouchedBytes,
  readProcStatus,
  startSampler,
} from "./memory.mjs";
import { memoryDriverPath } from "./measure.mjs";

const STATUS = `Name:\texcalidraw-nati
Umask:\t0022
State:\tS (sleeping)
VmPeak:\t 3418204 kB
VmSize:\t 3354088 kB
VmHWM:\t  292844 kB
VmRSS:\t  280120 kB
RssAnon:\t  175004 kB
RssFile:\t   96488 kB
RssShmem:\t    8628 kB
Threads:\t28
`;

const MiB = 1024 * 1024;

function driverSummary(overrides = {}) {
  return {
    peakBytes: 292844 * 1024,
    method: "VmHWM",
    vmHwmBytes: 292844 * 1024,
    sampledMaxRssBytes: 290000 * 1024,
    final: parseProcStatus(STATUS),
    phases: MEMORY_WORKLOAD.map((_, index) => ({ id: `phase-${index}`, vmHwmBytes: (index + 1) * 50 * MiB, vmRssBytes: 1, atMs: index })),
    childProcesses: [],
    adapter: "AMD Radeon RX 9060 XT (RADV GFX1200)",
    durationMs: 36000,
    loadStart: [1, 1, 1],
    loadEnd: [1, 1, 1],
    invalidReasons: [],
    ...overrides,
  };
}

test("parseProcStatus reads the resident-set fields in bytes and ignores VmPeak", () => {
  assert.deepEqual(parseProcStatus(STATUS), {
    vmHwmBytes: 292844 * 1024,
    vmRssBytes: 280120 * 1024,
    rssAnonBytes: 175004 * 1024,
    rssFileBytes: 96488 * 1024,
    rssShmemBytes: 8628 * 1024,
  });
  assert.deepEqual(parseProcStatus(""), {});
  assert.deepEqual(parseProcStatus(null), {});
});

test("readProcStatus and peakResident report VmHWM on Linux and nothing elsewhere", () => {
  const readFile = (file) => {
    assert.equal(file, "/proc/42/status");
    return STATUS;
  };
  assert.equal(readProcStatus(42, { platform: "linux", readFile }).vmHwmBytes, 292844 * 1024);
  assert.deepEqual(peakResident(42, { platform: "linux", readFile }), { bytes: 292844 * 1024, method: "VmHWM" });
  assert.equal(peakResident(42, { platform: "darwin", readFile }), null);
  assert.equal(peakResident(null, { platform: "linux", readFile }), null);
  const gone = () => {
    throw new Error("ENOENT");
  };
  assert.equal(readProcStatus(42, { platform: "linux", readFile: gone }), null);
  assert.equal(readProcStatus(42, { platform: "linux", readFile: () => "Name:\tx\n" }), null);
});

test("memorySnapshot reports a peak only where the host keeps one", () => {
  assert.deepEqual(memorySnapshot(42, { platform: "linux", readFile: () => STATUS }), {
    peakRssBytes: 292844 * 1024,
    method: "VmHWM",
  });
  const exec = (command, args) => {
    assert.deepEqual([command, ...args], ["ps", "-o", "rss=", "-p", "42"]);
    return " 204800\n";
  };
  assert.deepEqual(memorySnapshot(42, { platform: "darwin", exec }), {
    peakRssBytes: null,
    residentBytes: 204800 * 1024,
    method: "ps rss (current, not a peak)",
  });
  const gone = () => {
    throw new Error("no such process");
  };
  assert.deepEqual(memorySnapshot(42, { platform: "darwin", exec: gone }), { peakRssBytes: null, method: null });
  assert.deepEqual(memorySnapshot(42, { platform: "win32" }), { peakRssBytes: null, method: null });
});

test("peakResident reads this process's own high-water mark on Linux", { skip: process.platform !== "linux" }, () => {
  const peak = peakResident(process.pid);
  assert.equal(peak.method, "VmHWM");
  assert.ok(peak.bytes >= readProcStatus(process.pid).vmRssBytes / 2);
});

test("childProcesses lists the children of every thread", () => {
  const readdir = () => ["10", "11"];
  const readFile = (file) => (file.endsWith("/10/children") ? "20 21 " : "");
  assert.deepEqual(childProcesses(10, { readdir, readFile }), [20, 21]);
  assert.deepEqual(childProcesses(10, { readdir: () => { throw new Error("gone"); } }), []);
});

test("startSampler keeps the largest sampled RSS until stopped", () => {
  const values = [100, 300, 200];
  let calls = 0;
  const read = () => ({ vmRssBytes: values[Math.min(calls++, values.length - 1)], vmHwmBytes: 300 });
  const sampler = startSampler(1, { read, intervalMs: 1_000_000 });
  sampler.stop();
  sampler.stop();
  const stopped = startSampler(1, { read: () => null, intervalMs: 1_000_000 }).stop();
  assert.equal(sampler.samples, 3);
  assert.equal(sampler.maxRssBytes, 300);
  assert.equal(stopped.samples, 0);
  assert.equal(stopped.maxRssBytes, null);
});

test("formatMemoryRun is valid only with a peak, every phase and no child processes", () => {
  const run = formatMemoryRun(driverSummary());
  assert.equal(run.valid, true);
  assert.equal(run.peakMiB, 286);
  assert.equal(run.vmHwmBytes, 292844 * 1024);
  assert.equal(run.phases.length, MEMORY_WORKLOAD.length);

  const failed = formatMemoryRun(driverSummary({
    peakBytes: null,
    phases: driverSummary().phases.slice(0, 2),
    invalidReasons: ["the workload failed: timed out"],
  }));
  assert.equal(failed.valid, false);
  assert.deepEqual(failed.invalidReasons, [
    "the workload failed: timed out",
    "the host reported no peak resident set",
    `2 of ${MEMORY_WORKLOAD.length} workload phases finished`,
  ]);
  assert.equal(formatMemoryRun(driverSummary({ childProcesses: [99] })).valid, false);
});

test("formatMemorySeries gates the median run's peak on the limit", () => {
  const runs = [310, 290, 300].map((value) => formatMemoryRun(driverSummary({ peakBytes: value * MiB })));
  const series = formatMemorySeries(runs, { limitBytes: 305 * MiB });
  assert.equal(series.status, "measured");
  assert.equal(series.medianPeakBytes, 300 * MiB);
  assert.equal(series.minPeakBytes, 290 * MiB);
  assert.equal(series.maxPeakBytes, 310 * MiB);
  assert.equal(series.passed, true);
  assert.equal(series.adapter, "AMD Radeon RX 9060 XT (RADV GFX1200)");
  assert.deepEqual(series.workload, MEMORY_WORKLOAD);
  assert.equal(series.samples[1].run, 2);

  assert.equal(formatMemorySeries(runs, { limitBytes: 299 * MiB }).passed, false);
  assert.equal(formatMemorySeries(runs).limitBytes, MEMORY_LIMIT_BYTES);

  const invalid = [...runs.slice(0, 2), formatMemoryRun(driverSummary({ peakBytes: null }))];
  const judged = formatMemorySeries(invalid, { limitBytes: 1024 * MiB });
  assert.equal(judged.valid, false);
  assert.equal(judged.passed, false);
  assert.deepEqual(judged.invalidReasons, ["run 3: the host reported no peak resident set"]);
  assert.equal(formatMemorySeries([]).status, "not-run");
});

test("a report-only series carries no limit and no verdict, and names the cache state", () => {
  const runs = [640, 660, 650].map((value) => formatMemoryRun(driverSummary({ peakBytes: value * MiB })));
  const cold = formatMemorySeries(runs, { reportOnly: true });
  assert.equal(cold.cacheState, "cold");
  assert.equal(cold.reportOnly, true);
  assert.equal(cold.medianPeakBytes, 650 * MiB);
  assert.equal(cold.passed, null, "650 MiB is over the budget and still gets no verdict");
  assert.equal(cold.limitBytes, null);
  assert.equal(cold.limitMiB, null);
  assert.deepEqual(cold.cacheEnv, COLD_CACHE_ENV);
  assert.equal(COLD_CACHE_ENV.__GL_SHADER_DISK_CACHE, "0");
  assert.equal(COLD_CACHE_ENV.MESA_SHADER_CACHE_DISABLE, "true");

  const warm = formatMemorySeries(runs.slice(0, 1), { limitBytes: 700 * MiB });
  assert.equal(warm.cacheState, "warm");
  assert.equal(warm.reportOnly, false);
  assert.equal(warm.passed, true);
  assert.equal(Object.hasOwn(warm, "cacheEnv"), false);
});

test("the memory driver exists", () => {
  assert.equal(fs.existsSync(memoryDriverPath), true);
});

test("lavapipe touched bytes sum only Rss for allocation fd mappings", () => {
  const smaps = [
    "1000-2000 rw-s 0000 00:01 1 /memfd:allocation fd (deleted)", "Size:  64 kB", "Rss:  4 kB",
    "2000-3000 rw-s 0000 00:01 2 /memfd:oxreact-pack (deleted)", "Rss:  32 kB",
    "3000-4000 rw-s 0000 00:01 3 /memfd:allocation fd", "Rss:  8 kB", "Pss:  2 kB",
    "4000-5000 rw-p 0000 00:00 0", "Rss:  16 kB",
  ].join("\n");
  assert.equal(readLavapipeTouchedBytes(42, (path) => {
    assert.equal(path, "/proc/42/smaps");
    return smaps;
  }), 12 * 1024);
  assert.equal(readLavapipeTouchedBytes(42, () => "1000-2000 rw-p 0000 00:00 0\nRss: 4 kB"), 0);
  assert.equal(readLavapipeTouchedBytes(42, () => { throw new Error("process exited"); }), null);
});

test("lavapipe samples keep process, allocator and isolate counters separate", () => {
  const phases = ["startup", "settled", "draw", "scenes", "large-scene"].map((id, i) => ({
    id,
    memory: {
      gpu: { adapter: "llvmpipe", deviceType: "Cpu", backend: "Vulkan", allocatedBytes: 40 - i, reservedBytes: 80, touchedBytes: 3 * i },
      v8: { usedBytes: 10 + i, totalBytes: 30, physicalBytes: 25, externalBytes: 2, spaces: [] },
    },
  }));
  const summary = driverSummary({ sampleMemory: true, lavapipe: true, phases });
  const run = formatMemoryRun(summary);
  assert.equal(run.valid, true);
  assert.equal(run.sampledMaxBytes.gpu.allocatedBytes, 40);
  assert.equal(run.sampledMaxBytes.v8.usedBytes, 14);
  assert.equal(run.sampledMaxBytes.gpu.touchedBytes, 12);
  assert.equal(formatMemoryRun({ ...summary, phases: phases.filter(p => p.id !== "settled") }).valid, false);
  assert.deepEqual(run.afterTenScenes, phases[3].memory);
  const report = formatMemorySeries([run], { reportOnly: true, cold: false, headless: true });
  assert.equal(report.cacheState, "warm");
  assert.equal(report.passed, null);
  assert.equal(report.window.headless, true);
  assert.match(report.workload[1], /^settled:/);
  assert.equal(report.limitBytes, null);
  assert.equal(report.cacheEnv, undefined);
  assert.equal(formatMemoryRun({ ...summary, lavapipe: false }).valid, false);
  phases[0].memory.gpu.adapter = "other software adapter";
  assert.equal(formatMemoryRun(summary).valid, false);
  for (const phase of phases) {
    phase.memory.gpu = { adapter: "Apple", backend: "Metal", deviceType: "IntegratedGpu",
      allocatedBytes: null, reservedBytes: null, unavailableReason: "allocator report unavailable on this backend" };
  }
  const unsupported = formatMemoryRun({ ...summary, lavapipe: false, phases: phases.filter(p => p.id !== "settled") });
  assert.equal(unsupported.valid, true);
  assert.equal(unsupported.sampledMaxBytes.gpu.allocatedBytes, null);
  assert.ok(unsupported.phases[0].memory.gpu.unavailableReason);
});
