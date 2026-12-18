// SPDX-License-Identifier: MIT
// Fixture build/pack pipeline and cross-engine trace runners for:
//   - Pinned Chromium (via ChromiumDriver + scripts/chromium-path.mjs)
//   - V8 Reference (via oxreact-runtime --headless --test-control / OxreactDriver)
//   - Compact Runtime (via configurable oxreact-compact --headless --trace)

import { execFileSync, spawn } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { performance } from "node:perf_hooks";
import { fileURLToPath } from "node:url";

import { chromiumVersion, findChromiumPath, pinnedChromium } from "../../../../scripts/chromium-path.mjs";
import { ChromiumDriver } from "../../../compat/src/chromium-driver.mjs";
import { OxreactDriver } from "../../../compat/src/oxreact-driver.mjs";
import { FIXTURE_SPECS } from "./fixtures.mjs";
import {
  validateCompactDescriptor,
  validateCompactTraceOutput,
  validateTraceSteps,
} from "./schema.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
export const REPO_ROOT = path.resolve(__dirname, "../../../..");

const EXE_SUFFIX = process.platform === "win32" ? ".exe" : "";

export function sha256File(filePath) {
  const hash = crypto.createHash("sha256");
  hash.update(fs.readFileSync(filePath));
  return hash.digest("hex");
}

export function inspectBinary(filePath, { required = true } = {}) {
  if (!filePath) {
    if (required) throw new Error("Binary path is required");
    return null;
  }
  const resolved = path.resolve(filePath);
  if (!fs.existsSync(resolved)) {
    if (required) throw new Error(`Binary not found: ${resolved}`);
    return null;
  }
  const stat = fs.statSync(resolved);
  if (!stat.isFile()) {
    if (required) throw new Error(`Binary path is not a regular file: ${resolved}`);
    return null;
  }
  return {
    path: resolved,
    bytes: stat.size,
    sha256: sha256File(resolved),
    executable: process.platform === "win32" ? true : (stat.mode & 0o111) !== 0,
  };
}

export function resolveDefaultBinary(envKey, candidates) {
  if (process.env[envKey]) return path.resolve(process.env[envKey]);
  for (const rel of candidates) {
    const abs = path.join(REPO_ROOT, rel);
    if (fs.existsSync(abs)) return abs;
  }
  return path.join(REPO_ROOT, candidates[0]);
}

export function defaultOxreactBin() {
  return resolveDefaultBinary("OXREACT_BIN", [
    `target/dist/oxreact${EXE_SUFFIX}`,
    `target/debug/oxreact${EXE_SUFFIX}`,
  ]);
}

export function defaultV8RuntimeBin() {
  return resolveDefaultBinary("OXREACT_RUNTIME_BIN", [
    `target/dist/oxreact-runtime${EXE_SUFFIX}`,
    `target/debug/oxreact-runtime${EXE_SUFFIX}`,
  ]);
}

export function defaultCompactBin() {
  if (process.env.OXREACT_COMPACT_BIN) {
    return path.resolve(process.env.OXREACT_COMPACT_BIN);
  }
  for (const rel of [
    `target/dist/oxreact-compact${EXE_SUFFIX}`,
    `target/debug/oxreact-compact${EXE_SUFFIX}`,
  ]) {
    const abs = path.join(REPO_ROOT, rel);
    if (fs.existsSync(abs)) return abs;
  }
  return null;
}

export function collectEnvironment() {
  let gitRevision = null;
  try {
    gitRevision = execFileSync("git", ["rev-parse", "HEAD"], {
      cwd: REPO_ROOT,
      encoding: "utf8",
      timeout: 5_000,
    }).trim();
  } catch {
    gitRevision = null;
  }
  let chromiumInfo = null;
  try {
    const chromiumPath = findChromiumPath();
    chromiumInfo = {
      ...pinnedChromium(),
      path: chromiumPath,
      version: chromiumVersion(chromiumPath),
    };
  } catch (err) {
    chromiumInfo = { error: err?.message ?? String(err) };
  }
  return {
    gitRevision,
    nodeVersion: process.version,
    platform: process.platform,
    arch: process.arch,
    cpus: os.cpus().length,
    chromium: chromiumInfo,
  };
}

