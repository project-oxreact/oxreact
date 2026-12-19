// SPDX-License-Identifier: MIT
// Runtime discovery, identity/digest verification, variant policy enforcement,
// and safe subprocess execution for the M3/M8 compatibility matrix runner.

import { AsyncLocalStorage } from "node:async_hooks";
import { execFileSync, spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { findChromiumPath } from "../chromium-path.mjs";
import { findLavapipeIcd } from "../lavapipe.mjs";
import { spawnPlan } from "../with-timeout.mjs";
import { sha256File } from "./matrix-pack.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
export const REPO_ROOT = path.resolve(__dirname, "../..");

export const COMPACT_ABI_MARKER_PREFIX = "OXREACT_COMPACT_ABI_V1:";
export const COMPACT_DEV_MARKER = "OXREACT-COMPACT-QUICKJS-NG-0001!";
export const COMPACT_SEALED_MARKER = "OXREACT-COMPACT-QUICKJS-NG-0001-";
export const V8_BINARY_MARKERS = Object.freeze([
  "v8::Isolate",
  "v8::internal::",
  "V8_Fatal",
  "v8__Isolate__",
]);

/**
 * Variant contracts from oxreact-aot.md (Validation / Measurement plan).
 * Variant A is the V8 reference; B-F are compact QuickJS-ng variants.
 */
export const VARIANTS = Object.freeze({
  A: {
    id: "A",
    runtimeKind: "v8",
    expectedEngine: "v8",
    bytecodeMode: "forbidden",
    description: "Current V8 reference distribution",
  },
  B: {
    id: "B",
    runtimeKind: "compact",
    expectedEngine: "quickjs-ng",
    bytecodeMode: "forbidden",
    description: "Compact engine, full host, source execution",
  },
  C: {
    id: "C",
    runtimeKind: "compact",
    expectedEngine: "quickjs-ng",
    bytecodeMode: "required",
    description: "Compact engine with precompiled bytecode",
  },
  D: {
    id: "D",
    runtimeKind: "compact",
    expectedEngine: "quickjs-ng",
    bytecodeMode: "required",
    description: "Compact engine with bytecode and capability selection",
  },
  E: {
    id: "E",
    runtimeKind: "compact",
    expectedEngine: "quickjs-ng",
    bytecodeMode: "required",
    description: "Compact engine with bytecode, capability selection, and precalculation",
  },
  F: {
    id: "F",
    runtimeKind: "compact",
    expectedEngine: "quickjs-ng",
    bytecodeMode: "required",
    description: "Compact engine with bytecode, capability selection, precalculation, and UIIR",
  },
});

export function exeSuffix(platform = process.platform) {
  return platform === "win32" ? ".exe" : "";
}

/**
 * Resolves a binary path, automatically checking `<path>.exe` on Windows when
 * callers omit the suffix.
 */
export function resolveExecutablePath(binaryPath, platform = process.platform) {
  const resolved = path.resolve(binaryPath);
  if (platform === "win32" && !fs.existsSync(resolved) && !resolved.toLowerCase().endsWith(".exe")) {
    const withExe = `${resolved}.exe`;
    if (fs.existsSync(withExe)) return withExe;
  }
  return resolved;
}

export function expectedRustArch(arch = process.arch) {
  if (arch === "x64") return "x86_64";
  if (arch === "arm64") return "aarch64";
  return arch;
}

export function expectedRustOs(platform = process.platform) {
  if (platform === "darwin") return "macos";
  if (platform === "win32") return "windows";
  return platform;
}

// V8 uses a Unix socket or Windows named pipe. Only Linux compact also
// supports a socket. Its headless stdio transport can be tested on any OS.
export function resolveControlTransport({ runtimeKind, protocols, platform = process.platform, env = process.env }) {
  const stdioOnly = protocols?.testControlStdio && !protocols.testControlSocket;
  return runtimeKind === "compact" && (platform !== "linux" || env.OXREACT_CONTROL_STDIO === "1" || stdioOnly)
    ? "stdio" : "socket";
}

// Scope cancellation and progress to one matrix, including nested probes and
// parallel shards. Direct lane tests can still use runCommand independently.
const commands = new AsyncLocalStorage();
export function withMatrixCommands(context, run) {
  return commands.run(context, run);
}

function killTree(child) {
  if (!child.pid) return;
  if (process.platform === "win32") {
    const result = spawnSync("taskkill", ["/pid", String(child.pid), "/T", "/F"], {
      stdio: "ignore", windowsHide: true, timeout: 5_000,
    });
    if (result.status !== 0) child.kill("SIGKILL");
  } else {
    try {
      process.kill(-child.pid, "SIGKILL");
    } catch {
      child.kill("SIGKILL");
    }
  }
}

/** Bound both the child lifetime and pipe drain after exit (inherited handles). */
export function runCommand(command, args = [], {
  cwd = REPO_ROOT, env = process.env, timeoutMs = 120_000, maxBuffer = 32 * 1024 * 1024,
  label, idleMs, signal = commands.getStore()?.signal,
} = {}) {
  return new Promise((resolve) => {
    signal?.throwIfAborted();
    const started = performance.now();
    const plan = spawnPlan(command, args);
    const child = spawn(plan.command, plan.args, {
      cwd, env, stdio: ["ignore", "pipe", "pipe"],
      detached: process.platform !== "win32", windowsHide: true, ...plan.options,
    });
    const progress = commands.getStore()?.progress;
    const step = { label: label ?? [path.basename(command), ...args.slice(0, 2)].join(" "),
      pid: child.pid, timeoutMs, idleMs };
    let stdout = "";
    let stderr = "";
    let timedOut = false;
    let error = null;
    let drain;
    let idle;

    // Long cold Cargo builds and GPU workers may be silent for minutes.
    const heartbeat = label && progress && setInterval(() => {
      progress({ ...step, elapsedMs: Math.round(performance.now() - started),
        tail: (stderr || stdout).trim().slice(-250).split("\n").at(-1) });
    }, 60_000);
    function finish(code, exitSignal) {
      clearInterval(heartbeat);
      clearTimeout(deadline);
      clearTimeout(idle);
      clearTimeout(drain);
      signal?.removeEventListener("abort", abort);
      const durationMs = Math.round((performance.now() - started) * 100) / 100;
      if (label || error) {
        progress?.({ ...step, durationMs, code, signal: exitSignal, error, timedOut,
          ...(error || code !== 0 ? { tail: (stderr || stdout).trim().slice(-800) } : {}) });
      }
      resolve({ command, args, code: error ? null : code, signal: exitSignal, timedOut, error, stdout, stderr, durationMs });
    }

    function stop(reason) {
      if (error) return;
      error = reason;
      timedOut = !signal?.aborted || signal.reason?.name === "TimeoutError";
      killTree(child);
      // Even a detached grandchild must not keep this worker's pipes open.
      child.stdout.destroy();
      child.stderr.destroy();
    }
    const abort = () => stop(signal.reason?.message ?? "aborted");
    const deadline = setTimeout(() => stop(`timeout after ${timeoutMs}ms`), timeoutMs);
    if (idleMs) idle = setTimeout(() => stop(`no case progress for ${idleMs}ms`), idleMs);
    signal?.addEventListener("abort", abort, { once: true });
    child.stdout.setEncoding("utf8").on("data", (chunk) => { stdout = (stdout + chunk).slice(-maxBuffer); });
    child.stderr.setEncoding("utf8").on("data", (chunk) => {
      stderr = (stderr + chunk).slice(-maxBuffer);
      if (idle && chunk.includes("[case]")) idle.refresh();
    });
    child.on("error", (err) => { error ??= err.message; });
    child.once("exit", () => {
      drain = setTimeout(() => stop("worker exited with open output pipes"), 1_500);
    });
    child.once("close", finish);
    if (label) progress?.(step);
  });
}

/**
 * Scans a binary file in streaming chunks for ASCII byte markers without loading
 * huge debug binaries completely into heap memory.
 */
export function scanBinaryMarkers(filePath, markers) {
  const needles = markers.map((m) => ({ text: m, buf: Buffer.from(m, "utf8") }));
  const maxNeedleLen = Math.max(1, ...needles.map((n) => n.buf.length));
  const found = new Map();
  let abiMarkerFull = null;

  const fd = fs.openSync(filePath, "r");
  try {
    const chunkSize = 4 * 1024 * 1024;
    const buf = Buffer.allocUnsafe(chunkSize + maxNeedleLen + 256);
    let carryLen = 0;
    while (true) {
      const bytesRead = fs.readSync(fd, buf, carryLen, chunkSize, null);
      if (bytesRead === 0) break;
      const total = carryLen + bytesRead;
      const view = buf.subarray(0, total);
      for (const needle of needles) {
        if (found.has(needle.text)) continue;
        const idx = view.indexOf(needle.buf);
        if (idx !== -1) {
          found.set(needle.text, true);
          if (needle.text === COMPACT_ABI_MARKER_PREFIX && abiMarkerFull === null) {
            let end = idx + needle.buf.length;
            while (end < view.length && view[end] >= 0x20 && view[end] <= 0x7e && end - idx < 256) {
              end++;
            }
            abiMarkerFull = view.subarray(idx, end).toString("ascii");
          }
        }
      }
      if (bytesRead < chunkSize) break;
      const keep = Math.min(total, maxNeedleLen + 256);
      buf.copy(buf, 0, total - keep, total);
      carryLen = keep;
    }
  } finally {
    fs.closeSync(fd);
  }

  return {
    matched: [...found.keys()],
    compactAbiMarker: abiMarkerFull,
  };
}

/**
 * Resolves the default `oxreact` CLI binary, preferring OXREACT_BIN, target/dist/oxreact,
 * target/debug/oxreact, or target/aot/oxreact-reference.
 */
export function resolveDefaultOxreactBin(repoRoot = REPO_ROOT) {
  const sfx = exeSuffix();
  const candidates = [
    process.env.OXREACT_BIN,
    path.join(repoRoot, `target/dist/oxreact${sfx}`),
    path.join(repoRoot, `target/debug/oxreact${sfx}`),
    path.join(repoRoot, `target/aot/oxreact-reference${sfx}`),
  ].filter(Boolean);
  for (const candidate of candidates) {
    const resolved = resolveExecutablePath(candidate);
    if (fs.existsSync(resolved)) return resolved;
  }
  return path.join(repoRoot, `target/debug/oxreact${sfx}`);
}

/**
 * Resolves the default runtime binary for the requested runtimeKind (`v8` or `compact`).
 * Never falls back from `compact` to `v8` or from `v8` to `compact`.
 */
export function resolveDefaultRuntimeBin(runtimeKind = "v8", repoRoot = REPO_ROOT) {
  const sfx = exeSuffix();
  if (runtimeKind === "compact") {
    const candidates = [
      process.env.OXREACT_COMPACT_BIN,
      path.join(repoRoot, `target/dist/oxreact-compact${sfx}`),
      path.join(repoRoot, `target/aot/catalog/oxreact-compact${sfx}`),
      path.join(repoRoot, `target/debug/oxreact-compact${sfx}`),
    ].filter(Boolean);
    for (const candidate of candidates) {
      const resolved = resolveExecutablePath(candidate);
      if (fs.existsSync(resolved)) return resolved;
    }
    return path.join(repoRoot, `target/dist/oxreact-compact${sfx}`);
  }
  if (runtimeKind === "v8") {
    const candidates = [
      process.env.OXREACT_RUNTIME_BIN,
      path.join(repoRoot, `target/dist/oxreact-runtime${sfx}`),
      path.join(repoRoot, `target/aot/v8-reference${sfx}`),
      path.join(repoRoot, `target/debug/oxreact-runtime${sfx}`),
    ].filter(Boolean);
    for (const candidate of candidates) {
      const resolved = resolveExecutablePath(candidate);
      if (fs.existsSync(resolved)) return resolved;
    }
    return path.join(repoRoot, `target/dist/oxreact-runtime${sfx}`);
  }
  throw new Error(`Unknown runtimeKind ${JSON.stringify(runtimeKind)}; expected "v8" or "compact"`);
}

/**
 * Invokes an executable (or node script mock in tests) safely with timeout.
 */
async function probeExecutable(binaryPath, args, timeoutMs = 10_000) {
  if (binaryPath.endsWith(".mjs") || binaryPath.endsWith(".js")) {
    return runCommand(process.execPath, [binaryPath, ...args], { timeoutMs });
  }
  return runCommand(binaryPath, args, { timeoutMs });
}

/**
 * Inspects a runtime binary (without running any app payload):
 * - existence, size, SHA-256 digest
 * - static markers (OXREACT_COMPACT_ABI_V1, V8 markers)
 * - `--aot-descriptor` JSON probe (compact runtime)
 * - `--version` & `--help` probes (V8 oxreact-runtime / protocol support)
 */
export async function inspectRuntimeBinary(binaryPath, { timeoutMs = 10_000 } = {}) {
  const resolved = resolveExecutablePath(binaryPath);
  const exists = fs.existsSync(resolved);
  if (!exists) {
    return {
      path: resolved,
      exists: false,
      sizeBytes: null,
      sha256: null,
      detectedKind: "missing",
      detectedEngine: null,
      engineVersion: null,
      versionOutput: null,
      descriptor: null,
      descriptorError: null,
      compactAbiMarker: null,
      v8Markers: [],
      protocols: {
        testControl: false,
        testControlStdio: false,
        testControlSocket: false,
        compactHeadless: false,
        aotDescriptor: false,
      },
    };
  }
  const stat = fs.statSync(resolved);
  if (!stat.isFile()) {
    return {
      path: resolved,
      exists: false,
      sizeBytes: null,
      sha256: null,
      detectedKind: "not-a-file",
      detectedEngine: null,
      engineVersion: null,
      versionOutput: null,
      descriptor: null,
      descriptorError: `Path is not a regular file: ${resolved}`,
      compactAbiMarker: null,
      v8Markers: [],
      protocols: {
        testControl: false,
        testControlStdio: false,
        testControlSocket: false,
        compactHeadless: false,
        aotDescriptor: false,
      },
    };
  }

  const sha256 = sha256File(resolved);
  const descProbe = await probeExecutable(resolved, ["--aot-descriptor"], timeoutMs);
  let descriptor = null;
  let descriptorError = null;
  if (descProbe.code === 0 && !descProbe.timedOut && descProbe.stdout.trim()) {
    try {
      const parsed = JSON.parse(descProbe.stdout.trim());
      if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
        descriptor = parsed;
      } else {
        descriptorError = "--aot-descriptor output was not a JSON object";
      }
    } catch (err) {
      descriptorError = `--aot-descriptor returned invalid JSON: ${err.message}`;
    }
  } else {
    descriptorError = (descProbe.stderr || descProbe.stdout || descProbe.error || `exit ${descProbe.code}`).trim().slice(0, 300);
  }

  const expectedExactAbi =
    descriptor && typeof descriptor.engineBuild === "string"
      ? `${COMPACT_ABI_MARKER_PREFIX}${descriptor.engineBuild}`
      : null;
  const scanList = [
    ...(expectedExactAbi ? [expectedExactAbi] : []),
    COMPACT_ABI_MARKER_PREFIX,
    COMPACT_DEV_MARKER,
    COMPACT_SEALED_MARKER,
    ...V8_BINARY_MARKERS,
  ];
  const scan = scanBinaryMarkers(resolved, scanList);
  const v8Markers = scan.matched.filter((m) => V8_BINARY_MARKERS.includes(m));
  const compactDevMarker = scan.matched.includes(COMPACT_DEV_MARKER);
  const compactSealedMarker = scan.matched.includes(COMPACT_SEALED_MARKER);
  const compactAbiMarker = expectedExactAbi && scan.matched.includes(expectedExactAbi)
    ? expectedExactAbi
    : scan.compactAbiMarker;

  const versionProbe = await probeExecutable(resolved, ["--version"], timeoutMs);
  const versionOutput =
    versionProbe.code === 0 && !versionProbe.timedOut ? versionProbe.stdout.trim().split("\n")[0] || null : null;

  const helpProbe = await probeExecutable(resolved, ["--help"], timeoutMs);
  const helpText = `${helpProbe.stdout}\n${helpProbe.stderr}`;
  const hasTestControl = helpText.includes("--test-control");
  const hasTestControlStdio = /--test-control\s+-(?:\s|\]|$)/.test(helpText);
  const hasTestControlSocket =
    /--test-control\s+(?:SOCKET|<socket>|PATH)/i.test(helpText) ||
    (hasTestControl && !hasTestControlStdio);
  const hasCompactHeadless = helpText.includes("--aot-descriptor") || helpText.includes("--trace");

  let detectedKind = "unknown";
  let detectedEngine = null;
  let engineVersion = null;

  if (descriptor && descriptor.runtime === "compact") {
    detectedKind = "compact";
    detectedEngine = descriptor.engine ?? "unknown";
    engineVersion = descriptor.engineBuild ?? descriptor.engine ?? null;
  } else if (descriptor && descriptor.engine) {
    detectedKind = descriptor.runtime ?? (descriptor.engine === "v8" ? "v8" : "unknown");
    detectedEngine = descriptor.engine;
    engineVersion = descriptor.engineBuild ?? descriptor.engine;
  } else if (compactAbiMarker) {
    detectedKind = "compact";
    detectedEngine = "quickjs-ng";
    engineVersion = compactAbiMarker.slice(COMPACT_ABI_MARKER_PREFIX.length);
  } else if (
    (versionOutput && versionOutput.startsWith("oxreact-runtime")) ||
    (hasTestControl && !hasCompactHeadless) ||
    v8Markers.length > 0
  ) {
    detectedKind = "v8";
    detectedEngine = "v8";
    engineVersion = versionOutput ? `${versionOutput} (v8)` : "v8";
  }

  return {
    path: resolved,
    exists: true,
    sizeBytes: stat.size,
    sha256,
    detectedKind,
    detectedEngine,
    engineVersion,
    versionOutput,
    descriptor,
    descriptorError: descriptor ? null : descriptorError,
    compactAbiMarker,
    compactBuildMode: compactDevMarker ? "developer-tools" : compactSealedMarker ? "sealed" : null,
    v8Markers,
    protocols: {
      testControl: hasTestControl,
      testControlStdio: hasTestControlStdio,
      testControlSocket: hasTestControlSocket,
      compactHeadless: hasCompactHeadless || Boolean(descriptor && descriptor.runtime === "compact"),
      aotDescriptor: Boolean(descriptor),
    },
  };
}

