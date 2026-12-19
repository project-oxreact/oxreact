// SPDX-License-Identifier: MIT
// Real process invocation runners for M0 and A-F paired benchmarks:
// build/compiler timing, cold/warm startup, first working interaction,
// warm/cold process-tree memory, 1,000-element pan frame pacing + CPU stages +
// GPU uploads, and 60 Hz Excalidraw/textarea typing input-to-present latency.

import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { displayLaunch, nativeRefresh } from "./benchmark-display.mjs";
import { findLavapipeIcd } from "../lavapipe.mjs";
import { parseStartupProfile } from "../../tests/excalidraw/src/measure.mjs";
import { COLD_CACHE_ENV } from "../../tests/excalidraw/src/memory.mjs";
import { TYPING_TARGETS, latencyStats } from "../../tests/excalidraw/src/typing.mjs";

import { PORTABLE_RSS, portableRssProblem, readPortableTree, startPortableSampler } from "./benchmark-rss.mjs";
import { summarizePeaks } from "./benchmark-attribution.mjs";
import { REPO_ROOT, readCpuWeight } from "./benchmark-env.mjs";
import {
  buildInterleavedSchedule,
  comparePaired,
  evaluateNoise,
  median,
  percentileNearestRank,
  round,
  summarizeDistribution,
} from "./benchmark-stats.mjs";
import { checkDriverUploads, frameUploads, poolUploads, typingUploads } from "./benchmark-uploads.mjs";
import { assertRuntimeLaunch } from "./benchmark-variants.mjs";

export const NESTED_HYPRLAND_SCRIPT = path.join(REPO_ROOT, "scripts/nested-hyprland.sh");
export const PAN_DRIVER_PATH = path.join(REPO_ROOT, "crates/oxreact-host/tests/fixtures/excalidraw-pan-driver.mjs");
export const MEMORY_DRIVER_PATH = path.join(REPO_ROOT, "scripts/aot/benchmark-memory-driver.mjs");
export const INTERACTION_DRIVER_PATH = path.join(REPO_ROOT, "scripts/aot/benchmark-interaction-driver.mjs");
export const TYPING_DRIVER_PATH = path.join(REPO_ROOT, "tests/excalidraw/src/typing-driver.mjs");
export const TYPING_FIXTURE_DIR = path.join(REPO_ROOT, "tests/excalidraw/fixtures/typing-textarea");

/**
 * Recognizes runtime diagnostics indicating that a binary lacks windowed
 * --test-control support or was built sealed without developer hooks.
 */
export function classifyControlSupportError(text) {
  const s = String(text ?? "");
  if (/test-control RPC frame\.nextPresented failed \(-32601\)/i.test(s)) {
    return "runtime does not implement frame.nextPresented";
  }
  if (/use --headless --test-control - on this platform/i.test(s)) {
    return "runtime requires headless stdio test control on this platform";
  }
  if (/--test-control requires --headless/i.test(s)) {
    return "runtime does not support windowed --test-control (requires --headless)";
  }
  if (/built with --test-control disabled|developer hooks disabled|runtime hooks (?:are )?disabled|sealed build/i.test(s)) {
    return "binary was built sealed with developer hooks/--test-control disabled (repack with --developer-hooks)";
  }
  if (/unsupported compact control method/i.test(s)) {
    const m = s.match(/unsupported compact control method[^\r\n"]*/i);
    return m ? m[0] : "unsupported compact control method";
  }
  if (/unexpected argument[^\r\n]*--test-control/i.test(s)) {
    return "runtime does not accept --test-control";
  }
  return null;
}

function checkSealedHooks(artifacts, roles, workloadLabel) {
  const missing = [];
  for (const role of roles) {
    if (artifacts[role]?.runtimeHooksPolicy === "disabled") {
      missing.push(
        `${role} (${artifacts[role].variant}) binary is sealed (RuntimeHooks::Disabled); repack with --developer-hooks for ${workloadLabel}`,
      );
    }
  }
  return missing;
}

const PROC_MEMORY_FIELDS = Object.freeze({
  VmHWM: "vmHwmBytes",
  VmRSS: "vmRssBytes",
  RssAnon: "rssAnonBytes",
  RssFile: "rssFileBytes",
  RssShmem: "rssShmemBytes",
});

export function loadAverage() {
  return os.loadavg().slice(0, 3).map((v) => Number(v.toFixed(2)));
}

/** Parses Linux /proc/<pid>/status memory lines into byte counts. */
export function parseProcStatusBytes(text) {
  const out = {};
  for (const line of String(text ?? "").split("\n")) {
    const match = line.match(/^(\w+):\s+(\d+)\s+kB$/);
    if (match && Object.hasOwn(PROC_MEMORY_FIELDS, match[1])) {
      out[PROC_MEMORY_FIELDS[match[1]]] = Number(match[2]) * 1024;
    }
  }
  return out;
}

/**
 * Snapshot the root and live descendants. Linux uses /proc task children.
 * Portable sampling uses the asynchronous observers below for repeated reads.
 */
export function readProcessTreeRss(
  rootPid,
  {
    platform = process.platform,
    readFile = fs.readFileSync,
    readdir = fs.readdirSync,
  } = {},
) {
  if (!rootPid) return null;
  if (Object.hasOwn(PORTABLE_RSS, platform)) return readPortableTree(platform, rootPid);
  if (platform !== "linux") return null;

  const visited = new Set();
  const queue = [rootPid];
  const processes = [];

  while (queue.length > 0) {
    const pid = queue.shift();
    if (visited.has(pid)) continue;
    visited.add(pid);

    let statusText;
    try {
      statusText = readFile(`/proc/${pid}/status`, "utf8");
    } catch {
      continue;
    }
    const mem = parseProcStatusBytes(statusText);
    if (typeof mem.vmRssBytes !== "number" && typeof mem.vmHwmBytes !== "number") continue;
    processes.push({ pid, ...mem });

    try {
      const tids = readdir(`/proc/${pid}/task`);
      for (const tid of tids) {
        try {
          const raw = readFile(`/proc/${pid}/task/${tid}/children`, "utf8").trim();
          if (!raw) continue;
          for (const token of raw.split(/\s+/)) {
            const childPid = Number(token);
            if (Number.isInteger(childPid) && childPid > 0 && !visited.has(childPid)) {
              queue.push(childPid);
            }
          }
        } catch {
          // Task exited between readdir and read.
        }
      }
    } catch {
      // Process exited before task scan.
    }
  }

  if (processes.length === 0) return null;

  const root = processes.find((p) => p.pid === rootPid) ?? null;
  const children = processes.filter((p) => p.pid !== rootPid);
  const totalRssBytes = processes.reduce((sum, p) => sum + (p.vmRssBytes ?? 0), 0);
  const childRssBytes = children.reduce((sum, p) => sum + (p.vmRssBytes ?? 0), 0);

  return {
    rootPid,
    processCount: processes.length,
    childPids: children.map((p) => p.pid),
    rootVmHwmBytes: root?.vmHwmBytes ?? null,
    rootVmRssBytes: root?.vmRssBytes ?? null,
    childRssBytes,
    totalRssBytes,
    processes,
  };
}

/** Await stop() to include pending asynchronous counters on Windows and macOS. */
export function startProcessTreeSampler(
  rootPid,
  { intervalMs = 50, readTree, platform = process.platform, hasExited } = {},
) {
  if (!readTree && Object.hasOwn(PORTABLE_RSS, platform)) {
    return startPortableSampler(rootPid, { intervalMs, platform, hasExited });
  }
  readTree ??= (pid) => readProcessTreeRss(pid, { platform });
  const state = {
    samples: 0,
    peakTreeRssBytes: null,
    maxRootVmHwmBytes: null,
    maxRootRssBytes: null,
    maxChildRssBytes: 0,
    observedChildPids: new Set(),
    last: null,
  };

  const tick = () => {
    const snap = readTree(rootPid);
    if (!snap) return;
    state.samples += 1;
    state.last = snap;
    if (typeof snap.totalRssBytes === "number") {
      state.peakTreeRssBytes = Math.max(state.peakTreeRssBytes ?? 0, snap.totalRssBytes);
    }
    if (typeof snap.rootVmHwmBytes === "number") {
      state.maxRootVmHwmBytes = Math.max(state.maxRootVmHwmBytes ?? 0, snap.rootVmHwmBytes);
    }
    if (typeof snap.rootVmRssBytes === "number") {
      state.maxRootRssBytes = Math.max(state.maxRootRssBytes ?? 0, snap.rootVmRssBytes);
    }
    if (typeof snap.childRssBytes === "number") {
      state.maxChildRssBytes = Math.max(state.maxChildRssBytes, snap.childRssBytes);
    }
    for (const pid of snap.childPids ?? []) {
      state.observedChildPids.add(pid);
    }
  };

  tick();
  const timer = setInterval(tick, intervalMs);
  if (typeof timer.unref === "function") timer.unref();

  return {
    stop() {
      clearInterval(timer);
      tick();
      const combinedPeak =
        state.peakTreeRssBytes !== null || state.maxRootVmHwmBytes !== null
          ? Math.max(
              state.peakTreeRssBytes ?? 0,
              (state.maxRootVmHwmBytes ?? 0) + state.maxChildRssBytes,
            )
          : null;
      return {
        samples: state.samples,
        peakProcessTreeRssBytes: combinedPeak,
        sampledPeakTreeRssBytes: state.peakTreeRssBytes,
        rootVmHwmBytes: state.maxRootVmHwmBytes,
        maxRootRssBytes: state.maxRootRssBytes,
        maxChildRssBytes: state.maxChildRssBytes,
        observedChildPids: [...state.observedChildPids].sort((a, b) => a - b),
      };
    },
  };
}

/** Kills a spawned child and its process group cleanly so no orphans linger. */
export function killProcessTree(child, signal = "SIGKILL") {
  if (!child?.pid) return;
  if (process.platform === "win32") {
    try {
      execFileSync("taskkill", ["/pid", String(child.pid), "/T", "/F"], { stdio: "ignore", timeout: 5000 });
    } catch {
      // Ignore if already exited.
    }
    return;
  }
  try {
    process.kill(-child.pid, signal);
  } catch {
    try {
      child.kill(signal);
    } catch {
      // Already dead.
    }
  }
}

/** Recursively sums file sizes in a directory (0 if missing). */
export function directorySizeBytes(dirPath) {
  if (!dirPath || !fs.existsSync(dirPath)) return 0;
  let total = 0;
  const walk = (dir) => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) walk(full);
      else if (entry.isFile()) total += fs.statSync(full).size;
    }
  };
  walk(dirPath);
  return total;
}