/**
 * Spawns a child process with a strict hard timeout and captures stdout/stderr.
 */
export function runProcessWithTimeout(binaryPath, args, { cwd = REPO_ROOT, env = process.env, timeoutMs = 90_000 } = {}) {
  return new Promise((resolve, reject) => {
    const startedAt = performance.now();
    const child = spawn(binaryPath, args, {
      cwd,
      env,
      stdio: ["ignore", "pipe", "pipe"],
      windowsHide: true,
    });

    let stdout = "";
    let stderr = "";
    let timedOut = false;

    child.stdout?.on("data", (chunk) => {
      stdout += String(chunk);
    });
    child.stderr?.on("data", (chunk) => {
      stderr += String(chunk);
    });

    const timer = setTimeout(() => {
      timedOut = true;
      child.kill("SIGKILL");
    }, timeoutMs);

    child.once("error", (err) => {
      clearTimeout(timer);
      reject(err);
    });

    child.once("exit", (code, signal) => {
      clearTimeout(timer);
      resolve({
        code,
        signal,
        timedOut,
        stdout,
        stderr,
        durationMs: Math.round((performance.now() - startedAt) * 10) / 10,
      });
    });
  });
}

/**
 * Probes `<compactBin> --aot-descriptor` and validates it fails closed against
 * V8 or malformed descriptors.
 */
export async function probeCompactDescriptor(compactBin, { timeoutMs = 15_000 } = {}) {
  const meta = inspectBinary(compactBin, { required: true });
  if (!meta.executable) {
    throw new Error(`Compact binary is not executable: ${meta.path}`);
  }
  const proc = await runProcessWithTimeout(meta.path, ["--aot-descriptor"], { timeoutMs });
  if (proc.timedOut) {
    throw new Error(`Compact --aot-descriptor timed out after ${timeoutMs}ms (${meta.path})`);
  }
  if (proc.code !== 0) {
    throw new Error(
      `Compact --aot-descriptor exited with code=${proc.code} signal=${proc.signal}: ${proc.stderr.trim() || proc.stdout.trim()}`,
    );
  }
  let descriptor;
  try {
    descriptor = JSON.parse(proc.stdout.trim());
  } catch (err) {
    throw new Error(
      `Compact --aot-descriptor did not emit valid JSON: ${err.message}\nstdout=${proc.stdout.slice(0, 400)}`,
    );
  }
  const validation = validateCompactDescriptor(descriptor);
  if (!validation.valid) {
    throw new Error(`Invalid compact --aot-descriptor: ${validation.errors.join("; ")}`);
  }
  return {
    ...meta,
    engine: descriptor.engine,
    descriptor,
  };
}

/**
 * Builds a fixture with Vite into an isolated directory under `workDir` (never
 * mutating `apps/`), packs it into `.oxpak`, and inspects the pack metadata.
 */