/**
 * Inspects the `oxreact` CLI binary (digest, version, compact support).
 */
export async function inspectOxreactCli(oxreactBin, { timeoutMs = 10_000 } = {}) {
  const resolved = resolveExecutablePath(oxreactBin);
  if (!fs.existsSync(resolved) || !fs.statSync(resolved).isFile()) {
    return {
      path: resolved,
      exists: false,
      sizeBytes: null,
      sha256: null,
      version: null,
      supportsAnalyze: false,
      supportsCompactBuild: false,
    };
  }
  const sha256 = sha256File(resolved);
  const sizeBytes = fs.statSync(resolved).size;
  const ver = await probeExecutable(resolved, ["--version"], timeoutMs);
  const help = await probeExecutable(resolved, ["--help"], timeoutMs);
  const buildHelp = await probeExecutable(resolved, ["build", "--help"], timeoutMs);
  const helpText = `${help.stdout}\n${help.stderr}`;
  const buildHelpText = `${buildHelp.stdout}\n${buildHelp.stderr}`;
  return {
    path: resolved,
    exists: true,
    sizeBytes,
    sha256,
    version: ver.code === 0 ? ver.stdout.trim().split("\n")[0] || null : null,
    supportsAnalyze: helpText.includes("analyze"),
    supportsCompactBuild: buildHelpText.includes("--compact-source") || buildHelpText.includes("--strict-aot"),
  };
}