/** Counts cache files inside an isolated XDG_CACHE_HOME. */
export function countCacheFiles(cacheHome) {
  if (!cacheHome || !fs.existsSync(cacheHome)) return { files: 0, bytes: 0 };
  let files = 0;
  let bytes = 0;
  const walk = (dir) => {
    for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
      if (entry.name.startsWith(".pending-")) continue;
      const full = path.join(dir, entry.name);
      if (entry.isDirectory()) walk(full);
      else if (entry.isFile()) {
        files += 1;
        bytes += fs.statSync(full).size;
      }
    }
  };
  walk(cacheHome);
  return { files, bytes };
}

/**
 * Spawns a real command with hard timeout, process-group cleanup, stdout/stderr
 * capture, wall timing, and live process-tree peak RSS monitoring.
 */
export function runTimedCommand(
  command,
  args,
  {
    cwd = REPO_ROOT,
    env = process.env,
    timeoutMs = 120_000,
    // Keep portable observers out of unrelated driver and timing runs.
    rssIntervalMs = process.platform === "linux" ? 50 : null,
    onStderrChunk = null,
    onStdoutChunk = null,
  } = {},
) {
  return new Promise((resolve, reject) => {
    let stdout = "";
    let stderr = "";
    let timedOut = false;
    const started = performance.now();

    const child = spawn(command, args, {
      cwd,
      env,
      detached: process.platform !== "win32",
      stdio: ["ignore", "pipe", "pipe"],
      windowsHide: true,
    });

    const sampler = child.pid && rssIntervalMs !== null
      ? startProcessTreeSampler(child.pid, {
        intervalMs: rssIntervalMs,
        hasExited: () => child.exitCode !== null || child.signalCode !== null,
      })
      : null;
    let killEscalation;
    const timer = setTimeout(() => {
      timedOut = true;
      killProcessTree(child, "SIGTERM");
      killEscalation = setTimeout(() => killProcessTree(child, "SIGKILL"), 3000);
    }, timeoutMs);

    child.stdout.on("data", (chunk) => {
      const text = chunk.toString("utf8");
      stdout = (stdout + text).slice(-256 * 1024);
      if (onStdoutChunk) onStdoutChunk(text, stdout, performance.now() - started);
    });

    child.stderr.on("data", (chunk) => {
      const text = chunk.toString("utf8");
      stderr = (stderr + text).slice(-256 * 1024);
      if (onStderrChunk) onStderrChunk(text, stderr, performance.now() - started);
    });

    child.on("error", async (err) => {
      clearTimeout(timer);
      clearTimeout(killEscalation);
      await sampler?.stop();
      reject(err);
    });

    child.on("close", async (exitCode, signal) => {
      clearTimeout(timer);
      clearTimeout(killEscalation);
      const wallMs = Number((performance.now() - started).toFixed(2));
      const memory = sampler ? await sampler.stop() : null;
      resolve({
        exitCode,
        signal: signal ?? null,
        timedOut,
        wallMs,
        stdout,
        stderr,
        memory,
      });
    });
  });
}

/**
 * Measures an explicit build/pack command (wall time, compiler peak process-tree
 * RSS, and cache size) or extracts recorded build metrics from build-report.json.
 */
export async function measureBuildMetrics({
  artifact,
  buildCommand = null,
  cacheDir = null,
  timeoutMs = 300_000,
} = {}) {
  const cacheBytesBefore = cacheDir ? directorySizeBytes(cacheDir) : null;
  if (Array.isArray(buildCommand) && buildCommand.length > 0) {
    const [cmd, ...args] = buildCommand;
    const res = await runTimedCommand(cmd, args, {
      timeoutMs,
      rssIntervalMs: 50,
      env: { ...process.env, CARGO_BUILD_JOBS: process.env.CARGO_BUILD_JOBS ?? "2" },
    });
    const cacheBytesAfter = cacheDir ? directorySizeBytes(cacheDir) : null;
    return {
      source: "measured-command",
      command: buildCommand,
      passed: !res.timedOut && res.exitCode === 0,
      exitCode: res.exitCode,
      timedOut: res.timedOut,
      buildTimeMs: res.wallMs,
      compilerPeakMemoryBytes: res.memory?.peakProcessTreeRssBytes ?? null,
      ...(res.memory?.rssError ? { missingEvidence: [res.memory.rssError] } : {}),
      cacheDir: cacheDir ?? null,
      cacheSizeBeforeBytes: cacheBytesBefore,
      cacheSizeBytes: cacheBytesAfter,
    };
  }

  const report = artifact?.buildReport;
  return {
    source: report ? "build-report" : "missing-evidence",
    command: null,
    passed: report ? true : null,
    buildTimeMs: report?.buildTimeMs ?? null,
    compilerPeakMemoryBytes: report?.compilerPeakMemoryBytes ?? null,
    cacheDir: cacheDir ?? null,
    cacheSizeBytes: cacheDir ? directorySizeBytes(cacheDir) : report?.cacheSizeBytes ?? null,
    missingEvidence: report
      ? []
      : ["no --*-build-cmd or --*-report supplied for build time, cache size, and compiler peak memory"],
  };
}

/** Builds the isolated environment for one cold or warm launch. */
function buildLaunchEnv({
  cacheState,
  xdgDataHome,
  xdgCacheHome,
  shaderCacheDir,
  lavapipe = false,
  extraEnv = {},
}) {
  const childEnv = { ...process.env };
  delete childEnv.VK_ICD_FILENAMES;
  delete childEnv.VK_DRIVER_FILES;
  childEnv.XDG_DATA_HOME = xdgDataHome;
  childEnv.XDG_CACHE_HOME = xdgCacheHome;
  childEnv.OXREACT_STARTUP_PROFILE = "1";

  if (cacheState === "cold") {
    Object.assign(childEnv, COLD_CACHE_ENV);
    childEnv.MESA_SHADER_CACHE_DIR = shaderCacheDir;
    childEnv.__GL_SHADER_DISK_CACHE_PATH = shaderCacheDir;
  } else {
    delete childEnv.__GL_SHADER_DISK_CACHE;
    delete childEnv.MESA_SHADER_CACHE_DISABLE;
    childEnv.MESA_SHADER_CACHE_DIR = shaderCacheDir;
    childEnv.__GL_SHADER_DISK_CACHE_PATH = shaderCacheDir;
  }

  if (lavapipe) {
    const icd = findLavapipeIcd();
    if (!icd) throw new Error("lavapipe requested but Mesa Lavapipe Vulkan ICD was not found");
    childEnv.VK_ICD_FILENAMES = icd;
    childEnv.VK_DRIVER_FILES = icd;
  }

  Object.assign(childEnv, extraEnv);
  return childEnv;
}

/**
 * Runs a single real startup invocation (first presented frame + CPU/GPU
 * startup profile phases + peak process-tree RSS).
 */
export async function runStartupSample({
  artifact,
  cacheState = "cold",
  xdgCacheHome,
  shaderCacheDir,
  adapter = "hardware",
  headless = false,
  lavapipe = false,
  viewport = { width: 1280, height: 800 },
  timeoutMs = 60_000,
  extraEnv = {},
}) {
  const xdgDataHome = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-bench-xdg-"));
  const effectiveCacheHome =
    cacheState === "cold"
      ? fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-bench-cache-"))
      : xdgCacheHome;
  const effectiveShaderDir =
    cacheState === "cold"
      ? fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-bench-shader-"))
      : shaderCacheDir;

  const cacheBefore = countCacheFiles(effectiveCacheHome);
  const loadStart = loadAverage();
  const startedAt = new Date().toISOString();

  try {
    const childEnv = buildLaunchEnv({
      cacheState,
      xdgDataHome,
      xdgCacheHome: effectiveCacheHome,
      shaderCacheDir: effectiveShaderDir,
      lavapipe,
      extraEnv,
    });

    const isCompact = artifact.runtimeKind === "compact";
    const display = displayLaunch(artifact.runtimeKind, headless || lavapipe);
    if (display.checkRefresh) childEnv.OXREACT_REPORT_REFRESH = "1";
    const v8OffscreenPath = !isCompact && (headless || lavapipe)
      ? path.join(xdgDataHome, "startup-frame.png")
      : null;
    const args = [];
    if (artifact.packPath && !artifact.bundlePath && artifact.pack?.container !== "appended") {
      if (isCompact) args.push("--pack", artifact.packPath);
      else args.push(artifact.packPath);
    }

    if (isCompact && (headless || lavapipe)) {
      args.push("--headless", "--width", String(viewport.width), "--height", String(viewport.height));
    } else if (v8OffscreenPath) {
      args.push(
        "--screenshot",
        "--out",
        v8OffscreenPath,
        "--width",
        String(viewport.width),
        "--height",
        String(viewport.height),
      );
    } else {
      args.push("--width", String(viewport.width), "--height", String(viewport.height), "--exit-after-first-frame");
    }
    // Both windowed runtimes enforce the explicit selector. Compact's
    // headless startup diagnostic can finish without initializing a GPU.
    const requestedAdapter = isCompact && (headless || lavapipe)
      ? null
      : lavapipe ? "software" : adapter;
    if (requestedAdapter && requestedAdapter !== "auto") {
      args.push("--gpu-adapter", requestedAdapter);
    }

    let firstFrameMs = null;
    const res = await runTimedCommand(artifact.resolvedPath, args, {
      env: childEnv,
      timeoutMs,
      onStderrChunk: (_chunk, fullStderr, elapsedMs) => {
        if (firstFrameMs === null && /presented its first frame/i.test(fullStderr)) {
          firstFrameMs = Number(elapsedMs.toFixed(2));
        }
      },
    });

    const loadEnd = loadAverage();
    const cacheAfter = countCacheFiles(effectiveCacheHome);
    const phases = parseStartupProfile(res.stderr);

    let observedEngine = null;
    let compactJson = null;
    if (isCompact && res.stdout.trim().startsWith("{")) {
      try {
        compactJson = JSON.parse(res.stdout.trim());
        if (compactJson?.engine) observedEngine = String(compactJson.engine);
      } catch {
        // Non-JSON stdout is fine for windowed mode.
      }
    } else if (Object.keys(phases).some((k) => /\bv8\b/i.test(k))) {
      observedEngine = "v8";
    }

    const presented =
      firstFrameMs !== null ||
      (isCompact && (headless || lavapipe) && res.exitCode === 0 && compactJson?.shutdown === true) ||
      (Boolean(v8OffscreenPath) && res.exitCode === 0 && fs.existsSync(v8OffscreenPath));

    const launchCheck = assertRuntimeLaunch(artifact, {
      binaryPath: artifact.resolvedPath,
      observedEngine,
      phases,
    });

    // Selection logs distinguish an actual device from the CLI request.
    // Compact's direct window renderer does not emit this diagnostic.
    const selection = /^oxreact-gpu: (?:selected|using fallback) .+? adapter ".*" \((DiscreteGpu|IntegratedGpu|VirtualGpu|Other|Cpu)\)/gm;
    const observedAdapterType = [...res.stderr.matchAll(selection)].at(-1)?.[1] ?? null;
    const invalidReasons = [];
    let monitorMillihertz = null;
    if (display.checkRefresh) {
      try {
        monitorMillihertz = nativeRefresh(res.stderr);
      } catch (error) {
        invalidReasons.push(error.message);
      }
    }
    if (observedAdapterType && requestedAdapter && requestedAdapter !== "auto"
        && (observedAdapterType === "Cpu") !== (requestedAdapter === "software")) {
      invalidReasons.push(`requested ${requestedAdapter} adapter but runtime selected ${observedAdapterType}`);
    }
    if (res.timedOut) invalidReasons.push(`startup timed out after ${timeoutMs} ms`);
    if (res.exitCode !== 0) invalidReasons.push(`process exited with code ${res.exitCode} (signal ${res.signal})`);
    if (!presented) invalidReasons.push("runtime did not report first presented frame");
    for (const reason of launchCheck.reasons) invalidReasons.push(reason);

    return {
      startedAt,
      cacheState,
      binaryPath: artifact.resolvedPath,
      args,
      requestedAdapter,
      observedAdapterType,
      monitorMillihertz,
      firstPresentedFrameMs: presented ? Number((firstFrameMs ?? res.wallMs).toFixed(2)) : null,
      processMs: res.wallMs,
      presented,
      exitCode: res.exitCode,
      signal: res.signal,
      timedOut: res.timedOut,
      loadStart,
      loadEnd,
      cacheBefore,
      cacheAfter,
      phases,
      peakProcessTreeRssBytes: res.memory?.peakProcessTreeRssBytes ?? null,
      sampledPeakTreeRssBytes: res.memory?.sampledPeakTreeRssBytes ?? null,
      maxChildRssBytes: res.memory?.maxChildRssBytes ?? null,
      rootVmHwmBytes: res.memory?.rootVmHwmBytes ?? null,
      observedChildPids: res.memory?.observedChildPids ?? [],
      observedEngine,
      launchAssertionPassed: launchCheck.passed,
      launchAssertionErrors: launchCheck.reasons,
      valid: invalidReasons.length === 0,
      invalidReasons,
      stderrTail: res.stderr.slice(-1200),
    };
  } finally {
    fs.rmSync(xdgDataHome, { recursive: true, force: true });
    if (cacheState === "cold") {
      fs.rmSync(effectiveCacheHome, { recursive: true, force: true });
      fs.rmSync(effectiveShaderDir, { recursive: true, force: true });
    }
  }
}