export function buildAndPackFixture(
  fixtureId,
  {
    workDir,
    oxreactBin = defaultOxreactBin(),
    timeoutMs = 90_000,
  },
) {
  const spec = FIXTURE_SPECS[fixtureId];
  if (!spec) {
    throw new Error(`Unknown fixture "${fixtureId}" (known: ${Object.keys(FIXTURE_SPECS).join(", ")})`);
  }
  const sourceDir = path.join(REPO_ROOT, spec.sourceDir);
  if (!fs.existsSync(path.join(sourceDir, "index.html"))) {
    throw new Error(`Fixture source missing index.html: ${sourceDir}`);
  }
  const oxreactInfo = inspectBinary(oxreactBin, { required: true });
  const distDir = path.join(workDir, "dist", fixtureId);
  const packPath = path.join(workDir, "packs", `${fixtureId}.oxpak`);
  fs.mkdirSync(path.dirname(distDir), { recursive: true });
  fs.mkdirSync(path.dirname(packPath), { recursive: true });

  const viteBin = path.join(REPO_ROOT, "node_modules/vite/bin/vite.js");
  if (!fs.existsSync(viteBin)) {
    throw new Error(`Vite CLI not found at ${viteBin}`);
  }

  const buildStart = performance.now();
  execFileSync(
    process.execPath,
    [viteBin, "build", "--outDir", distDir, "--emptyOutDir"],
    {
      cwd: sourceDir,
      encoding: "utf8",
      timeout: timeoutMs,
      maxBuffer: 16 * 1024 * 1024,
    },
  );
  const viteBuildMs = Math.round((performance.now() - buildStart) * 10) / 10;

  if (!fs.existsSync(path.join(distDir, "index.html"))) {
    throw new Error(`Vite build did not produce ${path.join(distDir, "index.html")}`);
  }

  const packStart = performance.now();
  execFileSync(
    oxreactInfo.path,
    ["pack", distDir, "--html", path.join(distDir, "index.html"), "--out", packPath],
    {
      cwd: REPO_ROOT,
      encoding: "utf8",
      timeout: timeoutMs,
      maxBuffer: 16 * 1024 * 1024,
    },
  );
  const packMs = Math.round((performance.now() - packStart) * 10) / 10;

  const packInfo = inspectPackFile(packPath, { oxreactBin: oxreactInfo.path, timeoutMs });
  return {
    fixtureId,
    sourceDir: spec.sourceDir,
    distDir,
    pack: packInfo,
    timings: { viteBuildMs, packMs },
  };
}

/**
 * Builds a self-contained compact bytecode executable + .oxpak using
 * `oxreact build --runtime compact --developer-hooks --skip-app-build` in an
 * isolated project directory under `workDir` (never writes into `apps/`).
 */
export function buildCompactBytecodeArtifact(
  fixtureId,
  {
    distDir,
    workDir,
    oxreactBin = defaultOxreactBin(),
    compactBin = defaultCompactBin(),
    timeoutMs = 90_000,
  },
) {
  const oxreactInfo = inspectBinary(oxreactBin, { required: true });
  const compactInfo = inspectBinary(compactBin, { required: true });
  const stagingDir = path.join(workDir, "compact-bytecode", fixtureId);
  fs.mkdirSync(stagingDir, { recursive: true });
  fs.writeFileSync(
    path.join(stagingDir, "oxreact.config.json"),
    `${JSON.stringify({ appName: `oxreact-trace-${fixtureId}` }, null, 2)}\n`,
  );

  const outBinary = path.join(stagingDir, `${fixtureId}-compact${EXE_SUFFIX}`);
  const outOxpak = path.join(stagingDir, `${fixtureId}-compact.oxpak`);
  for (const p of [outBinary, outOxpak]) {
    if (fs.existsSync(p)) fs.rmSync(p, { recursive: true, force: true });
  }

  const startedAt = performance.now();
  execFileSync(
    oxreactInfo.path,
    [
      "build",
      stagingDir,
      "--dist",
      path.resolve(distDir),
      "--skip-app-build",
      "--runtime",
      "compact",
      "--developer-hooks",
      "--no-installer",
      "--out",
      outBinary,
      "--oxpak-out",
      outOxpak,
    ],
    {
      cwd: REPO_ROOT,
      env: { ...process.env, OXREACT_COMPACT_BIN: compactInfo.path },
      encoding: "utf8",
      timeout: timeoutMs,
      maxBuffer: 16 * 1024 * 1024,
    },
  );
  const bytecodeBuildMs = Math.round((performance.now() - startedAt) * 10) / 10;

  const packInfo = inspectPackFile(outBinary, { oxreactBin: oxreactInfo.path, timeoutMs });
  return {
    executablePath: outBinary,
    oxpakPath: outOxpak,
    pack: packInfo,
    bytecodeBuildMs,
  };
}

/**
 * Inspects an `.oxpak` or appended runtime executable using `oxreact inspect`.
 */