/**
 * Verifies that a selected runtime strictly satisfies the requested runtimeKind,
 * variant, engine, architecture/OS, and optional expected SHA-256 digest.
 * Fails closed on any substitution or mismatch (never silently accepts V8 for compact).
 */
export function verifySelectedRuntime(
  inspection,
  {
    runtimeKind = "v8",
    variant = runtimeKind === "compact" ? "C" : "A",
    expectedEngine = null,
    expectedRuntimeSha256 = null,
    requireAbiMarker = true,
    platform = process.platform,
    env = process.env,
    hostArch = expectedRustArch(),
    hostOs = expectedRustOs(),
  } = {},
) {
  const errors = [];
  const checks = [];
  const variantSpec = VARIANTS[variant] ?? null;

  if (!variantSpec) {
    errors.push(`Unknown variant ${JSON.stringify(variant)}; expected one of ${Object.keys(VARIANTS).join(", ")}`);
  } else if (variantSpec.runtimeKind !== runtimeKind) {
    errors.push(
      `Variant ${variant} requires runtimeKind="${variantSpec.runtimeKind}", but runtimeKind="${runtimeKind}" was requested`,
    );
  }

  const targetEngine = expectedEngine ?? variantSpec?.expectedEngine ?? (runtimeKind === "compact" ? "quickjs-ng" : "v8");

  if (!inspection || !inspection.exists) {
    errors.push(`Selected runtime binary does not exist: ${inspection?.path ?? "(none)"}`);
    checks.push({ name: "runtime-exists", pass: false, detail: inspection?.path ?? null });
    return { valid: false, runtimeKind, variant, expectedEngine: targetEngine, checks, errors };
  }
  checks.push({ name: "runtime-exists", pass: true, detail: inspection.path });

  if (expectedRuntimeSha256) {
    const normalizedExpected = expectedRuntimeSha256.trim().toLowerCase();
    const match = inspection.sha256 === normalizedExpected;
    checks.push({
      name: "runtime-sha256",
      pass: match,
      expected: normalizedExpected,
      actual: inspection.sha256,
    });
    if (!match) {
      errors.push(
        `Selected runtime SHA-256 mismatch: expected ${normalizedExpected}, got ${inspection.sha256}`,
      );
    }
  }

  if (runtimeKind === "compact") {
    const hasDescriptor = Boolean(inspection.descriptor);
    checks.push({
      name: "compact-aot-descriptor",
      pass: hasDescriptor,
      detail: hasDescriptor ? inspection.descriptor.engineBuild ?? inspection.descriptor.engine : inspection.descriptorError,
    });
    if (!hasDescriptor) {
      errors.push(
        `Compact runtime verification failed: --aot-descriptor did not return valid JSON (${inspection.descriptorError ?? "unsupported"}); refusing potential V8 or non-compact substitution`,
      );
    } else {
      const d = inspection.descriptor;
      if (d.schema !== 1) {
        errors.push(`Unsupported compact descriptor schema: expected 1, got ${JSON.stringify(d.schema)}`);
      }
      if (d.runtime !== "compact") {
        errors.push(`Wrong runtime in --aot-descriptor: expected "compact", got ${JSON.stringify(d.runtime)}`);
      }
      if (d.engine !== targetEngine) {
        errors.push(`Wrong engine in --aot-descriptor: expected ${JSON.stringify(targetEngine)}, got ${JSON.stringify(d.engine)}`);
      }
      if (d.arch && d.arch !== hostArch) {
        errors.push(`Wrong architecture in --aot-descriptor: expected ${hostArch}, got ${d.arch}`);
      }
      if (d.os && d.os !== hostOs) {
        errors.push(`Wrong OS in --aot-descriptor: expected ${hostOs}, got ${d.os}`);
      }
      checks.push({
        name: "compact-descriptor-fields",
        pass: d.schema === 1 && d.runtime === "compact" && d.engine === targetEngine && (!d.arch || d.arch === hostArch) && (!d.os || d.os === hostOs),
        detail: { schema: d.schema, runtime: d.runtime, engine: d.engine, arch: d.arch, os: d.os },
      });
    }

    const noV8Markers = inspection.v8Markers.length === 0;
    checks.push({
      name: "compact-no-v8-markers",
      pass: noV8Markers,
      detail: noV8Markers ? "clean" : inspection.v8Markers,
    });
    if (!noV8Markers) {
      errors.push(`Compact runtime binary contains V8 symbols/markers (${inspection.v8Markers.join(", ")}); refusing V8 binary`);
    }

    if (requireAbiMarker) {
      const hasAbi = Boolean(inspection.compactAbiMarker);
      checks.push({
        name: "compact-abi-marker",
        pass: hasAbi,
        detail: inspection.compactAbiMarker ?? "missing",
      });
      if (!hasAbi) {
        errors.push(`Compact runtime binary is missing ${COMPACT_ABI_MARKER_PREFIX} ABI marker`);
      }
    }
  } else if (runtimeKind === "v8") {
    const isNotCompact = inspection.detectedKind !== "compact" && !inspection.compactAbiMarker && !(inspection.descriptor?.runtime === "compact");
    checks.push({
      name: "v8-not-compact",
      pass: isNotCompact,
      detail: isNotCompact ? "ok" : `detectedKind=${inspection.detectedKind}`,
    });
    if (!isNotCompact) {
      errors.push(
        `Wrong runtime supplied for V8 reference lane: binary identifies as compact (${inspection.descriptor?.engine ?? inspection.compactAbiMarker ?? inspection.detectedKind})`,
      );
    }

    const isV8 = inspection.detectedKind === "v8" && inspection.detectedEngine === targetEngine;
    checks.push({
      name: "v8-identity",
      pass: isV8,
      detail: { detectedKind: inspection.detectedKind, detectedEngine: inspection.detectedEngine, versionOutput: inspection.versionOutput },
    });
    if (!isV8) {
      errors.push(
        `Selected binary did not verify as V8 reference runtime (detectedKind=${inspection.detectedKind}, detectedEngine=${inspection.detectedEngine})`,
      );
    }
  }

  const controlTransport = resolveControlTransport({ runtimeKind, protocols: inspection.protocols, platform, env });
  if (controlTransport === "stdio" && inspection.protocols?.testControl && !inspection.protocols.testControlStdio) {
    errors.push("Selected compact runtime does not advertise --headless --test-control - required for stdio");
  }

  return {
    valid: errors.length === 0,
    runtimeKind,
    variant,
    controlTransport,
    expectedEngine: targetEngine,
    detectedKind: inspection.detectedKind,
    detectedEngine: inspection.detectedEngine,
    engineVersion: inspection.engineVersion,
    sha256: inspection.sha256,
    sizeBytes: inspection.sizeBytes,
    descriptor: inspection.descriptor,
    protocols: inspection.protocols,
    checks,
    errors,
  };
}