/**
 * Runs interleaved baseline/candidate (or single-variant M0) startup pairs
 * for either `cold` or `warm` cache state.
 */
export async function runInterleavedStartup({
  artifacts,
  cacheState = "cold",
  pairs = 10,
  order = "ab-ba",
  workDir,
  adapter = "hardware",
  headless = false,
  lavapipe = false,
  viewport = { width: 1280, height: 800 },
  timeoutMs = 60_000,
  seed = 20260401,
  runner = runStartupSample,
}) {
  const isPaired = Boolean(artifacts.candidate);
  const roles = isPaired ? ["baseline", "candidate"] : ["baseline"];
  const warmDirs = {};
  const warmupFailures = [];

  if (cacheState === "warm") {
    for (const role of roles) {
      const cacheDir = path.join(workDir, `startup-warm-${role}-cache`);
      const shaderDir = path.join(workDir, `startup-warm-${role}-shader`);
      fs.rmSync(cacheDir, { recursive: true, force: true });
      fs.rmSync(shaderDir, { recursive: true, force: true });
      fs.mkdirSync(cacheDir, { recursive: true });
      fs.mkdirSync(shaderDir, { recursive: true });
      warmDirs[role] = { cacheDir, shaderDir };
      // Unmeasured warmup launch populates code & shader caches before warm pairs.
      const warmup = await runner({
        artifact: artifacts[role],
        cacheState: "warm",
        xdgCacheHome: cacheDir,
        shaderCacheDir: shaderDir,
        adapter,
        headless,
        lavapipe,
        viewport,
        timeoutMs,
      });
      if (!warmup.valid) {
        warmupFailures.push(`${role} cache warmup failed: ${warmup.invalidReasons?.join(", ") || "invalid sample"}`);
      }
    }
  }

  const schedule = isPaired
    ? buildInterleavedSchedule(pairs, order)
    : Array.from({ length: pairs }, (_, i) => ({
        pair: i + 1,
        slot: 1,
        orderInPair: ["baseline"],
        role: "baseline",
      }));

  const executionLog = [];
  const byRole = { baseline: [], candidate: [] };

  for (let stepIdx = 0; stepIdx < schedule.length; stepIdx += 1) {
    const step = schedule[stepIdx];
    const sample = await runner({
      artifact: artifacts[step.role],
      cacheState,
      xdgCacheHome: warmDirs[step.role]?.cacheDir,
      shaderCacheDir: warmDirs[step.role]?.shaderDir,
      adapter,
      headless,
      lavapipe,
      viewport,
      timeoutMs,
    });
    const record = {
      executionIndex: stepIdx + 1,
      pair: step.pair,
      slot: step.slot,
      orderInPair: step.orderInPair,
      role: step.role,
      ...sample,
    };
    executionLog.push(record);
    byRole[step.role].push(record);
  }

  const summarizeSide = (samples) => {
    const validSamples = samples.filter((s) => s.valid);
    const firstFrame = summarizeDistribution(
      validSamples.map((s) => s.firstPresentedFrameMs),
      { digits: 2 },
    );
    const processStats = summarizeDistribution(
      validSamples.map((s) => s.processMs),
      { digits: 2 },
    );
    const rssStats = summarizeDistribution(
      validSamples.map((s) => s.peakProcessTreeRssBytes),
      { digits: 0 },
    );
    // Use the same midpoint convention as firstPresentedFrameMs, including
    // for an even number of pairs. Retain both extremes to diagnose jitter.
    const phases = new Set(validSamples.flatMap((s) => Object.keys(s.phases ?? {})));
    const phaseMediansMs = Object.fromEntries([...phases].map((key) =>
      [key, round(median(validSamples.map((s) => s.phases?.[key])), 3)]));
    const sorted = [...validSamples].sort((a, b) => a.firstPresentedFrameMs - b.firstPresentedFrameMs);
    const startupExtremes = sorted.length > 1 ? [sorted[0], sorted.at(-1)]
      .map(({ pair, slot, firstPresentedFrameMs, phases }) => ({ pair, slot, firstPresentedFrameMs, phases })) : [];
    const invalidReasons = samples.flatMap((s) =>
      s.valid ? [] : s.invalidReasons.map((r) => `pair ${s.pair}: ${r}`),
    );
    const launchAssertionErrors = samples.flatMap((s) =>
      s.launchAssertionPassed ? [] : s.launchAssertionErrors.map((r) => `pair ${s.pair}: ${r}`),
    );
    return {
      runs: samples.length,
      validRuns: validSamples.length,
      valid: samples.length > 0 && validSamples.length === samples.length,
      invalidReasons,
      launchAssertionErrors,
      firstPresentedFrameMs: firstFrame,
      processMs: processStats,
      peakSources: summarizePeaks(validSamples),
      peakProcessTreeRssBytes: rssStats,
      peakProcessTreeRssMiB:
        typeof rssStats.median === "number" ? round(rssStats.median / (1024 * 1024), 1) : null,
      phaseMediansMs,
      startupExtremes,
    };
  };

  const baselineSummary = summarizeSide(byRole.baseline);
  const candidateSummary = isPaired ? summarizeSide(byRole.candidate) : null;
  const noise = {
    baseline: evaluateNoise(baselineSummary.firstPresentedFrameMs, "startup"),
    ...(isPaired ? { candidate: evaluateNoise(candidateSummary.firstPresentedFrameMs, "startup") } : {}),
  };

  const paired = isPaired
    ? {
        firstPresentedFrameMs: comparePaired(
          byRole.baseline.map((s) => (s.valid ? s.firstPresentedFrameMs : null)),
          byRole.candidate.map((s) => (s.valid ? s.firstPresentedFrameMs : null)),
          { seed, digits: 2, higherIsBetter: false },
        ),
        processMs: comparePaired(
          byRole.baseline.map((s) => (s.valid ? s.processMs : null)),
          byRole.candidate.map((s) => (s.valid ? s.processMs : null)),
          { seed: seed + 1, digits: 2, higherIsBetter: false },
        ),
        peakProcessTreeRssBytes: comparePaired(
          byRole.baseline.map((s) => (s.valid ? s.peakProcessTreeRssBytes : null)),
          byRole.candidate.map((s) => (s.valid ? s.peakProcessTreeRssBytes : null)),
          { seed: seed + 2, digits: 0, higherIsBetter: false },
        ),
      }
    : null;

  const startupMissing = [...warmupFailures];
  const modes = new Set(executionLog.map(s => s.monitorMillihertz).filter(hz => hz != null));
  if (modes.size > 1) startupMissing.push("native monitor refresh changed between startup samples");
  if (baselineSummary.validRuns > 0 && Object.keys(baselineSummary.phaseMediansMs).length === 0) {
    startupMissing.push("baseline runtime did not emit OXREACT_STARTUP_PROFILE CPU/GPU startup stage timings");
  }
  if (candidateSummary && candidateSummary.validRuns > 0 && Object.keys(candidateSummary.phaseMediansMs).length === 0) {
    startupMissing.push("candidate runtime did not emit OXREACT_STARTUP_PROFILE CPU/GPU startup stage timings");
  }

  return {
    status: "measured",
    cacheState,
    pairs,
    order: isPaired ? order : "single",
    baseline: baselineSummary,
    candidate: candidateSummary,
    paired,
    noise,
    missingEvidence: startupMissing,
    raw: { executionLog, byRole },
  };
}