export function inspectPackFile(packPath, { oxreactBin = defaultOxreactBin(), timeoutMs = 30_000 } = {}) {
  const resolved = path.resolve(packPath);
  if (!fs.existsSync(resolved)) {
    throw new Error(`Pack file not found: ${resolved}`);
  }
  const inspectRaw = execFileSync(
    path.resolve(oxreactBin),
    ["inspect", "--dump-pack", resolved, "--json"],
    {
      cwd: REPO_ROOT,
      encoding: "utf8",
      timeout: timeoutMs,
      maxBuffer: 16 * 1024 * 1024,
    },
  );
  const inspection = JSON.parse(inspectRaw);
  const entries = inspection.pack?.entries ?? [];
  const entryPaths = entries.map((e) => e.path);
  const bytecodeManifest = entryPaths.includes("/__oxreact_aot/manifest.json");
  const uiirEntries = entryPaths.filter((p) => p.startsWith("/__oxreact_aot/") && p.includes("uiir"));
  const stat = fs.statSync(resolved);

  const docEntry = entries.find((e) => e.path === "/__oxreact/document.bin");
  return {
    path: resolved,
    bytes: stat.size,
    sha256: sha256File(resolved),
    container: inspection.container ?? null,
    packBytes: inspection.pack?.total_bytes ?? stat.size,
    entryCount: inspection.pack?.entry_count ?? entries.length,
    documentRecords: inspection.document?.total_records ?? null,
    documentBinBytes: docEntry?.data_len ?? null,
    scriptsCount: inspection.document?.scripts?.length ?? null,
    bytecodeManifest,
    uiirEntries,
  };
}

async function waitForMountedRoot(driver, timeoutMs = 15_000) {
  const deadline = performance.now() + timeoutMs;
  while (performance.now() < deadline) {
    const count = await driver.eval(`document.getElementById('root')?.childElementCount ?? 0`);
    if (typeof count === "number" && count > 0) return;
    await new Promise((r) => setTimeout(r, 20));
  }
  throw new Error(`Timed out after ${timeoutMs}ms waiting for #root to mount`);
}

/**
 * Runs an annotated trace against pinned headless Chromium.
 */
export async function runChromiumTrace({
  distDir,
  annotatedSteps,
  viewport = { width: 800, height: 600, dpr: 1 },
  timeoutMs = 60_000,
}) {
  const startedAt = performance.now();
  const rawSteps = annotatedSteps.map((s) => s.step);
  const validation = validateTraceSteps(rawSteps);
  if (!validation.valid) {
    throw new Error(`Invalid trace steps: ${validation.errors.join("; ")}`);
  }

  const driver = await ChromiumDriver.launch({
    distDir,
    width: viewport.width,
    height: viewport.height,
    dpr: viewport.dpr ?? 1,
    timeoutMs,
  });

  const results = [];
  const screenshots = {};
  let error = null;
  let shutdown = false;
  let consoleErrors = [];
  let pageErrors = [];

  try {
    await waitForMountedRoot(driver, Math.min(timeoutMs, 15_000));
    await driver.waitForIdle(2);

    for (let i = 0; i < annotatedSteps.length; i++) {
      const meta = annotatedSteps[i];
      const kind = Object.keys(meta.step)[0];
      const value = meta.step[kind];

      if (kind === "eval") {
        const val = await driver.eval(value);
        results.push(val === undefined ? null : val);
      } else if (kind === "click") {
        if (typeof value === "string") {
          await driver.click(value);
        } else {
          await driver.click({ x: value[0], y: value[1] });
        }
        // Never sleep between consecutive rapid clicks; flush a frame only when
        // the next step is not another click.
        const nextKind = i + 1 < annotatedSteps.length ? Object.keys(annotatedSteps[i + 1].step)[0] : null;
        if (nextKind !== "click") {
          await driver.waitForIdle(2);
        }
        results.push(null);
      } else if (kind === "wheel") {
        await driver.wheel(value[0], value[1], value[2], value[3]);
        await driver.waitForIdle(1);
        results.push(null);
      } else if (kind === "resize") {
        await driver._page.setViewportSize({ width: value[0], height: value[1] });
        await driver.waitForIdle(2);
        results.push(null);
      } else if (kind === "wait") {
        await new Promise((r) => setTimeout(r, value));
        await driver.waitForIdle(2);
        results.push(null);
      } else if (kind === "screenshot") {
        fs.mkdirSync(path.dirname(value), { recursive: true });
        await driver.waitForIdle(2);
        await driver.screenshot(value);
        if (meta.screenshotName) screenshots[meta.screenshotName] = value;
        results.push(null);
      } else if (kind === "a11y") {
        await driver.waitForIdle(2);
        const tree = await driver.accessibilityTree();
        results.push(tree);
      }
    }
    consoleErrors = [...driver.consoleErrors];
    pageErrors = [...driver.pageErrors];
  } catch (err) {
    error = err?.message ?? String(err);
    consoleErrors = [...driver.consoleErrors];
    pageErrors = [...driver.pageErrors];
  } finally {
    try {
      await driver.close();
      shutdown = true;
    } catch (closeErr) {
      shutdown = false;
      if (!error) error = `Chromium close failed: ${closeErr?.message ?? String(closeErr)}`;
    }
  }

  return {
    engine: "chromium",
    capabilities: { liveViewportResize: true },
    stepCount: annotatedSteps.length,
    results,
    screenshots,
    consoleErrors,
    pageErrors,
    error,
    shutdown,
    durationMs: Math.round((performance.now() - startedAt) * 10) / 10,
  };
}