/**
 * Collects pinned environment metadata (git HEAD, Excalidraw submodule status,
 * Chromium version, Node version, OS/arch, GPU adapter & Lavapipe ICD).
 */
export async function collectEnvironmentMetadata({ repoRoot = REPO_ROOT, gpuAdapter = "auto", lavapipe = false } = {}) {
  const safeGit = (args) => {
    try {
      return execFileSync("git", args, { cwd: repoRoot, encoding: "utf8", timeout: 10_000 }).trim();
    } catch {
      return null;
    }
  };
  let chromiumPath = null;
  let chromiumVersion = null;
  try {
    chromiumPath = findChromiumPath();
    const res = await runCommand(chromiumPath, ["--headless", "--version"], { timeoutMs: 10_000 });
    if (res.code === 0) chromiumVersion = res.stdout.trim();
  } catch {
    // Optional if Chromium is unavailable in a minimal test environment.
  }
  const lavapipeIcd = findLavapipeIcd();
  const effectiveAdapter = lavapipe ? "software" : gpuAdapter;
  const vkIcd = lavapipe ? lavapipeIcd : process.env.VK_ICD_FILENAMES ?? null;

  const excalidrawDir = path.join(repoRoot, "vendor/excalidraw");
  let excalidrawCommit = null;
  let excalidrawClean = null;
  if (fs.existsSync(path.join(excalidrawDir, ".git"))) {
    excalidrawCommit = safeGit(["-C", excalidrawDir, "rev-parse", "HEAD"]);
    const status = safeGit(["-C", excalidrawDir, "status", "--porcelain"]);
    excalidrawClean = status !== null ? status === "" : null;
  }

  return {
    repoCommit: safeGit(["rev-parse", "HEAD"]),
    repoBranch: safeGit(["rev-parse", "--abbrev-ref", "HEAD"]),
    platform: process.platform,
    arch: process.arch,
    rustTarget: `${expectedRustArch()}-${expectedRustOs()}`,
    nodeVersion: process.version,
    osRelease: os.release(),
    chromium: {
      path: chromiumPath,
      version: chromiumVersion,
    },
    gpu: {
      adapter: effectiveAdapter,
      lavapipe,
      lavapipeIcd,
      vkIcd,
    },
    excalidrawSubmodule: {
      commit: excalidrawCommit,
      expectedCommit: "a2ec2889babf7d2295469c6d90ebe77fae57df84",
      clean: excalidrawClean,
    },
  };
}