/** The shared windowed and headless test-control presentation response. */
export function isPresentationReceipt(result) {
  return Number.isSafeInteger(result?.frameId) && result.frameId > 0
    && Number.isFinite(result.presentedAtMs) && result.presentedAtMs >= 0;
}

/**
 * Measures time from process start to first working interaction completing
 * and presenting a frame (e.g. selecting Excalidraw's rectangle tool and
 * verifying checked state + next presented frame).
 */
export async function runFirstInteractionSample({
  artifact,
  cacheState = "cold",
  xdgCacheHome,
  shaderCacheDir,
  adapter = "hardware",
  headless = false,
  lavapipe = false,
  viewport = { width: 1280, height: 800 },
  selector = '[data-testid="main-menu-trigger"]',
  verifyJs = `Boolean(document.querySelector('[data-testid="image-export-button"]') || document.querySelector('[role="menu"]'))`,
  timeoutMs = 45_000,
}) {
  const xdgDataHome = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-bench-int-xdg-"));
  const effectiveCacheHome =
    cacheState === "cold"
      ? fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-bench-int-cache-"))
      : xdgCacheHome;
  const effectiveShaderDir =
    cacheState === "cold"
      ? fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-bench-int-shader-"))
      : shaderCacheDir;

  const loadStart = loadAverage();
  const startedAt = new Date().toISOString();

  try {
    const childEnv = buildLaunchEnv({
      cacheState,
      xdgDataHome,
      xdgCacheHome: effectiveCacheHome,
      shaderCacheDir: effectiveShaderDir,
      lavapipe,
    });

    if (artifact.runtimeKind === "compact" && (headless || lavapipe)) {
      const tracePath = path.join(xdgDataHome, "first-interaction-trace.json");
      fs.writeFileSync(
        tracePath,
        JSON.stringify([{ click: selector }, { eval: verifyJs }]),
      );
      const args = [
        ...(artifact.packPath && artifact.pack?.container !== "appended" ? ["--pack", artifact.packPath] : []),
        "--headless",
        "--width",
        String(viewport.width),
        "--height",
        String(viewport.height),
        "--trace",
        tracePath,
      ];
      const res = await runTimedCommand(artifact.resolvedPath, args, { env: childEnv, timeoutMs });
      const loadEnd = loadAverage();
      let parsed = null;
      try {
        parsed = JSON.parse(res.stdout.trim());
      } catch {
        parsed = null;
      }
      const launchCheck = assertRuntimeLaunch(artifact, {
        binaryPath: artifact.resolvedPath,
        observedEngine: parsed?.engine ?? null,
      });
      const verified = Boolean(parsed?.results?.[1]);
      const reasons = [];
      if (res.timedOut) reasons.push(`timed out after ${timeoutMs} ms`);
      if (res.exitCode !== 0) reasons.push(`exited with code ${res.exitCode}`);
      if (!verified) reasons.push("interaction verification expression returned falsy");
      reasons.push(...launchCheck.reasons);
      return {
        startedAt,
        cacheState,
        binaryPath: artifact.resolvedPath,
        mountReadyMs: null,
        firstWorkingInteractionMs: reasons.length === 0 ? res.wallMs : null,
        presentation: null, // Compact headless traces only check the DOM.
        peakProcessTreeRssBytes: res.memory?.peakProcessTreeRssBytes ?? null,
        loadStart,
        loadEnd,
        observedEngine: parsed?.engine ?? null,
        launchAssertionPassed: launchCheck.passed,
        launchAssertionErrors: launchCheck.reasons,
        valid: reasons.length === 0,
        invalidReasons: reasons,
      };
    }

    // Windowed or headless --test-control path (works for both V8 and compact builds with windowed control)
    const runDir = path.join(xdgDataHome, "interaction-run");
    const cmd = [
      process.execPath,
      INTERACTION_DRIVER_PATH,
      artifact.resolvedPath,
      runDir,
      "--adapter",
      lavapipe ? "software" : adapter,
      "--width",
      String(viewport.width),
      "--height",
      String(viewport.height),
      "--selector",
      selector,
      "--verify-js",
      verifyJs,
      "--timeout-ms",
      String(timeoutMs),
    ];
    if (headless || lavapipe) cmd.push("--headless");
    if (artifact.packPath && !artifact.bundlePath && artifact.pack?.container !== "appended") {
      cmd.push("--pack", artifact.packPath);
    }
    try {
      const { summary } = await runIsolatedDriver(cmd, {
        runtimeKind: artifact.runtimeKind,
        runDir,
        hz: 60,
        timeoutMs: timeoutMs + 30_000,
        headless: Boolean(headless || lavapipe),
        env: childEnv,
        requireCpuWeight10000: !headless && !lavapipe,
      });
      const unsupportedReason = classifyControlSupportError((summary.invalidReasons ?? []).join("\n"));
      const launchCheck = assertRuntimeLaunch(artifact, {
        binaryPath: artifact.resolvedPath,
        observedEngine: summary.observedEngine ?? null,
        phases: summary.phases ?? {},
      });
      const reasons = [...(summary.invalidReasons ?? []), ...launchCheck.reasons];
      if (summary.valid && (summary.verified !== true || !isPresentationReceipt(summary.presentation))) {
        reasons.push("missing verified interaction or frame.nextPresented acknowledgement");
      }
      return {
        startedAt,
        cacheState,
        binaryPath: artifact.resolvedPath,
        mountReadyMs: summary.mountReadyMs ?? null,
        attempts: summary.attempts ?? [],
        monitorMillihertz: summary.monitorMillihertz ?? null,
        firstWorkingInteractionMs: summary.valid && reasons.length === 0 ? summary.firstWorkingInteractionMs : null,
        presentation: summary.presentation ?? null,
        peakProcessTreeRssBytes: summary.peakProcessTreeRssBytes ?? null,
        rootVmHwmBytes: summary.rootVmHwmBytes ?? null,
        observedChildPids: summary.observedChildPids ?? [],
        loadStart: summary.loadStart ?? loadStart,
        loadEnd: summary.loadEnd ?? loadAverage(),
        phases: summary.phases ?? {},
        observedEngine: summary.observedEngine ?? null,
        unsupportedControl: Boolean(unsupportedReason),
        unsupportedReason,
        launchAssertionPassed: launchCheck.passed,
        launchAssertionErrors: launchCheck.reasons,
        valid: reasons.length === 0 && summary.valid === true,
        invalidReasons: reasons,
      };
    } catch (err) {
      const msg = String(err?.message ?? err);
      const unsupportedReason = classifyControlSupportError(msg);
      return {
        startedAt,
        cacheState,
        binaryPath: artifact.resolvedPath,
        mountReadyMs: null,
        firstWorkingInteractionMs: null,
        peakProcessTreeRssBytes: null,
        loadStart,
        loadEnd: loadAverage(),
        unsupportedControl: Boolean(unsupportedReason),
        unsupportedReason,
        launchAssertionPassed: true,
        launchAssertionErrors: [],
        valid: false,
        invalidReasons: [unsupportedReason ?? msg.split("\n")[0]],
      };
    }
  } finally {
    fs.rmSync(xdgDataHome, { recursive: true, force: true });
    if (cacheState === "cold") {
      fs.rmSync(effectiveCacheHome, { recursive: true, force: true });
      fs.rmSync(effectiveShaderDir, { recursive: true, force: true });
    }
  }
}

