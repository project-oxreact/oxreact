// SPDX-License-Identifier: MIT
// Peak resident memory of the packed Excalidraw over a fixed workload.
//
// Method: the kernel's high-water mark of the runtime process's resident set,
// VmHWM in /proc/<pid>/status, read just before the app quits. It counts every
// resident page the process has had mapped at once: its heap, V8's heap, the
// mapped binary and pack, and GPU memory the driver maps into the process.
// The kernel updates the mark from its per-CPU approximate RSS counters, so it
// can trail the exact VmRSS by a few MiB; the run also samples VmRSS every
// 100 ms and reports the larger of the two. Both bound the true peak from
// below. Linux only for now: macOS and Windows report `peakBytes: null`.
//
// The workload (MEMORY_WORKLOAD) runs windowed on the hardware adapter in a
// private nested Hyprland, through tests/excalidraw/src/memory-driver.mjs;
// `scripts/measure-excalidraw.sh --memory` runs it MEMORY_RUNS times and
// writes tests/results/excalidraw/memory.json.

import { execFileSync } from "node:child_process";
import fs from "node:fs";

/**
 * Provisional peak-memory budget: a 296 MiB median peak measured under heavy
 * load, times 1.25, rounded up to 32 MiB. Replace it with the quiet-machine
 * median by the same rule.
 */
export const MEMORY_LIMIT_BYTES = 384 * 1024 * 1024;
export const MEMORY_RUNS = 3;
export const PEAK_METHOD = "max(VmHWM before quit, VmRSS sampled every 100 ms)";
export const MEMORY_WORKLOAD = Object.freeze([
  "startup: launch at 1280x800 and wait for the app shell and a presented frame",
  "draw: the e2e flow's rectangle, ellipse, arrow, freedraw and text steps, then edit the text",
  "scenes: open the 10 canonical scenes (tests/excalidraw/fixtures) one after another",
  "large scene: open the 1,000-element pan scene and pan it with 120 wheel events at 60 Hz",
]);

const STATUS_FIELDS = {
  VmHWM: "vmHwmBytes",
  VmRSS: "vmRssBytes",
  RssAnon: "rssAnonBytes",
  RssFile: "rssFileBytes",
  RssShmem: "rssShmemBytes",
};

/** Resident-memory fields of a /proc/<pid>/status text, in bytes. */
export function parseProcStatus(text) {
  const parsed = {};
  for (const line of String(text ?? "").split("\n")) {
    const match = line.match(/^(\w+):\s+(\d+) kB$/);
    if (match && Object.hasOwn(STATUS_FIELDS, match[1])) {
      parsed[STATUS_FIELDS[match[1]]] = Number(match[2]) * 1024;
    }
  }
  return parsed;
}

/** The parsed status of a live process, or null where the host has no /proc. */
export function readProcStatus(pid, { platform = process.platform, readFile = fs.readFileSync } = {}) {
  if (!pid || platform !== "linux") return null;
  try {
    const status = parseProcStatus(readFile(`/proc/${pid}/status`, "utf8"));
    return typeof status.vmHwmBytes === "number" ? status : null;
  } catch {
    return null;
  }
}

/**
 * The peak resident set of a live process so far, `{ bytes, method }`, or
 * null where the host does not report a peak.
 */
export function peakResident(pid, options = {}) {
  const status = readProcStatus(pid, options);
  return status ? { bytes: status.vmHwmBytes, method: "VmHWM" } : null;
}

/**
 * A live process's memory so far, as the native smoke reports it: its peak
 * resident set where the host keeps one (Linux VmHWM), and otherwise only its
 * current resident set (macOS `ps`), which is not a peak and so is reported
 * as `residentBytes`, never as `peakRssBytes`.
 */
export function memorySnapshot(pid, { platform = process.platform, readFile = fs.readFileSync, exec = execFileSync } = {}) {
  const peak = peakResident(pid, { platform, readFile });
  if (peak) return { peakRssBytes: peak.bytes, method: peak.method };
  if (pid && platform === "darwin") {
    try {
      const kib = Number.parseInt(exec("ps", ["-o", "rss=", "-p", String(pid)], { encoding: "utf8" }).trim(), 10);
      if (Number.isFinite(kib)) {
        return { peakRssBytes: null, residentBytes: kib * 1024, method: "ps rss (current, not a peak)" };
      }
    } catch {
      // The process is gone.
    }
  }
  return { peakRssBytes: null, method: null };
}