/**
 * Runs an annotated trace against the V8 reference `oxreact-runtime` binary via
 * `--headless --test-control`.
 */
export async function runV8Trace({
  runtimeBin = defaultV8RuntimeBin(),
  packPath,
  annotatedSteps,
  viewport = { width: 800, height: 600, dpr: 1 },
  gpuAdapter = process.env.OXREACT_GPU_ADAPTER || "auto",
  timeoutMs = 60_000,
}) {
  const startedAt = performance.now();
  const binInfo = inspectBinary(runtimeBin, { required: true });
  const rawSteps = annotatedSteps.map((s) => s.step);
  const validation = validateTraceSteps(rawSteps);
  if (!validation.valid) {
    throw new Error(`Invalid trace steps: ${validation.errors.join("; ")}`);
  }

  const driver = await OxreactDriver.launch({
    binaryPath: binInfo.path,
    args: [path.resolve(packPath)],
    width: viewport.width,
    height: viewport.height,
    dpr: viewport.dpr ?? 1,
    gpuAdapter,
    headless: true,
    timeoutMs,
  });

  const results = [];
  const screenshots = {};
  const limitations = [];
  let error = null;
  let shutdown = false;
  let stderrTail = "";

  const settleFrame = async () => {
    await driver.nextPresented();
    await driver.nextPresented();
  };

  try {
    await waitForMountedRoot(driver, Math.min(timeoutMs, 15_000));
    // Wait for fonts and initial painted frame.
    const fontDeadline = performance.now() + 10_000;
    while (performance.now() < fontDeadline) {
      const loaded = await driver.eval(`!document.fonts || document.fonts.status === 'loaded'`);
      if (loaded) break;
      await new Promise((r) => setTimeout(r, 25));
    }
    await settleFrame();

    for (let i = 0; i < annotatedSteps.length; i++) {
      const meta = annotatedSteps[i];
      const kind = Object.keys(meta.step)[0];
      const value = meta.step[kind];

      if (kind === "eval") {
        const val = await driver.eval(value);
        results.push(val === undefined ? null : val);
      } else if (kind === "click") {
        if (typeof value === "string") {
          await driver.click(value);
        } else {
          await driver.click({ x: value[0], y: value[1] });
        }
        const nextKind = i + 1 < annotatedSteps.length ? Object.keys(annotatedSteps[i + 1].step)[0] : null;
        if (nextKind !== "click") {
          await settleFrame();
        }
        results.push(null);
      } else if (kind === "wheel") {
        await driver.wheel(value[0], value[1], value[2], value[3]);
        await driver.nextPresented();
        results.push(null);
      } else if (kind === "resize") {
        // oxreact-runtime --headless --test-control (crates/oxreact-host/src/control.rs)
        // does not expose a mid-session window.resize RPC. Record transparently rather
        // than faking success; caller executes a companion resized-viewport run.
        limitations.push(
          `step[${i}] (${meta.id}): oxreact-runtime --headless --test-control has no window.resize RPC (requested ${value[0]}x${value[1]})`,
        );
        results.push(null);
      } else if (kind === "wait") {
        await new Promise((r) => setTimeout(r, value));
        await settleFrame();
        results.push(null);
      } else if (kind === "screenshot") {
        fs.mkdirSync(path.dirname(value), { recursive: true });
        await settleFrame();
        await driver.screenshot(value);
        if (meta.screenshotName) screenshots[meta.screenshotName] = value;
        results.push(null);
      } else if (kind === "a11y") {
        await settleFrame();
        const tree = await driver.accessibilityTree();
        results.push(tree);
      }
    }
  } catch (err) {
    error = err?.message ?? String(err);
  } finally {
    stderrTail = driver.stderrText().trimEnd().slice(-4096);
    try {
      await driver.close();
      shutdown = true;
    } catch (closeErr) {
      shutdown = false;
      if (!error) error = `oxreact-runtime close failed: ${closeErr?.message ?? String(closeErr)}`;
    }
  }

  return {
    engine: "v8",
    binary: binInfo,
    capabilities: { liveViewportResize: false },
    limitations,
    stepCount: annotatedSteps.length,
    results,
    screenshots,
    error,
    stderrTail: stderrTail || undefined,
    shutdown,
    durationMs: Math.round((performance.now() - startedAt) * 10) / 10,
  };
}