/** Runs interleaved first-working-interaction pairs (cold or warm). */
export async function runInterleavedFirstInteraction({
  artifacts,
  cacheState = "cold",
  pairs = 10,
  order = "ab-ba",
  workDir,
  adapter = "hardware",
  headless = false,
  lavapipe = false,
  viewport = { width: 1280, height: 800 },
  selector = '[data-testid="main-menu-trigger"]',
  verifyJs = `Boolean(document.querySelector('[data-testid="image-export-button"]') || document.querySelector('[role="menu"]'))`,
  timeoutMs = 45_000,
  seed = 20260401,
  runner = runFirstInteractionSample,
}) {
  const isPaired = Boolean(artifacts.candidate);
  const roles = isPaired ? ["baseline", "candidate"] : ["baseline"];
  const sealed = checkSealedHooks(artifacts, roles, "first-working-interaction");
  if (sealed.length > 0) {
    return {
      status: "missing-evidence",
      cacheState,
      pairs: 0,
      baseline: null,
      candidate: null,
      paired: null,
      noise: {},
      missingEvidence: sealed,
      raw: { executionLog: [], byRole: { baseline: [], candidate: [] } },
    };
  }
  const warmDirs = {};
  const warmupFailures = [];

  if (cacheState === "warm") {
    for (const role of roles) {
      const cacheDir = path.join(workDir, `interaction-warm-${role}-cache`);
      const shaderDir = path.join(workDir, `interaction-warm-${role}-shader`);
      fs.rmSync(cacheDir, { recursive: true, force: true });
      fs.rmSync(shaderDir, { recursive: true, force: true });
      fs.mkdirSync(cacheDir, { recursive: true });
      fs.mkdirSync(shaderDir, { recursive: true });
      warmDirs[role] = { cacheDir, shaderDir };
      const warmup = await runner({
        artifact: artifacts[role],
        cacheState: "warm",
        xdgCacheHome: cacheDir,
        shaderCacheDir: shaderDir,
        adapter,
        headless,
        lavapipe,
        viewport,
        selector,
        verifyJs,
        timeoutMs,
      });
      if (!warmup.valid) {
        warmupFailures.push(`${role} cache warmup failed: ${warmup.invalidReasons?.join(", ") || "invalid sample"}`);
      }
    }
  }

  const schedule = isPaired
    ? buildInterleavedSchedule(pairs, order)
    : Array.from({ length: pairs }, (_, i) => ({
        pair: i + 1,
        slot: 1,
        orderInPair: ["baseline"],
        role: "baseline",
      }));

  const executionLog = [];
  const byRole = { baseline: [], candidate: [] };
  const unsupportedRoles = new Map();
  for (let i = 0; i < schedule.length; i += 1) {
    const step = schedule[i];
    if (unsupportedRoles.has(step.role)) continue;
    const sample = await runner({
      artifact: artifacts[step.role],
      cacheState,
      xdgCacheHome: warmDirs[step.role]?.cacheDir,
      shaderCacheDir: warmDirs[step.role]?.shaderDir,
      adapter,
      headless,
      lavapipe,
      viewport,
      selector,
      verifyJs,
      timeoutMs,
    });
    if (sample.unsupportedControl) {
      unsupportedRoles.set(step.role, sample.unsupportedReason ?? sample.invalidReasons?.[0] ?? "unsupported control");
    }
    const rec = { executionIndex: i + 1, pair: step.pair, slot: step.slot, role: step.role, ...sample };
    executionLog.push(rec);
    byRole[step.role].push(rec);
  }

  const summarizeSide = (samples) => {
    const valid = samples.filter((s) => s.valid);
    const unsupported = samples.find((s) => s.unsupportedControl);
    return {
      runs: samples.length,
      validRuns: valid.length,
      valid: samples.length > 0 && valid.length === samples.length,
      unsupportedControl: Boolean(unsupported),
      unsupportedReason: unsupported?.unsupportedReason ?? null,
      invalidReasons: samples.flatMap((s) =>
        s.valid || s.unsupportedControl ? [] : s.invalidReasons.map((r) => `pair ${s.pair}: ${r}`),
      ),
      launchAssertionErrors: samples.flatMap((s) => s.launchAssertionErrors ?? []),
      firstWorkingInteractionMs: summarizeDistribution(valid.map((s) => s.firstWorkingInteractionMs), { digits: 2 }),
      mountReadyMs: summarizeDistribution(valid.map((s) => s.mountReadyMs), { digits: 2 }),
      afterMountMs: summarizeDistribution(valid
        .filter((s) => Number.isFinite(s.mountReadyMs) && Number.isFinite(s.firstWorkingInteractionMs))
        .map((s) => s.firstWorkingInteractionMs - s.mountReadyMs), { digits: 2 }),
    };
  };

  const baseline = summarizeSide(byRole.baseline);
  const candidate = isPaired ? summarizeSide(byRole.candidate) : null;
  const paired = isPaired
    ? {
        firstWorkingInteractionMs: comparePaired(
          byRole.baseline.map((s) => (s.valid ? s.firstWorkingInteractionMs : null)),
          byRole.candidate.map((s) => (s.valid ? s.firstWorkingInteractionMs : null)),
          { seed: seed + 10, digits: 2, higherIsBetter: false },
        ),
      }
    : null;

  const missingEvidence = [...warmupFailures];
  for (const [role, reason] of unsupportedRoles.entries()) {
    missingEvidence.push(
      `first-working-interaction-${cacheState} (${role}): ${reason} (interactive control requires windowed --test-control support)`,
    );
  }
  const hasAnyValid = baseline.validRuns > 0 || (candidate?.validRuns ?? 0) > 0;
  const allComplete =
    unsupportedRoles.size === 0 &&
    baseline.valid &&
    (!isPaired || (candidate?.valid === true && baseline.runs === pairs && candidate.runs === pairs));
  const status = !hasAnyValid
    ? "missing-evidence"
    : allComplete
      ? "measured"
      : "partial";

  return {
    status,
    cacheState,
    pairs,
    order: isPaired ? order : "single",
    baseline,
    candidate,
    paired,
    noise: {
      baseline: evaluateNoise(baseline.firstWorkingInteractionMs, "interaction"),
      ...(isPaired ? { candidate: evaluateNoise(candidate.firstWorkingInteractionMs, "interaction") } : {}),
    },
    missingEvidence,
    raw: { executionLog, byRole },
  };
}

/**
 * Extracts detailed frame pacing, frame budget misses, per-stage CPU/GPU
 * timings, and GPU upload telemetry (distinguishing explicit counters vs
 * proxies + missing evidence) from an OXREACT_FRAME_TIMELINE recording.
 */
export function extractFrameMetricsFromTimeline(timeline, driverSummary = null, { slots = 300, targetHz = 60 } = {}) {
  const missingEvidence = [];
  if (!Array.isArray(timeline?.frames) || !timeline.frames.every((f) => f && typeof f === "object")) {
    return {
      valid: false,
      invalidReasons: ["missing or malformed frame timeline JSON"],
      missingEvidence: ["frame timeline recording unavailable", "GPU upload evidence unavailable"],
      gpuUploads: frameUploads([]),
    };
  }

  const periodMs = 1000 / targetHz;
  const periodNs = periodMs * 1e6;
  const wheelNs = Array.isArray(timeline.wheelNs) ? timeline.wheelNs : [];
  const firstWheel = wheelNs[0];
  const active =
    typeof firstWheel === "number"
      ? timeline.frames.filter(
          (frame) => frame.vsyncNs >= firstWheel && frame.vsyncNs < firstWheel + slots * periodMs * 1e6,
        )
      : timeline.frames;

  const submitted = active.filter((f) => f.submitNs != null);
  const fresh = submitted.filter((f) => f.commitSequence === f.sequence);
  const onTime = fresh.filter((f) => f.commitNs != null && f.commitNs <= f.deadlineNs);
  const onTimeSlotsSet = new Set(
    active.length > 0
      ? onTime
          .map((f) => Math.round((f.vsyncNs - active[0].vsyncNs) / periodNs))
          .filter((slot) => slot >= 0 && slot < slots)
      : [],
  );

  const onTimeSlots = driverSummary?.onTimeSlots ?? onTimeSlotsSet.size;
  const effectiveSlots = driverSummary?.slots ?? slots;
  const frameBudgetMisses = Math.max(0, effectiveSlots - onTimeSlots);
  const deadlineRatio = driverSummary?.deadlineRatio ?? (effectiveSlots > 0 ? onTimeSlots / effectiveSlots : 0);

  const stageArrayMs = (frames, endField, startField) =>
    frames
      .filter((f) => typeof f[endField] === "number" && typeof f[startField] === "number")
      .map((f) => (f[endField] - f[startField]) / 1e6);

  const submitIntervalsMs = submitted
    .slice(1)
    .map((f, idx) => (f.submitNs - submitted[idx].submitNs) / 1e6);

  const stagesMs = {
    tickToCommit: summarizeDistribution(stageArrayMs(fresh, "commitNs", "vsyncNs"), { digits: 3 }),
    commitLateness: summarizeDistribution(stageArrayMs(fresh, "commitNs", "deadlineNs"), { digits: 3 }),
    paint: summarizeDistribution(stageArrayMs(fresh, "commitNs", "paintStartNs"), { digits: 3 }),
    latch: summarizeDistribution(stageArrayMs(submitted, "latchEndNs", "latchNs"), { digits: 3 }),
    encode: summarizeDistribution(stageArrayMs(submitted, "encodeEndNs", "latchEndNs"), { digits: 3 }),
    latchAndEncode: summarizeDistribution(stageArrayMs(submitted, "encodeEndNs", "latchNs"), { digits: 3 }),
    submit: summarizeDistribution(stageArrayMs(submitted, "submitNs", "encodeEndNs"), { digits: 3 }),
    submitInterval: summarizeDistribution(submitIntervalsMs, { digits: 3 }),
  };

  const uploads = checkDriverUploads(frameUploads(active, timeline.dropped), driverSummary?.gpuUploads);
  if (!uploads.explicitCountersAvailable) missingEvidence.push(uploads.reason);
  const gpuUploads = {
    ...uploads,
    // Activity diagnostics only. Never fill upload counters from these.
    proxies: {
      renderedFrames: active.filter((f) => f.rendered === true).length,
      submittedFrames: submitted.length,
      freshFrames: fresh.length,
      staleReusedFrames: Math.max(0, submitted.length - fresh.length),
    },
  };

  const valid = driverSummary ? driverSummary.valid === true : active.length > 0;
  const invalidReasons = driverSummary
    ? valid
      ? []
      : [...(driverSummary.invalidReasons ?? ["driver did not report run valid"])]
    : active.length > 0
      ? []
      : ["no active frames found in timeline"];

  return {
    valid,
    invalidReasons,
    adapter: timeline.adapter ?? driverSummary?.adapter ?? null,
    slots: effectiveSlots,
    onTimeSlots,
    frameBudgetMisses,
    frameBudgetMissRate: round(effectiveSlots > 0 ? frameBudgetMisses / effectiveSlots : 1, 4),
    deadlineRatio: round(deadlineRatio, 4),
    submitted: submitted.length,
    fresh: fresh.length,
    droppedTimelineSamples: timeline.dropped ?? 0,
    stagesMs,
    gpuUploads,
    missingEvidence,
  };
}

/** Run one driver against a nested Linux display or the native desktop. */
async function runIsolatedDriver(
  command,
  { runDir, runtimeKind, hz = 60, timeoutMs = 240_000, headless = false, env = {}, requireCpuWeight10000 = false },
) {
  fs.mkdirSync(runDir, { recursive: true });
  const summaryPath = path.join(runDir, "summary.json");
  fs.rmSync(summaryPath, { force: true });

  const childEnv = { ...process.env };
  delete childEnv.VK_ICD_FILENAMES;
  delete childEnv.VK_DRIVER_FILES;
  Object.assign(childEnv, env);

  const innerTimeoutSec = Math.max(30, Math.floor(timeoutMs / 1000) - 20);
  let cmd;
  let args;

  const display = displayLaunch(runtimeKind, headless);
  childEnv.OXREACT_CONTROL_STDIO = display.stdio ? "1" : "0";
  if (display.checkRefresh) childEnv.OXREACT_REPORT_REFRESH = "1";
  if (display.direct) {
    cmd = command[0];
    args = command.slice(1);
  } else {
    if (!fs.existsSync(NESTED_HYPRLAND_SCRIPT)) {
      throw new Error(`missing nested Hyprland wrapper at ${NESTED_HYPRLAND_SCRIPT}`);
    }
    const baseCmd = [
      NESTED_HYPRLAND_SCRIPT,
      "--hz",
      String(hz),
      "--size",
      "1280x800",
      "--timeout",
      String(innerTimeoutSec),
      "--log",
      path.join(runDir, "compositor.log"),
      "--",
      ...command,
    ];
    if (requireCpuWeight10000 && process.platform === "linux" && readCpuWeight() !== 10000) {
      cmd = "systemd-run";
      args = ["--user", "--scope", "--quiet", "-p", "CPUWeight=10000", ...baseCmd];
    } else {
      cmd = baseCmd[0];
      args = baseCmd.slice(1);
    }
  }

  const res = await runTimedCommand(cmd, args, { env: childEnv, timeoutMs });
  fs.writeFileSync(path.join(runDir, "driver.log"), `${res.stdout}\n--- STDERR ---\n${res.stderr}\n`);

  if (!fs.existsSync(summaryPath)) {
    throw new Error(
      `driver exited ${res.exitCode} (timedOut=${res.timedOut}) without writing ${summaryPath}:\n${res.stderr.slice(-1500) || res.stdout.slice(-1500)}`,
    );
  }
  const summary = JSON.parse(fs.readFileSync(summaryPath, "utf8"));
  if (display.checkRefresh && summary.valid) {
    const log = fs.readFileSync(path.join(runDir, "runtime.log"), "utf8");
    summary.monitorMillihertz = nativeRefresh(log, hz);
  }
  return {
    summary,
    timelinePath: path.join(runDir, "timeline.json"),
    driverRes: res,
  };
}