/**
 * Builds child environment variables for subprocess harness invocations,
 * strictly pinning OXREACT_BIN, OXREACT_RUNTIME_BIN / OXREACT_COMPACT_BIN,
 * OXREACT_AOT_DIR (outside app/vendor trees), GPU adapter, and Lavapipe ICD
 * without leaking V8 binary into compact runs.
 */
export function buildHarnessEnv({
  oxreactBin,
  runtimeBin,
  runtimeKind,
  gpuAdapter,
  lavapipe,
  aotDir = null,
  directRuntime = false,
  controlTransport,
  platform = process.platform,
  extra = {},
}) {
  const env = { ...process.env, ...extra };
  delete env.OXREACT_COMPACT_CATALOG;
  const effectiveTransport = controlTransport ?? resolveControlTransport({ runtimeKind, platform, env });
  if (effectiveTransport === "stdio" && runtimeKind === "compact") {
    env.OXREACT_CONTROL_STDIO = "1";
  } else {
    delete env.OXREACT_CONTROL_STDIO;
  }
  if (oxreactBin) env.OXREACT_BIN = resolveExecutablePath(oxreactBin, platform);
  if (aotDir) {
    const resolvedAotDir = path.resolve(aotDir);
    fs.mkdirSync(resolvedAotDir, { recursive: true });
    env.OXREACT_AOT_DIR = resolvedAotDir;
  }
  if (runtimeKind === "compact") {
    delete env.OXREACT_RUNTIME_BIN;
    if (runtimeBin) env.OXREACT_COMPACT_BIN = resolveExecutablePath(runtimeBin, platform);
    // Native WPT and frame tests launch source packs directly. Omitting
    // OXREACT_RUNTIME_BIN here would select their debug V8 default.
    if (directRuntime) {
      if (!runtimeBin) throw new Error("direct compact launch requires an explicit runtime");
      env.OXREACT_RUNTIME_BIN = resolveExecutablePath(runtimeBin, platform);
    }
  } else {
    delete env.OXREACT_COMPACT_BIN;
    if (runtimeBin) env.OXREACT_RUNTIME_BIN = resolveExecutablePath(runtimeBin, platform);
  }
  if (lavapipe) {
    const icd = findLavapipeIcd();
    if (icd) {
      env.VK_ICD_FILENAMES = icd;
      env.VK_DRIVER_FILES = icd;
    }
    env.OXREACT_GPU_ADAPTER = "software";
  } else if (gpuAdapter) {
    env.OXREACT_GPU_ADAPTER = gpuAdapter;
  }
  return env;
}