/**
 * Runs an annotated trace against a configurable `oxreact-compact` binary via
 * `--headless --width W --height H --scale DPR --trace <file>`.
 * Pre-verifies `--aot-descriptor` and strictly validates ordered JSON output.
 */
export async function runCompactTrace({
  compactBin,
  packPath = null,
  annotatedSteps,
  traceFilePath,
  viewport = { width: 800, height: 600, dpr: 1 },
  compactMode = "auto",
  timeoutMs = 90_000,
}) {
  const startedAt = performance.now();
  const rawSteps = annotatedSteps.map((s) => s.step);
  const stepValidation = validateTraceSteps(rawSteps);
  if (!stepValidation.valid) {
    throw new Error(`Invalid trace steps: ${stepValidation.errors.join("; ")}`);
  }

  // Pre-flight descriptor probe (fails closed if missing, non-JSON, or V8).
  const probe = await probeCompactDescriptor(compactBin, { timeoutMs: Math.min(timeoutMs, 15_000) });

  // Ensure screenshot parent directories exist (desktop/trace.rs uses File::create directly).
  const screenshots = {};
  for (const meta of annotatedSteps) {
    if (meta.kind === "screenshot") {
      const outFile = meta.step.screenshot;
      fs.mkdirSync(path.dirname(outFile), { recursive: true });
      if (meta.screenshotName) screenshots[meta.screenshotName] = outFile;
    }
  }

  fs.mkdirSync(path.dirname(traceFilePath), { recursive: true });
  fs.writeFileSync(traceFilePath, `${JSON.stringify(rawSteps, null, 2)}\n`);

  const args = [];
  if (packPath && path.resolve(packPath) !== probe.path) {
    args.push("--pack", path.resolve(packPath));
  }
  args.push(
    "--headless",
    "--width",
    String(viewport.width),
    "--height",
    String(viewport.height),
    "--scale",
    String(viewport.dpr ?? 1),
    "--trace",
    path.resolve(traceFilePath),
  );

  const proc = await runProcessWithTimeout(probe.path, args, { timeoutMs });
  if (proc.timedOut) {
    return {
      engine: probe.engine,
      binary: { path: probe.path, sha256: probe.sha256, bytes: probe.bytes },
      descriptor: probe.descriptor,
      bytecodeManifest: null,
      capabilities: { liveViewportResize: true },
      stepCount: annotatedSteps.length,
      results: [],
      screenshots,
      error: `oxreact-compact timed out after ${timeoutMs}ms`,
      stderrTail: proc.stderr.trimEnd().slice(-4096) || undefined,
      shutdown: false,
      durationMs: Math.round((performance.now() - startedAt) * 10) / 10,
    };
  }

  if (proc.code !== 0) {
    return {
      engine: probe.engine,
      binary: { path: probe.path, sha256: probe.sha256, bytes: probe.bytes },
      descriptor: probe.descriptor,
      bytecodeManifest: null,
      capabilities: { liveViewportResize: true },
      stepCount: annotatedSteps.length,
      results: [],
      screenshots,
      error: `oxreact-compact exited with code=${proc.code} signal=${proc.signal}: ${proc.stderr.trim() || proc.stdout.trim()}`,
      stderrTail: proc.stderr.trimEnd().slice(-4096) || undefined,
      shutdown: false,
      durationMs: Math.round((performance.now() - startedAt) * 10) / 10,
    };
  }

  let parsed;
  try {
    // Parse last non-empty JSON line in case diagnostics appear on stdout; prefer full stdout parse first.
    const trimmed = proc.stdout.trim();
    parsed = JSON.parse(trimmed);
  } catch (parseErr) {
    return {
      engine: probe.engine,
      binary: { path: probe.path, sha256: probe.sha256, bytes: probe.bytes },
      descriptor: probe.descriptor,
      bytecodeManifest: null,
      capabilities: { liveViewportResize: true },
      stepCount: annotatedSteps.length,
      results: [],
      screenshots,
      error: `oxreact-compact stdout was not valid JSON: ${parseErr.message}`,
      stdoutTail: proc.stdout.slice(-1024),
      stderrTail: proc.stderr.trimEnd().slice(-4096) || undefined,
      shutdown: false,
      durationMs: Math.round((performance.now() - startedAt) * 10) / 10,
    };
  }

  const outValidation = validateCompactTraceOutput(parsed, rawSteps, { expectedMode: compactMode });
  if (!outValidation.valid) {
    return {
      engine: parsed.engine ?? probe.engine,
      binary: { path: probe.path, sha256: probe.sha256, bytes: probe.bytes },
      descriptor: parsed.descriptor ?? probe.descriptor,
      bytecodeManifest: parsed.bytecodeManifest ?? null,
      capabilities: { liveViewportResize: true },
      stepCount: annotatedSteps.length,
      results: Array.isArray(parsed.results) ? parsed.results : [],
      screenshots,
      error: `Compact trace output validation failed: ${outValidation.errors.join("; ")}`,
      stderrTail: proc.stderr.trimEnd().slice(-4096) || undefined,
      shutdown: Boolean(parsed.shutdown),
      durationMs: Math.round((performance.now() - startedAt) * 10) / 10,
    };
  }

  // Verify every screenshot file was actually emitted and non-empty.
  const missingShots = [];
  for (const [name, file] of Object.entries(screenshots)) {
    if (!fs.existsSync(file) || fs.statSync(file).size === 0) {
      missingShots.push(`${name} (${file})`);
    }
  }

  return {
    engine: parsed.engine,
    binary: { path: probe.path, sha256: probe.sha256, bytes: probe.bytes },
    descriptor: parsed.descriptor ?? probe.descriptor,
    bytecodeManifest: parsed.bytecodeManifest ?? false,
    capabilities: { liveViewportResize: true },
    stepCount: annotatedSteps.length,
    results: parsed.results,
    screenshots,
    error: missingShots.length > 0 ? `Compact trace did not write expected screenshot(s): ${missingShots.join(", ")}` : null,
    stderrTail: proc.stderr.trimEnd().slice(-4096) || undefined,
    shutdown: parsed.shutdown === true,
    durationMs: Math.round((performance.now() - startedAt) * 10) / 10,
  };
}