/**
 * Measure a command and all live descendants using native resident counters.
 */
export async function runProcessTreeMemorySample({
  artifact,
  args = [],
  cacheState = "warm",
  env = {},
  timeoutMs = 60_000,
  rssIntervalMs = 25,
}) {
  const xdgDataHome = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-bench-mem-xdg-"));
  const xdgCacheHome = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-bench-mem-cache-"));
  const shaderDir = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-bench-mem-shader-"));
  const loadStart = loadAverage();
  try {
    const childEnv = buildLaunchEnv({
      cacheState,
      xdgDataHome,
      xdgCacheHome,
      shaderCacheDir: shaderDir,
      extraEnv: env,
    });
    const res = await runTimedCommand(artifact.resolvedPath, args, {
      env: childEnv,
      timeoutMs,
      rssIntervalMs,
    });
    const reasons = [];
    if (res.timedOut) reasons.push(`timed out after ${timeoutMs} ms`);
    if (res.exitCode !== 0) reasons.push(`exited with code ${res.exitCode}`);
    if (!Number.isSafeInteger(res.memory?.peakProcessTreeRssBytes) || res.memory.peakProcessTreeRssBytes <= 0) {
      reasons.push(res.memory?.rssError ?? "no process-tree RSS sample captured");
    }
    return {
      valid: reasons.length === 0,
      invalidReasons: reasons,
      exitCode: res.exitCode,
      timedOut: res.timedOut,
      wallMs: res.wallMs,
      peakProcessTreeRssBytes: res.memory?.peakProcessTreeRssBytes ?? null,
      sampledPeakTreeRssBytes: res.memory?.sampledPeakTreeRssBytes ?? null,
      rootVmHwmBytes: res.memory?.rootVmHwmBytes ?? null,
      maxChildRssBytes: res.memory?.maxChildRssBytes ?? 0,
      observedChildPids: res.memory?.observedChildPids ?? [],
      samples: res.memory?.samples ?? 0,
      ...(res.memory?.residency ? {
        residency: res.memory.residency,
        rootPeakWorkingSetBytes: res.memory.rootPeakWorkingSetBytes,
      } : {}),
      loadStart,
      loadEnd: loadAverage(),
    };
  } finally {
    fs.rmSync(xdgDataHome, { recursive: true, force: true });
    fs.rmSync(xdgCacheHome, { recursive: true, force: true });
    fs.rmSync(shaderDir, { recursive: true, force: true });
  }
}

/** Runs interleaved warm or cold Excalidraw peak process-tree RSS memory pairs. */
export async function runInterleavedMemory({
  artifacts,
  cacheState = "warm",
  pairs = 10,
  order = "ab-ba",
  workDir,
  lavapipe = false,
  headless = false,
  headlessRss = false,
  sampleMemory = true,
  timeoutMs = 240_000,
  seed = 20260401,
  driverRunner = runIsolatedDriver,
}) {
  const isPaired = Boolean(artifacts.candidate);
  const roles = isPaired ? ["baseline", "candidate"] : ["baseline"];
  const missingEvidence = [];

  if (process.platform !== "linux" && (!Object.hasOwn(PORTABLE_RSS, process.platform) || lavapipe)) {
    return {
      status: "missing-evidence",
      cacheState,
      pairs: 0,
      missingEvidence: [lavapipe ? "lavapipe accounting requires Linux /proc" : "unsupported process-tree RSS platform"],
    };
  }
  const effectiveHeadless = Boolean(lavapipe || headlessRss);
  if (!effectiveHeadless && headless) {
    return {
      status: "missing-evidence",
      cacheState,
      pairs: 0,
      missingEvidence: [
        "Excalidraw memory workload requires windowed hardware, --lavapipe, or diagnostic --headless-rss",
      ],
    };
  }

  const sealed = checkSealedHooks(artifacts, roles, "Excalidraw memory workload");
  if (sealed.length > 0) {
    return {
      status: "missing-evidence",
      cacheState,
      pairs: 0,
      baseline: null,
      candidate: null,
      paired: null,
      noise: {},
      missingEvidence: sealed,
      raw: { executionLog: [], byRole: { baseline: [], candidate: [] } },
    };
  }

  const lavapipeIcd = lavapipe ? findLavapipeIcd() : null;
  if (lavapipe && !lavapipeIcd) {
    return {
      status: "missing-evidence",
      cacheState,
      pairs: 0,
      missingEvidence: ["lavapipe ICD unavailable on this machine"],
    };
  }

  const schedule = isPaired
    ? buildInterleavedSchedule(pairs, order)
    : Array.from({ length: pairs }, (_, i) => ({
        pair: i + 1,
        slot: 1,
        orderInPair: ["baseline"],
        role: "baseline",
      }));

  const executionLog = [];
  const byRole = { baseline: [], candidate: [] };
  const unsupportedRoles = new Map();

  for (let i = 0; i < schedule.length; i += 1) {
    const step = schedule[i];
    if (unsupportedRoles.has(step.role)) continue;
    const artifact = artifacts[step.role];
    const runDir = path.join(workDir, `memory-${cacheState}`, `pair-${step.pair}-${step.role}`);
    const env = cacheState === "cold" ? { ...COLD_CACHE_ENV } : {};
    const cmd = [process.execPath, MEMORY_DRIVER_PATH, artifact.resolvedPath, runDir];
    if (artifact.packPath && !artifact.bundlePath && artifact.pack?.container !== "appended") {
      cmd.push("--pack", artifact.packPath);
    }
    if (lavapipe) {
      env.VK_ICD_FILENAMES = lavapipeIcd;
      env.VK_DRIVER_FILES = lavapipeIcd;
      cmd.push("--lavapipe");
    } else if (headlessRss) {
      cmd.push("--headless-rss");
    }
    if (sampleMemory && !headlessRss) cmd.push("--samples");

    let runResult;
    try {
      const { summary, driverRes } = await driverRunner(cmd, {
        runDir,
        hz: 60,
        timeoutMs,
        runtimeKind: artifact.runtimeKind,
        headless: effectiveHeadless,
        env,
        requireCpuWeight10000: !effectiveHeadless,
      });
      const unsupportedReason = classifyControlSupportError((summary.invalidReasons ?? []).join("\n"));
      if (unsupportedReason) unsupportedRoles.set(step.role, unsupportedReason);
      const invalidReasons = [...(summary.invalidReasons ?? [])];
      if (driverRes?.timedOut) invalidReasons.push("memory driver timed out");
      if (driverRes && driverRes.exitCode !== 0) invalidReasons.push("memory driver failed");
      const peakProcessTreeRssBytes = summary.peakProcessTreeRssBytes ?? summary.peakBytes ?? null;
      if (!Number.isSafeInteger(peakProcessTreeRssBytes) || peakProcessTreeRssBytes <= 0) {
        invalidReasons.push("missing or invalid process-tree RSS peak");
      }
      if (summary.rssError && !invalidReasons.includes(summary.rssError)) invalidReasons.push(summary.rssError);
      if (summary.valid && (summary.residency || (driverRes && Object.hasOwn(PORTABLE_RSS, process.platform)))) {
        const problem = portableRssProblem(summary, process.platform, effectiveHeadless);
        if (problem) invalidReasons.push(problem);
      }
      runResult = {
        ...summary,
        peakBytes: peakProcessTreeRssBytes,
        peakProcessTreeRssBytes,
        unsupportedControl: Boolean(unsupportedReason),
        unsupportedReason,
        valid: summary.valid === true && invalidReasons.length === 0,
        invalidReasons,
        launchAssertionPassed: true,
        launchAssertionErrors: [],
      };
    } catch (err) {
      const msg = String(err?.message ?? err);
      const unsupportedReason = classifyControlSupportError(msg);
      if (unsupportedReason) unsupportedRoles.set(step.role, unsupportedReason);
      runResult = {
        valid: false,
        unsupportedControl: Boolean(unsupportedReason),
        unsupportedReason,
        invalidReasons: [unsupportedReason ?? msg.split("\n")[0]],
        peakBytes: null,
        peakProcessTreeRssBytes: null,
        phases: [],
        launchAssertionPassed: true,
        launchAssertionErrors: [],
      };
    }

    const rec = { executionIndex: i + 1, pair: step.pair, slot: step.slot, role: step.role, ...runResult };
    executionLog.push(rec);
    byRole[step.role].push(rec);
  }

  for (const [role, reason] of unsupportedRoles.entries()) {
    missingEvidence.push(`${role} (${artifacts[role].engineId}): ${reason}`);
  }

  const summarizeSide = (samples) => {
    const valid = samples.filter((s) => s.valid);
    const rss = summarizeDistribution(valid.map((s) => s.peakProcessTreeRssBytes), { digits: 0 });
    const sampleUnavailable = samples.find((s) => s.sampleMemoryUnavailableReason)?.sampleMemoryUnavailableReason ?? null;
    return {
      runs: samples.length,
      validRuns: valid.length,
      valid: samples.length > 0 && valid.length === samples.length,
      unsupportedControl: samples.some((s) => s.unsupportedControl),
      invalidReasons: samples.flatMap((s) =>
        s.valid || s.unsupportedControl ? [] : s.invalidReasons.map((r) => `pair ${s.pair}: ${r}`),
      ),
      launchAssertionErrors: samples.flatMap((s) => s.launchAssertionErrors ?? []),
      adapter: samples.find((s) => s.adapter)?.adapter ?? null,
      peakSources: summarizePeaks(valid),
      peakProcessTreeRssBytes: rss,
      peakProcessTreeRssMiB:
        typeof rss.median === "number" ? round(rss.median / (1024 * 1024), 1) : null,
      gpuMemoryStats: valid.map((s) => s.sampledMaxBytes?.gpu ?? null).filter(Boolean),
      engineMemoryStats: valid.map((s) => s.sampledMaxBytes?.engine ?? s.sampledMaxBytes?.v8 ?? null).filter(Boolean),
      ...(sampleUnavailable ? { sampleMemoryUnavailableReason: sampleUnavailable } : {}),
    };
  };

  const baseline = summarizeSide(byRole.baseline);
  const candidate = isPaired ? summarizeSide(byRole.candidate) : null;
  if (baseline.sampleMemoryUnavailableReason) {
    missingEvidence.push(`baseline memory.sample unavailable: ${baseline.sampleMemoryUnavailableReason}`);
  }
  if (candidate?.sampleMemoryUnavailableReason) {
    missingEvidence.push(`candidate memory.sample unavailable: ${candidate.sampleMemoryUnavailableReason}`);
  }

  const paired = isPaired
    ? {
        peakProcessTreeRssBytes: comparePaired(
          byRole.baseline.map((s) => (s.valid ? s.peakProcessTreeRssBytes : null)),
          byRole.candidate.map((s) => (s.valid ? s.peakProcessTreeRssBytes : null)),
          { seed: seed + 20, digits: 0, higherIsBetter: false },
        ),
      }
    : null;

  const anyValid = baseline.validRuns > 0 || (candidate?.validRuns ?? 0) > 0;
  if (!anyValid) missingEvidence.push("no valid process-tree RSS samples");
  const status =
    !anyValid
      ? "missing-evidence"
      : unsupportedRoles.size > 0 || !baseline.valid || (candidate && !candidate.valid)
        ? "partial"
        : "measured";

  return {
    status,
    cacheState,
    reportOnly: cacheState === "cold" || lavapipe || headlessRss,
    lavapipe,
    ...(headlessRss ? { diagnostic: "headless-rss", promotionEligible: false } : {}),
    ...(lavapipe ? { promotionEligible: false } : {}),
    pairs,
    order: isPaired ? order : "single",
    baseline,
    candidate,
    paired,
    noise: {
      baseline: evaluateNoise(baseline.peakProcessTreeRssBytes, "memory"),
      ...(isPaired ? { candidate: evaluateNoise(candidate.peakProcessTreeRssBytes, "memory") } : {}),
    },
    missingEvidence,
    raw: { executionLog, byRole },
  };
}