/** The pids of a process's direct children, from /proc/<pid>/task/<tid>/children. */
export function childProcesses(pid, { readdir = fs.readdirSync, readFile = fs.readFileSync } = {}) {
  try {
    return readdir(`/proc/${pid}/task`).flatMap((tid) =>
      readFile(`/proc/${pid}/task/${tid}/children`, "utf8").trim().split(/\s+/).filter(Boolean).map(Number),
    );
  } catch {
    return [];
  }
}

/** Polls a process's status, keeping the largest sampled RSS. */
export function startSampler(pid, { intervalMs = 100, read = readProcStatus } = {}) {
  const sampler = { samples: 0, maxRssBytes: null, last: null };
  const sample = () => {
    const status = read(pid);
    if (!status) return;
    sampler.samples += 1;
    sampler.last = status;
    if (typeof status.vmRssBytes === "number") {
      sampler.maxRssBytes = Math.max(sampler.maxRssBytes ?? 0, status.vmRssBytes);
    }
  };
  sample();
  const timer = setInterval(sample, intervalMs);
  sampler.stop = () => {
    clearInterval(timer);
    sample();
    return sampler;
  };
  return sampler;
}

const mib = (bytes) => (typeof bytes === "number" ? Number((bytes / 1024 / 1024).toFixed(1)) : null);

/**
 * Normalizes one memory-driver.mjs summary. A run is valid only when every
 * workload phase finished and the host reported a peak.
 */
export function formatMemoryRun(summary) {
  const reasons = [...(summary.invalidReasons ?? [])];
  if (typeof summary.peakBytes !== "number") reasons.push("the host reported no peak resident set");
  const phases = Array.isArray(summary.phases) ? summary.phases : [];
  if (phases.length !== MEMORY_WORKLOAD.length) {
    reasons.push(`${phases.length} of ${MEMORY_WORKLOAD.length} workload phases finished`);
  }
  if (Array.isArray(summary.childProcesses) && summary.childProcesses.length > 0) {
    reasons.push(`the runtime had child processes ${summary.childProcesses.join(", ")}, which VmHWM does not count`);
  }
  return {
    valid: reasons.length === 0,
    invalidReasons: reasons,
    peakBytes: summary.peakBytes ?? null,
    peakMiB: mib(summary.peakBytes),
    method: summary.method ?? null,
    vmHwmBytes: summary.vmHwmBytes ?? null,
    sampledMaxRssBytes: summary.sampledMaxRssBytes ?? null,
    final: summary.final ?? null,
    phases: phases.map((phase) => ({
      id: phase.id,
      vmHwmBytes: phase.vmHwmBytes ?? null,
      vmRssBytes: phase.vmRssBytes ?? null,
      atMs: phase.atMs ?? null,
    })),
    adapter: summary.adapter ?? null,
    durationMs: summary.durationMs ?? null,
    loadStart: summary.loadStart ?? null,
    loadEnd: summary.loadEnd ?? null,
  };
}

/**
 * Folds N formatted runs into the memory report. The budget compares the
 * median run's peak with `limitBytes`; every run must be valid.
 */
export function formatMemorySeries(runs, { limitBytes = MEMORY_LIMIT_BYTES, binary = null, runtime = null, cpuWeight = null } = {}) {
  if (runs.length === 0) {
    return { status: "not-run", reason: "no memory runs finished" };
  }
  const valid = runs.every((run) => run.valid);
  const peaks = runs.map((run) => run.peakBytes).filter((bytes) => typeof bytes === "number");
  const sorted = [...peaks].sort((a, b) => a - b);
  const medianPeakBytes = sorted.length > 0 ? sorted[Math.floor(sorted.length / 2)] : null;
  const passed = valid && medianPeakBytes !== null && medianPeakBytes <= limitBytes;
  return {
    status: "measured",
    platform: process.platform,
    method: `${PEAK_METHOD}, from /proc/<pid>/status of the runtime process`,
    workload: [...MEMORY_WORKLOAD],
    window: { width: 1280, height: 800, nested: "Hyprland headless output" },
    adapter: runs.find((run) => run.adapter)?.adapter ?? null,
    binary,
    runtime,
    cpuWeight,
    runs: runs.length,
    valid,
    invalidReasons: runs.flatMap((run, index) => run.invalidReasons.map((reason) => `run ${index + 1}: ${reason}`)),
    medianPeakBytes,
    medianPeakMiB: mib(medianPeakBytes),
    minPeakBytes: sorted[0] ?? null,
    maxPeakBytes: sorted.at(-1) ?? null,
    limitBytes,
    limitMiB: mib(limitBytes),
    passed,
    samples: runs.map((run, index) => ({ run: index + 1, ...run })),
  };
}