/** Runs interleaved 1,000-element Excalidraw pan runs in nested Hyprland. */
export async function runInterleavedPan({
  artifacts,
  runs = 10,
  order = "ab-ba",
  workDir,
  panHz = 180,
  headless = false,
  lavapipe = false,
  timeoutMs = 240_000,
  seed = 20260401,
  driverRunner = runIsolatedDriver,
}) {
  const isPaired = Boolean(artifacts.candidate);
  const roles = isPaired ? ["baseline", "candidate"] : ["baseline"];
  const missingEvidence = [];

  if (headless || lavapipe) {
    missingEvidence.push("1,000-element Excalidraw pan requires windowed hardware presentation");
  }
  missingEvidence.push(...checkSealedHooks(artifacts, roles, "Excalidraw pan"));
  if (missingEvidence.length > 0) {
    return {
      status: "missing-evidence",
      runs: 0,
      baseline: null,
      candidate: null,
      paired: null,
      noise: {},
      missingEvidence,
      raw: { executionLog: [], byRole: { baseline: [], candidate: [] } },
    };
  }

  const schedule = isPaired
    ? buildInterleavedSchedule(runs, order)
    : Array.from({ length: runs }, (_, i) => ({
        pair: i + 1,
        slot: 1,
        orderInPair: ["baseline"],
        role: "baseline",
      }));

  const executionLog = [];
  const byRole = { baseline: [], candidate: [] };
  const timelineMissingEvidence = new Set();
  const unsupportedRoles = new Map();

  for (let i = 0; i < schedule.length; i += 1) {
    const step = schedule[i];
    if (unsupportedRoles.has(step.role)) continue;
    const artifact = artifacts[step.role];
    const runDir = path.join(workDir, "pan", `pair-${step.pair}-${step.role}`);
    let rec;
    try {
      const { summary, timelinePath } = await driverRunner(
        [process.execPath, PAN_DRIVER_PATH, artifact.resolvedPath, runDir],
        { runDir, runtimeKind: artifact.runtimeKind, hz: panHz, timeoutMs, headless: false, requireCpuWeight10000: true },
      );
      const timeline = fs.existsSync(timelinePath) ? JSON.parse(fs.readFileSync(timelinePath, "utf8")) : null;
      const extracted = extractFrameMetricsFromTimeline(timeline, summary, {
        // The nested display runs at 180 Hz by default. The driver's
        // 300 wheel slots span five seconds at its own 60 Hz cadence.
        slots: summary.slots ?? 300,
        targetHz: summary.targetHz ?? timeline?.targetHz ?? 60,
      });
      for (const gap of extracted.missingEvidence) timelineMissingEvidence.add(`${step.role} run ${step.pair}: ${gap}`);
      rec = {
        executionIndex: i + 1,
        pair: step.pair,
        slot: step.slot,
        role: step.role,
        ...summary,
        ...extracted,
        timelinePath,
        unsupportedControl: false,
        launchAssertionPassed: true,
        launchAssertionErrors: [],
      };
    } catch (err) {
      const msg = String(err?.message ?? err);
      const unsupportedReason = classifyControlSupportError(msg);
      if (unsupportedReason) unsupportedRoles.set(step.role, unsupportedReason);
      rec = {
        executionIndex: i + 1,
        pair: step.pair,
        slot: step.slot,
        role: step.role,
        valid: false,
        unsupportedControl: Boolean(unsupportedReason),
        unsupportedReason,
        invalidReasons: [unsupportedReason ?? msg.split("\n")[0]],
        deadlineRatio: null,
        frameBudgetMisses: null,
        launchAssertionPassed: true,
        launchAssertionErrors: [],
      };
    }
    executionLog.push(rec);
    byRole[step.role].push(rec);
  }

  for (const [role, reason] of unsupportedRoles.entries()) {
    timelineMissingEvidence.add(`${role} (${artifacts[role].engineId}): ${reason}`);
  }

  const summarizeSide = (samples) => {
    const valid = samples.filter((s) => s.valid);
    const worst = valid.reduce((a, b) => !a || b.deadlineRatio < a.deadlineRatio ? b : a, null);
    const ratios = valid.map((s) => s.deadlineRatio).filter((v) => typeof v === "number");
    const dist = summarizeDistribution(ratios, { digits: 4 });
    const stageMed = (key, stat) => round(median(valid.map((s) => s.stagesMs?.[key]?.[stat])), 3);
    return {
      runCount: samples.length,
      validRuns: valid.length,
      valid: samples.length > 0 && valid.length === samples.length,
      unsupportedControl: samples.some((s) => s.unsupportedControl),
      invalidReasons: samples.flatMap((s) =>
        s.valid || s.unsupportedControl ? [] : s.invalidReasons.map((r) => `run ${s.pair}: ${r}`),
      ),
      launchAssertionErrors: samples.flatMap((s) => s.launchAssertionErrors ?? []),
      adapter: samples.find((s) => s.adapter)?.adapter ?? null,
      worstPan: worst && {
        pair: worst.pair,
        slot: worst.slot,
        misses: worst.frameBudgetMisses,
        tickToCommitMs: worst.stagesMs?.tickToCommit?.p95 ?? null,
        latchAndEncodeMs: worst.stagesMs?.latchAndEncode?.p95 ?? null,
        uploadBytes: worst.gpuUploads?.perFrameUploadBytes?.p95 ?? null,
      },
      deadlineRatio: dist,
      minDeadlineRatio: dist.min,
      medianDeadlineRatio: dist.median,
      frameBudgetMissesTotal: valid.reduce((sum, s) => sum + (s.frameBudgetMisses ?? 0), 0),
      cpuStageP50MediansMs: {
        tickToCommit: stageMed("tickToCommit", "p50"),
        commitLateness: stageMed("commitLateness", "p50"),
        paint: stageMed("paint", "p50"),
        latch: stageMed("latch", "p50"),
        encode: stageMed("encode", "p50"),
        latchAndEncode: stageMed("latchAndEncode", "p50"),
        submit: stageMed("submit", "p50"),
        submitInterval: stageMed("submitInterval", "p50"),
      },
      cpuStageP95MediansMs: {
        tickToCommit: stageMed("tickToCommit", "p95"),
        commitLateness: stageMed("commitLateness", "p95"),
        paint: stageMed("paint", "p95"),
        latch: stageMed("latch", "p95"),
        encode: stageMed("encode", "p95"),
        latchAndEncode: stageMed("latchAndEncode", "p95"),
        submit: stageMed("submit", "p95"),
        submitInterval: stageMed("submitInterval", "p95"),
      },
      gpuUploads: poolUploads(samples),
    };
  };

  const baseline = summarizeSide(byRole.baseline);
  const candidate = isPaired ? summarizeSide(byRole.candidate) : null;
  const paired = isPaired
    ? {
        deadlineRatio: comparePaired(
          byRole.baseline.map((s) => (s.valid ? s.deadlineRatio : null)),
          byRole.candidate.map((s) => (s.valid ? s.deadlineRatio : null)),
          { seed: seed + 30, digits: 4, higherIsBetter: true },
        ),
        tickToCommitP95Ms: comparePaired(
          byRole.baseline.map((s) => (s.valid ? s.stagesMs?.tickToCommit?.p95 ?? null : null)),
          byRole.candidate.map((s) => (s.valid ? s.stagesMs?.tickToCommit?.p95 ?? null : null)),
          { seed: seed + 31, digits: 3, higherIsBetter: false },
        ),
        latchAndEncodeP95Ms: comparePaired(
          byRole.baseline.map((s) => (s.valid ? s.stagesMs?.latchAndEncode?.p95 ?? null : null)),
          byRole.candidate.map((s) => (s.valid ? s.stagesMs?.latchAndEncode?.p95 ?? null : null)),
          { seed: seed + 32, digits: 3, higherIsBetter: false },
        ),
      }
    : null;

  const anyValid = baseline.validRuns > 0 || (candidate?.validRuns ?? 0) > 0;
  const status =
    unsupportedRoles.size > 0 && !anyValid
      ? "missing-evidence"
      : unsupportedRoles.size > 0 || (anyValid && (!baseline.valid || (candidate && !candidate.valid)))
        ? "partial"
        : "measured";

  return {
    status,
    runs,
    panHz,
    order: isPaired ? order : "single",
    baseline,
    candidate,
    paired,
    noise: {
      baseline: evaluateNoise(baseline.deadlineRatio, "pan"),
      ...(isPaired ? { candidate: evaluateNoise(candidate.deadlineRatio, "pan") } : {}),
    },
    missingEvidence: [...timelineMissingEvidence],
    raw: { executionLog, byRole },
  };
}

/** Packs the plain <textarea> fixture into an isolated benchmark directory if oxreact CLI exists. */
function packTextareaFixtureIsolated(outPath) {
  const exeSuffix = process.platform === "win32" ? ".exe" : "";
  const candidates = [
    process.env.OXREACT_BIN,
    path.join(REPO_ROOT, `target/dist/oxreact${exeSuffix}`),
    path.join(REPO_ROOT, `target/debug/oxreact${exeSuffix}`),
  ].filter(Boolean);
  const cli = candidates.find((c) => fs.existsSync(c));
  if (!cli) return { packPath: null, error: "oxreact CLI binary not found to pack typing-textarea fixture" };
  fs.mkdirSync(path.dirname(outPath), { recursive: true });
  fs.rmSync(outPath, { force: true });
  execFileSync(cli, ["pack", TYPING_FIXTURE_DIR, "--out", outPath], {
    encoding: "utf8",
    timeout: 120_000,
    stdio: ["ignore", "pipe", "pipe"],
  });
  return { packPath: outPath, error: null };
}

/** Runs interleaved 60 Hz typing input-to-present latency runs for Excalidraw and textarea. */
export async function runInterleavedTyping({
  artifacts,
  runs = 10,
  order = "ab-ba",
  workDir,
  typingHz = 60,
  headless = false,
  lavapipe = false,
  timeoutMs = 180_000,
  seed = 20260401,
  driverRunner = runIsolatedDriver,
  textareaPackPath = null,
}) {
  const isPaired = Boolean(artifacts.candidate);
  const roles = isPaired ? ["baseline", "candidate"] : ["baseline"];
  const missingEvidence = [];

  if (headless || lavapipe) {
    missingEvidence.push("typing input-to-present latency requires windowed hardware presentation at 60 Hz");
  }
  missingEvidence.push(...checkSealedHooks(artifacts, roles, "typing latency"));
  if (missingEvidence.length > 0) {
    return {
      status: "missing-evidence",
      runs: 0,
      baseline: null,
      candidate: null,
      paired: null,
      noise: {},
      missingEvidence,
      raw: { executionLog: [], byRole: { baseline: {}, candidate: {} } },
    };
  }

  const textareaPack = textareaPackPath
    ? { packPath: textareaPackPath, error: null }
    : packTextareaFixtureIsolated(path.join(workDir, "typing", "textarea.oxpak"));
  if (textareaPack.error) missingEvidence.push(textareaPack.error);

  const schedule = isPaired
    ? buildInterleavedSchedule(runs, order)
    : Array.from({ length: runs }, (_, i) => ({
        pair: i + 1,
        slot: 1,
        orderInPair: ["baseline"],
        role: "baseline",
      }));

  const executionLog = [];
  const byRole = {
    baseline: { excalidraw: [], textarea: [] },
    candidate: { excalidraw: [], textarea: [] },
  };
  const unsupportedRoles = new Map();

  for (const target of TYPING_TARGETS) {
    if (target === "textarea" && !textareaPack.packPath) continue;
    for (let i = 0; i < schedule.length; i += 1) {
      const step = schedule[i];
      if (unsupportedRoles.has(step.role)) continue;
      const artifact = artifacts[step.role];
      const runDir = path.join(workDir, "typing", target, `pair-${step.pair}-${step.role}`);
      const binaryForTarget =
        target === "textarea" ? (artifact.runtimePath ?? artifact.resolvedPath) : artifact.resolvedPath;
      const cmd =
        target === "textarea"
          ? [process.execPath, TYPING_DRIVER_PATH, "textarea", binaryForTarget, runDir, textareaPack.packPath]
          : [process.execPath, TYPING_DRIVER_PATH, "excalidraw", binaryForTarget, runDir];

      let rec;
      try {
        const { summary, timelinePath } = await driverRunner(cmd, {
          runDir,
          runtimeKind: artifact.runtimeKind,
          hz: typingHz,
          timeoutMs,
          headless: false,
          requireCpuWeight10000: true,
        });
        const unsupportedReason = classifyControlSupportError((summary.invalidReasons ?? []).join("\n"));
        if (unsupportedReason) unsupportedRoles.set(step.role, unsupportedReason);
        const timeline = timelinePath && fs.existsSync(timelinePath)
          ? JSON.parse(fs.readFileSync(timelinePath, "utf8")) : null;
        const gpuUploads = checkDriverUploads(typingUploads(timeline, summary.count), summary.gpuUploads);
        if (!gpuUploads.explicitCountersAvailable) {
          missingEvidence.push(`${target} ${step.role} run ${step.pair}: ${gpuUploads.reason}`);
        }
        const p99Ms = round(percentileNearestRank(summary.latenciesMs ?? [], 0.99), 1);
        rec = {
          executionIndex: executionLog.length + 1,
          target,
          pair: step.pair,
          slot: step.slot,
          role: step.role,
          ...summary,
          timelinePath,
          gpuUploads,
          p99Ms,
          unsupportedControl: Boolean(unsupportedReason),
          unsupportedReason,
          launchAssertionPassed: true,
          launchAssertionErrors: [],
        };
      } catch (err) {
        const msg = String(err?.message ?? err);
        const unsupportedReason = classifyControlSupportError(msg);
        if (unsupportedReason) unsupportedRoles.set(step.role, unsupportedReason);
        rec = {
          executionIndex: executionLog.length + 1,
          target,
          pair: step.pair,
          slot: step.slot,
          role: step.role,
          valid: false,
          unsupportedControl: Boolean(unsupportedReason),
          unsupportedReason,
          invalidReasons: [unsupportedReason ?? msg.split("\n")[0]],
          latenciesMs: [],
          p50Ms: null,
          p95Ms: null,
          p99Ms: null,
          launchAssertionPassed: true,
          launchAssertionErrors: [],
        };
      }
      executionLog.push(rec);
      byRole[step.role][target].push(rec);
    }
  }

  for (const [role, reason] of unsupportedRoles.entries()) {
    missingEvidence.push(`${role} (${artifacts[role].engineId}): ${reason}`);
  }

  const summarizeSide = (roleMap) => {
    const targets = {};
    const allReasons = [];
    for (const target of TYPING_TARGETS) {
      const targetRuns = roleMap[target] ?? [];
      if (targetRuns.length === 0) continue;
      const validRuns = targetRuns.filter((r) => r.valid);
      const pooled = validRuns.flatMap((r) => r.latenciesMs ?? []);
      const valid = targetRuns.every((r) => r.valid);
      const stats = latencyStats(pooled);
      const p99Ms = round(percentileNearestRank(pooled, 0.99), 1);
      const dist = summarizeDistribution(pooled, { digits: 3 });
      const reasons = targetRuns.flatMap((r) =>
        r.valid || r.unsupportedControl ? [] : r.invalidReasons.map((reason) => `${target} run ${r.pair}: ${reason}`),
      );
      allReasons.push(...reasons);
      const stageP95 = (stageName) =>
        round(median(validRuns.map((r) => r.stages?.[stageName]?.p95Ms)), 1);
      targets[target] = {
        runs: targetRuns.length,
        gpuUploads: poolUploads(targetRuns),
        validRuns: validRuns.length,
        valid,
        unsupportedControl: targetRuns.some((r) => r.unsupportedControl),
        invalidReasons: reasons,
        ...stats,
        p99Ms,
        stageP95MediansMs: {
          queue: stageP95("queue"),
          commit: stageP95("commit"),
          present: stageP95("present"),
        },
        distribution: dist,
        perRunP95Ms: targetRuns.map((r) => r.valid ? r.p95Ms : null),
      };
    }
    const targetList = Object.values(targets);
    return {
      valid: targetList.length > 0 && targetList.every((t) => t.valid),
      validRuns: targetList.reduce((sum, t) => sum + (t.validRuns ?? 0), 0),
      unsupportedControl: targetList.some((t) => t.unsupportedControl),
      invalidReasons: allReasons,
      launchAssertionErrors: [],
      adapter: executionLog.find((r) => r.adapter)?.adapter ?? null,
      targets,
    };
  };

  const baseline = summarizeSide(byRole.baseline);
  const candidate = isPaired ? summarizeSide(byRole.candidate) : null;

  const noise = {};
  const pairedTargets = {};
  for (const target of TYPING_TARGETS) {
    if (baseline.targets[target]) {
      noise[target] = {
        baseline: evaluateNoise(baseline.targets[target].distribution, "typing"),
        ...(isPaired && candidate.targets[target]
          ? { candidate: evaluateNoise(candidate.targets[target].distribution, "typing") }
          : {}),
      };
    }
    if (isPaired && baseline.targets[target] && candidate.targets[target]) {
      pairedTargets[target] = {
        p95Ms: comparePaired(
          byRole.baseline[target].map((r) => (r.valid ? r.p95Ms : null)),
          byRole.candidate[target].map((r) => (r.valid ? r.p95Ms : null)),
          { seed: seed + 40, digits: 2, higherIsBetter: false },
        ),
        p50Ms: comparePaired(
          byRole.baseline[target].map((r) => (r.valid ? r.p50Ms : null)),
          byRole.candidate[target].map((r) => (r.valid ? r.p50Ms : null)),
          { seed: seed + 41, digits: 2, higherIsBetter: false },
        ),
      };
    }
  }

  const anyValid = baseline.validRuns > 0 || (candidate?.validRuns ?? 0) > 0;
  const status =
    unsupportedRoles.size > 0 && !anyValid
      ? "missing-evidence"
      : unsupportedRoles.size > 0 || (anyValid && (!baseline.valid || (candidate && !candidate.valid)))
        ? "partial"
        : "measured";

  return {
    status,
    runs,
    typingHz,
    order: isPaired ? order : "single",
    baseline,
    candidate,
    paired: isPaired ? { targets: pairedTargets } : null,
    noise,
    missingEvidence,
    raw: { executionLog, byRole },
  };
}
