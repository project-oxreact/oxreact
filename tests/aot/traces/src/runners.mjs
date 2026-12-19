// SPDX-License-Identifier: MIT
// Fixture build/pack pipeline and cross-engine trace runners for:
//   - Pinned Chromium (Playwright + CDP IME + full AXTree + first-present)
//   - V8 Reference (oxreact-runtime --headless --test-control)
//   - Compact Runtime (oxreact-compact --headless --trace AND --test-control)

import { execFileSync, spawn } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { performance } from "node:perf_hooks";
import { fileURLToPath } from "node:url";

import { resolveBuiltApp } from "../../../../scripts/aot/release-fixtures.mjs";
import { chromiumVersion, findChromiumPath, pinnedChromium } from "../../../../scripts/chromium-path.mjs";
import { ChromiumDriver } from "../../../compat/src/chromium-driver.mjs";
import { OxreactDriver } from "../../../compat/src/oxreact-driver.mjs";
import { FIXTURE_SPECS } from "./fixtures.mjs";
import { chromiumFonts, prepareFixtureFonts } from "./fonts.mjs";
import { observeChromiumInput } from "./presentation.mjs";
import {
  validateCompactDescriptor,
  validateCompactTraceOutput,
  validateTraceSteps,
} from "./schema.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
export const REPO_ROOT = path.resolve(__dirname, "../../../..");

const EXE_SUFFIX = process.platform === "win32" ? ".exe" : "";

function roundMs(ms) {
  return Math.round(ms * 100) / 100;
}

function summarizeStepTimings(stepTimings, meta = {}) {
  const walls = stepTimings.map((s) => s.wallMs).filter((n) => typeof n === "number").sort((a, b) => a - b);
  const pick = (q) => (walls.length === 0 ? 0 : walls[Math.min(walls.length - 1, Math.floor(walls.length * q))]);
  return {
    launchMs: meta.launchMs ?? null,
    mountMs: meta.mountMs ?? null,
    firstPresentMs: meta.firstPresentMs ?? null,
    shutdownMs: meta.shutdownMs ?? null,
    totalRunMs: meta.totalRunMs ?? null,
    stepCount: stepTimings.length,
    p50StepMs: roundMs(pick(0.5)),
    p95StepMs: roundMs(pick(0.95)),
    maxStepMs: walls.length === 0 ? 0 : roundMs(walls[walls.length - 1]),
    hostStageBreakdownAvailable: false,
    hostStageBreakdownNote:
      "Headless control/trace RPCs report wall-clock step timings and frame.nextPresented timestamps; internal layout/paint/GPU-upload stage counters are not emitted by headless RPCs.",
    steps: stepTimings,
  };
}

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

export function hostPlatformId() {
  const osName = process.platform === "win32" ? "windows" : process.platform === "darwin" ? "macos" : process.platform;
  return `${osName}-${process.arch}`;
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
    platformId: hostPlatformId(),
    arch: process.arch,
    cpus: os.cpus().length,
    chromium: chromiumInfo,
    visibleScrollbars: process.env.OXREACT_VISIBLE_SCROLLBARS !== "0",
    fontconfig: process.env.FONTCONFIG_FILE
      ? { path: process.env.FONTCONFIG_FILE, sha256: fs.existsSync(process.env.FONTCONFIG_FILE) ? sha256File(process.env.FONTCONFIG_FILE) : null }
      : null,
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
        durationMs: roundMs(performance.now() - startedAt),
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
  const viteBuildMs = roundMs(performance.now() - buildStart);

  if (!fs.existsSync(path.join(distDir, "index.html"))) {
    throw new Error(`Vite build did not produce ${path.join(distDir, "index.html")}`);
  }

  const fonts = prepareFixtureFonts(spec, distDir);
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
  const packMs = roundMs(performance.now() - packStart);

  const packInfo = inspectPackFile(packPath, { oxreactBin: oxreactInfo.path, timeoutMs });
  return {
    fixtureId,
    sourceDir: spec.sourceDir,
    distDir,
    fonts,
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
  for (const p of [outBinary, outOxpak, outBinary + ".app"]) {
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
  const bytecodeBuildMs = roundMs(performance.now() - startedAt);

  const { executable, pack } = resolveBuiltApp(outBinary);
  const packInfo = inspectPackFile(pack ?? executable, { oxreactBin: oxreactInfo.path, timeoutMs });
  if (pack && packInfo.sha256 !== sha256File(outOxpak)) {
    throw new Error("macOS resource pack differs from the inspected standalone archive");
  }
  return {
    executablePath: executable,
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
    fontAssets: entryPaths.filter((name) => /\.(?:woff2?|ttf|otf)$|\/OFL-Liberation\.txt$/i.test(name)),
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

function isUnsupportedRpcError(err) {
  const msg = String(err?.message ?? err ?? "");
  return (
    msg.includes("unsupported") ||
    msg.includes("unknown variant") ||
    msg.includes("unknown method") ||
    msg.includes("-32601") ||
    msg.includes("-32602") ||
    msg.includes("NotSupportedError")
  );
}

/**
 * Runs an annotated trace (batch or interactive) against pinned headless Chromium.
 */
export async function runChromiumTrace({
  distDir,
  annotatedSteps,
  viewport = { width: 800, height: 600, dpr: 1 },
  timeoutMs = 60_000,
}) {
  const startedAt = performance.now();
  const rawSteps = annotatedSteps.map((s) => s.step);
  const validation = validateTraceSteps(rawSteps, { allowInteractive: true });
  if (!validation.valid) {
    throw new Error(`Invalid trace steps: ${validation.errors.join("; ")}`);
  }

  const launchStart = performance.now();
  const driver = await ChromiumDriver.launch({
    distDir,
    width: viewport.width,
    height: viewport.height,
    dpr: viewport.dpr ?? 1,
    timeoutMs,
  });
  const launchMs = roundMs(performance.now() - launchStart);

  const results = [];
  const screenshots = {};
  const stepTimings = [];
  let cdpSession = null;
  let error = null;
  let shutdown = false;
  let shutdownMs = null;
  let mountMs = null;
  let firstPresentMs = null;
  let consoleErrors = [];
  let pageErrors = [];
  let renderedFonts = {};
  let pendingPresentation = null;
  // These are observed animation-frame callbacks, not compositor frame IDs.
  let chromiumFrameCounter = 0;

  const ensureCdp = async () => {
    if (!cdpSession) {
      cdpSession = await driver._context.newCDPSession(driver._page);
    }
    return cdpSession;
  };

  try {
    const mountStart = performance.now();
    await waitForMountedRoot(driver, Math.min(timeoutMs, 15_000));
    mountMs = roundMs(performance.now() - mountStart);
    await driver.waitForIdle(2);
    chromiumFrameCounter += 2;
    firstPresentMs = roundMs(performance.now() - startedAt);
    renderedFonts = await chromiumFonts(await ensureCdp());

    for (let i = 0; i < annotatedSteps.length; i++) {
      const meta = annotatedSteps[i];
      const kind = Object.keys(meta.step)[0];
      const value = meta.step[kind];
      const stepStart = performance.now();
      let stepFrameInfo = {};

      if (kind === "eval") {
        const val = await driver.eval(value);
        results.push(val === undefined ? null : val);
      } else if (kind === "click" || kind === "key") {
        const next = annotatedSteps[i + 1]?.step;
        const dispatch = () => {
          if (kind === "click") {
            return driver.click(typeof value === "string" ? value : { x: value[0], y: value[1] });
          }
          const { key, ...mods } = typeof value === "string" ? { key: value } : value;
          return driver.press(key, mods);
        };
        if (next?.firstPresent) {
          pendingPresentation = await observeChromiumInput(
            driver._page,
            await ensureCdp(),
            kind === "click" ? "click" : "keydown",
            next.firstPresent,
            dispatch,
            timeoutMs,
          );
        } else {
          await dispatch();
          const frames = kind === "key" ? 1 : next?.click ? 0 : 2;
          if (frames) await driver.waitForIdle(frames);
          chromiumFrameCounter += frames;
        }
        results.push(null);
      } else if (kind === "drag") {
        const from = { x: value[0][0], y: value[0][1] };
        const to = { x: value[value.length - 1][0], y: value[value.length - 1][1] };
        await driver.drag(from, to, Math.max(1, value.length - 1));
        await driver.waitForIdle(1);
        chromiumFrameCounter += 1;
        results.push(null);
      } else if (kind === "wheel") {
        await driver.wheel(value[0], value[1], value[2], value[3]);
        await driver.waitForIdle(1);
        chromiumFrameCounter += 1;
        results.push(null);
      } else if (kind === "type") {
        await driver.type(value);
        await driver.waitForIdle(1);
        chromiumFrameCounter += 1;
        results.push(null);
      } else if (kind === "ime") {
        const cdp = await ensureCdp();
        if (value.kind === "preedit") {
          await cdp.send("Input.imeSetComposition", {
            text: value.text,
            selectionStart: value.text.length,
            selectionEnd: value.text.length,
          });
        } else if (value.kind === "commit") {
          await cdp.send("Input.insertText", { text: value.text });
        } else if (value.kind === "end") {
          await cdp.send("Input.imeSetComposition", {
            text: "",
            selectionStart: 0,
            selectionEnd: 0,
          });
        }
        await driver.waitForIdle(1);
        chromiumFrameCounter += 1;
        results.push(null);
      } else if (kind === "firstPresent") {
        const cfg = value === true ? {} : value;
        const frameIdBefore = chromiumFrameCounter;
        if (!pendingPresentation) throw new Error("firstPresent requires a preceding click or key");
        const observation = pendingPresentation;
        pendingPresentation = null;
        chromiumFrameCounter += 1;
        const latencyMs = roundMs(observation.latencyMs);
        const presentedAtMs = roundMs(observation.at - performance.timeOrigin - startedAt);
        if (cfg.screenshot && meta.screenshotName) screenshots[meta.screenshotName] = cfg.screenshot;
        stepFrameInfo = { frameId: chromiumFrameCounter, presentedAtMs };
        results.push({
          label: cfg.label ?? meta.id,
          frameIdBefore,
          frameIdAfter: chromiumFrameCounter,
          frameDelta: 1,
          presentedAtMs,
          latencyMs,
          frameIdSource: "observed-animation-frames",
          pixelSource: cfg.screenshot ? "Page.screencastFrame" : null,
          value: observation.value,
        });
      } else if (kind === "resize") {
        await driver._page.setViewportSize({ width: value[0], height: value[1] });
        await driver.waitForIdle(2);
        chromiumFrameCounter += 2;
        results.push(null);
      } else if (kind === "wait") {
        await new Promise((r) => setTimeout(r, value));
        await driver.waitForIdle(2);
        chromiumFrameCounter += 2;
        results.push(null);
      } else if (kind === "screenshot") {
        fs.mkdirSync(path.dirname(value), { recursive: true });
        await driver.waitForIdle(2);
        chromiumFrameCounter += 2;
        await driver.screenshot(value);
        if (meta.screenshotName) screenshots[meta.screenshotName] = value;
        results.push(null);
      } else if (kind === "a11y") {
        await driver.waitForIdle(2);
        chromiumFrameCounter += 2;
        const tree = await driver.accessibilityTree();
        results.push(tree);
      }

      stepTimings.push({
        index: i,
        id: meta.id,
        kind,
        wallMs: roundMs(performance.now() - stepStart),
        ...stepFrameInfo,
      });
    }
    consoleErrors = [...driver.consoleErrors];
    pageErrors = [...driver.pageErrors];
  } catch (err) {
    error = err?.message ?? String(err);
    consoleErrors = [...driver.consoleErrors];
    pageErrors = [...driver.pageErrors];
  } finally {
    const closeStart = performance.now();
    try {
      if (cdpSession) await cdpSession.detach().catch(() => undefined);
      await driver.close();
      shutdown = true;
    } catch (closeErr) {
      shutdown = false;
      if (!error) error = `Chromium close failed: ${closeErr?.message ?? String(closeErr)}`;
    }
    shutdownMs = roundMs(performance.now() - closeStart);
  }

  const totalRunMs = roundMs(performance.now() - startedAt);
  return {
    engine: "chromium",
    transport: "playwright-cdp",
    renderedFonts,
    capabilities: {
      liveViewportResize: true,
      fullA11yDump: true,
      keyboard: true,
      ime: true,
      firstPresent: true,
    },
    unsupportedCapabilities: [],
    stepCount: annotatedSteps.length,
    results,
    screenshots,
    consoleErrors,
    pageErrors,
    error,
    shutdown,
    shutdownDetails: {
      clean: shutdown,
      exitCode: shutdown ? 0 : null,
      signal: null,
      durationMs: shutdownMs,
    },
    stageTimings: summarizeStepTimings(stepTimings, {
      launchMs,
      mountMs,
      firstPresentMs,
      shutdownMs,
      totalRunMs,
    }),
    durationMs: totalRunMs,
  };
}

/**
 * Shared headless `--test-control` NDJSON RPC runner for BOTH V8
 * `oxreact-runtime` AND `oxreact-compact`. Probes real host RPCs (`window.resize`,
 * `a11y.dump`, `input.key`, `input.ime`, `frame.nextPresented`, `app.quit`) and
 * records honest unsupported diagnostics whenever a host rejects a method.
 */
export async function runControlTrace({
  engineKind = "v8",
  binaryPath,
  packPath,
  annotatedSteps,
  viewport = { width: 800, height: 600, dpr: 1 },
  gpuAdapter = process.env.OXREACT_GPU_ADAPTER || "auto",
  timeoutMs = 60_000,
}) {
  const startedAt = performance.now();
  const rawSteps = annotatedSteps.map((s) => s.step);
  const validation = validateTraceSteps(rawSteps, { allowInteractive: true });
  if (!validation.valid) {
    throw new Error(`Invalid trace steps: ${validation.errors.join("; ")}`);
  }

  let binInfo;
  let descriptor = null;
  let engineName = engineKind;
  if (engineKind === "compact") {
    const probe = await probeCompactDescriptor(binaryPath, { timeoutMs: Math.min(timeoutMs, 15_000) });
    binInfo = { path: probe.path, sha256: probe.sha256, bytes: probe.bytes };
    descriptor = probe.descriptor;
    engineName = probe.engine;
  } else {
    binInfo = inspectBinary(binaryPath, { required: true });
  }

  const launchArgs = [];
  if (packPath && path.resolve(packPath) !== binInfo.path) {
    launchArgs.push(path.resolve(packPath));
  }

  const launchStart = performance.now();
  const driver = await OxreactDriver.launch({
    binaryPath: binInfo.path,
    // In-process comparisons must keep the V8 driver on its own protocol.
    stdioControl: engineKind === "compact" &&
      (process.platform !== "linux" || process.env.OXREACT_CONTROL_STDIO === "1"),
    args: launchArgs,
    width: viewport.width,
    height: viewport.height,
    dpr: viewport.dpr ?? 1,
    gpuAdapter,
    headless: true,
    timeoutMs,
  });
  const launchMs = roundMs(performance.now() - launchStart);

  const results = [];
  const screenshots = {};
  const limitations = [];
  const unsupportedCapabilities = [];
  const stepTimings = [];
  const capabilities = {
    liveViewportResize: null,
    fullA11yDump: null,
    keyboard: true,
    ime: true,
    firstPresent: true,
  };

  let error = null;
  let shutdown = false;
  let exitCode = null;
  let exitSignal = null;
  let shutdownMs = null;
  let mountMs = null;
  let firstPresentMs = null;
  let lastFrameId = 0;
  let stderrTail = "";

  const recordUnsupported = (rpc, stepIndex, stepId, hostError) => {
    unsupportedCapabilities.push({ rpc, stepIndex, stepId, hostError });
    limitations.push(`step[${stepIndex}] (${stepId}): RPC "${rpc}" unsupported by ${engineName} --test-control (${hostError})`);
  };

  const nextFrame = async () => {
    const frame = await driver.nextPresented();
    if (!Number.isFinite(frame?.frameId) || !Number.isFinite(frame.presentedAtMs)) {
      throw new Error("frame.nextPresented returned no frame ID or timestamp");
    }
    lastFrameId = frame.frameId;
    return frame;
  };

  const settleFrame = async () => {
    await nextFrame();
    return nextFrame();
  };

  try {
    const mountStart = performance.now();
    await waitForMountedRoot(driver, Math.min(timeoutMs, 15_000));
    mountMs = roundMs(performance.now() - mountStart);

    const fontDeadline = performance.now() + Math.min(timeoutMs, 10_000);
    while (true) {
      const loaded = await driver.eval(`!document.fonts || document.fonts.status === 'loaded'`);
      if (loaded) break;
      if (performance.now() >= fontDeadline) throw new Error("Timed out waiting for document fonts");
      await new Promise((r) => setTimeout(r, 25));
    }
    const firstFrame = await settleFrame();
    firstPresentMs = roundMs(firstFrame.presentedAtMs);

    for (let i = 0; i < annotatedSteps.length; i++) {
      const meta = annotatedSteps[i];
      const kind = Object.keys(meta.step)[0];
      const value = meta.step[kind];
      const stepStart = performance.now();
      let stepFrameInfo = {};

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
        if (nextKind !== "click" && nextKind !== "firstPresent") {
          await settleFrame();
        }
        results.push(null);
      } else if (kind === "drag") {
        const from = { x: value[0][0], y: value[0][1] };
        const to = { x: value[value.length - 1][0], y: value[value.length - 1][1] };
        await driver.drag(from, to, Math.max(1, value.length - 1));
        await nextFrame();
        results.push(null);
      } else if (kind === "wheel") {
        await driver.wheel(value[0], value[1], value[2], value[3]);
        await nextFrame();
        results.push(null);
      } else if (kind === "key") {
        const keySpec = typeof value === "string" ? { key: value } : value;
        const { key, ...mods } = keySpec;
        await driver.press(key, mods);
        const nextKind = i + 1 < annotatedSteps.length ? Object.keys(annotatedSteps[i + 1].step)[0] : null;
        if (nextKind !== "firstPresent") {
          await nextFrame();
        }
        results.push(null);
      } else if (kind === "type") {
        await driver.type(value);
        await nextFrame();
        results.push(null);
      } else if (kind === "ime") {
        if (value.kind === "preedit") {
          const bytes = Buffer.byteLength(value.text);
          await driver.request("input.ime", {
            kind: "preedit",
            text: value.text,
            cursor: [bytes, bytes],
          });
        } else if (value.kind === "commit") {
          await driver.request("input.ime", { kind: "commit", text: value.text });
        } else if (value.kind === "end") {
          await driver.request("input.ime", { kind: "end", text: "" });
        }
        await nextFrame();
        results.push(null);
      } else if (kind === "firstPresent") {
        const cfg = value === true ? {} : value;
        const frameIdBefore = lastFrameId;
        const t0 = performance.now();
        const presented = await nextFrame();
        const latencyMs = roundMs(performance.now() - t0);
        const frameIdAfter = presented.frameId;
        const presentedAtMs = roundMs(presented.presentedAtMs);
        const evalVal = cfg.eval ? await driver.eval(cfg.eval) : null;
        if (cfg.screenshot) {
          fs.mkdirSync(path.dirname(cfg.screenshot), { recursive: true });
          await driver.screenshot(cfg.screenshot);
          if (meta.screenshotName) screenshots[meta.screenshotName] = cfg.screenshot;
        }
        stepFrameInfo = { frameId: frameIdAfter, presentedAtMs };
        results.push({
          label: cfg.label ?? meta.id,
          frameIdBefore,
          frameIdAfter,
          frameDelta: frameIdAfter - frameIdBefore,
          frameIdSource: "frame.nextPresented",
          pixelSource: cfg.screenshot ? "frame.screenshot" : null,
          presentedAtMs,
          latencyMs,
          value: evalVal === undefined ? null : evalVal,
        });
      } else if (kind === "resize") {
        try {
          await driver.request("window.resize", { width: value[0], height: value[1] });
          capabilities.liveViewportResize = true;
          await settleFrame();
        } catch (rpcErr) {
          if (isUnsupportedRpcError(rpcErr)) {
            capabilities.liveViewportResize = false;
            recordUnsupported("window.resize", i, meta.id, rpcErr.message);
          } else {
            throw rpcErr;
          }
        }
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
        try {
          const tree = await driver.accessibilityTree();
          capabilities.fullA11yDump = true;
          results.push(tree);
        } catch (rpcErr) {
          if (isUnsupportedRpcError(rpcErr)) {
            capabilities.fullA11yDump = false;
            recordUnsupported("a11y.dump", i, meta.id, rpcErr.message);
            results.push({ __unsupported: true, rpc: "a11y.dump", hostError: rpcErr.message });
          } else {
            throw rpcErr;
          }
        }
      }

      stepTimings.push({
        index: i,
        id: meta.id,
        kind,
        wallMs: roundMs(performance.now() - stepStart),
        ...stepFrameInfo,
      });
    }
  } catch (err) {
    error = err?.message ?? String(err);
  } finally {
    stderrTail = driver.stderrText().trimEnd().slice(-4096);
    const child = driver._child;
    const sockPath = driver._socketPath;
    const closeStart = performance.now();
    try {
      await driver.close();
      exitCode = child ? child.exitCode : 0;
      exitSignal = child ? child.signalCode : null;
      shutdown = exitCode === 0 && !exitSignal;
      if (!shutdown && !error) {
        error = `${engineName} did not shut down cleanly (exitCode=${exitCode}, signal=${exitSignal})`;
      }
    } catch (closeErr) {
      shutdown = false;
      if (!error) error = `${engineName} close failed: ${closeErr?.message ?? String(closeErr)}`;
    }
    shutdownMs = roundMs(performance.now() - closeStart);
    if (sockPath && fs.existsSync(sockPath)) {
      try {
        fs.unlinkSync(sockPath);
      } catch {
        // Best effort.
      }
    }
  }

  const totalRunMs = roundMs(performance.now() - startedAt);
  return {
    engine: engineName,
    transport: "test-control",
    binary: binInfo,
    ...(descriptor ? { descriptor } : {}),
    capabilities,
    limitations,
    unsupportedCapabilities,
    stepCount: annotatedSteps.length,
    results,
    screenshots,
    error,
    stderrTail: stderrTail || undefined,
    shutdown,
    shutdownDetails: {
      clean: shutdown,
      exitCode,
      signal: exitSignal,
      durationMs: shutdownMs,
    },
    stageTimings: summarizeStepTimings(stepTimings, {
      launchMs,
      mountMs,
      firstPresentMs,
      shutdownMs,
      totalRunMs,
    }),
    durationMs: totalRunMs,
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
  return runControlTrace({
    engineKind: "v8",
    binaryPath: runtimeBin,
    packPath,
    annotatedSteps,
    viewport,
    gpuAdapter,
    timeoutMs,
  });
}

/**
 * Runs an annotated interactive trace against `oxreact-compact --headless --test-control`.
 */
export async function runCompactControlTrace({
  compactBin,
  packPath = null,
  annotatedSteps,
  viewport = { width: 800, height: 600, dpr: 1 },
  gpuAdapter = process.env.OXREACT_GPU_ADAPTER || "auto",
  timeoutMs = 90_000,
}) {
  return runControlTrace({
    engineKind: "compact",
    binaryPath: compactBin,
    packPath,
    annotatedSteps,
    viewport,
    gpuAdapter,
    timeoutMs,
  });
}

/**
 * Runs an annotated batch trace against a configurable `oxreact-compact` binary via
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
  gpuAdapter = process.env.OXREACT_GPU_ADAPTER || "auto",
  timeoutMs = 90_000,
}) {
  const startedAt = performance.now();
  const rawSteps = annotatedSteps.map((s) => s.step);
  const stepValidation = validateTraceSteps(rawSteps, { allowInteractive: false });
  if (!stepValidation.valid) {
    throw new Error(`Invalid trace steps: ${stepValidation.errors.join("; ")}`);
  }

  const probe = await probeCompactDescriptor(compactBin, { timeoutMs: Math.min(timeoutMs, 15_000) });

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
  if (gpuAdapter && gpuAdapter !== "auto") {
    args.push("--gpu-adapter", gpuAdapter);
  }

  const proc = await runProcessWithTimeout(probe.path, args, { timeoutMs });
  const totalRunMs = roundMs(performance.now() - startedAt);
  const stageTimings = {
    launchMs: null,
    mountMs: null,
    firstPresentMs: null,
    shutdownMs: null,
    totalRunMs,
    stepCount: annotatedSteps.length,
    p50StepMs: null,
    p95StepMs: null,
    maxStepMs: null,
    hostStageBreakdownAvailable: false,
    hostStageBreakdownNote:
      "Batch --trace executes all steps in a single process invocation without per-step timing telemetry; use --test-control for per-step and first-present timings.",
    steps: [],
  };

  if (proc.timedOut) {
    return {
      engine: probe.engine,
      transport: "batch-trace",
      binary: { path: probe.path, sha256: probe.sha256, bytes: probe.bytes },
      descriptor: probe.descriptor,
      bytecodeManifest: null,
      capabilities: { liveViewportResize: true, fullA11yDump: false },
      unsupportedCapabilities: [],
      stepCount: annotatedSteps.length,
      results: [],
      screenshots,
      error: `oxreact-compact timed out after ${timeoutMs}ms`,
      stderrTail: proc.stderr.trimEnd().slice(-4096) || undefined,
      shutdown: false,
      shutdownDetails: { clean: false, exitCode: proc.code, signal: proc.signal, durationMs: null },
      stageTimings,
      durationMs: totalRunMs,
    };
  }

  if (proc.code !== 0) {
    return {
      engine: probe.engine,
      transport: "batch-trace",
      binary: { path: probe.path, sha256: probe.sha256, bytes: probe.bytes },
      descriptor: probe.descriptor,
      bytecodeManifest: null,
      capabilities: { liveViewportResize: true, fullA11yDump: false },
      unsupportedCapabilities: [],
      stepCount: annotatedSteps.length,
      results: [],
      screenshots,
      error: `oxreact-compact exited with code=${proc.code} signal=${proc.signal}: ${proc.stderr.trim() || proc.stdout.trim()}`,
      stderrTail: proc.stderr.trimEnd().slice(-4096) || undefined,
      shutdown: false,
      shutdownDetails: { clean: false, exitCode: proc.code, signal: proc.signal, durationMs: null },
      stageTimings,
      durationMs: totalRunMs,
    };
  }

  let parsed;
  try {
    parsed = JSON.parse(proc.stdout.trim());
  } catch (parseErr) {
    return {
      engine: probe.engine,
      transport: "batch-trace",
      binary: { path: probe.path, sha256: probe.sha256, bytes: probe.bytes },
      descriptor: probe.descriptor,
      bytecodeManifest: null,
      capabilities: { liveViewportResize: true, fullA11yDump: false },
      unsupportedCapabilities: [],
      stepCount: annotatedSteps.length,
      results: [],
      screenshots,
      error: `oxreact-compact stdout was not valid JSON: ${parseErr.message}`,
      stdoutTail: proc.stdout.slice(-1024),
      stderrTail: proc.stderr.trimEnd().slice(-4096) || undefined,
      shutdown: false,
      shutdownDetails: { clean: false, exitCode: proc.code, signal: proc.signal, durationMs: null },
      stageTimings,
      durationMs: totalRunMs,
    };
  }

  const outValidation = validateCompactTraceOutput(parsed, rawSteps, { expectedMode: compactMode });
  if (!outValidation.valid) {
    return {
      engine: parsed.engine ?? probe.engine,
      transport: "batch-trace",
      binary: { path: probe.path, sha256: probe.sha256, bytes: probe.bytes },
      descriptor: parsed.descriptor ?? probe.descriptor,
      bytecodeManifest: parsed.bytecodeManifest ?? null,
      capabilities: { liveViewportResize: true, fullA11yDump: false },
      unsupportedCapabilities: [],
      stepCount: annotatedSteps.length,
      results: Array.isArray(parsed.results) ? parsed.results : [],
      screenshots,
      error: `Compact trace output validation failed: ${outValidation.errors.join("; ")}`,
      stderrTail: proc.stderr.trimEnd().slice(-4096) || undefined,
      shutdown: Boolean(parsed.shutdown),
      shutdownDetails: { clean: Boolean(parsed.shutdown) && proc.code === 0, exitCode: proc.code, signal: proc.signal, durationMs: null },
      stageTimings,
      durationMs: totalRunMs,
    };
  }

  const missingShots = [];
  for (const [name, file] of Object.entries(screenshots)) {
    if (!fs.existsSync(file) || fs.statSync(file).size === 0) {
      missingShots.push(`${name} (${file})`);
    }
  }

  return {
    engine: parsed.engine,
    transport: "batch-trace",
    binary: { path: probe.path, sha256: probe.sha256, bytes: probe.bytes },
    descriptor: parsed.descriptor ?? probe.descriptor,
    bytecodeManifest: parsed.bytecodeManifest ?? false,
    capabilities: { liveViewportResize: true, fullA11yDump: false },
    unsupportedCapabilities: [],
    stepCount: annotatedSteps.length,
    results: parsed.results,
    screenshots,
    error: missingShots.length > 0 ? `Compact trace did not write expected screenshot(s): ${missingShots.join(", ")}` : null,
    stderrTail: proc.stderr.trimEnd().slice(-4096) || undefined,
    shutdown: parsed.shutdown === true && proc.code === 0,
    shutdownDetails: {
      clean: parsed.shutdown === true && proc.code === 0,
      exitCode: proc.code,
      signal: proc.signal,
      durationMs: null,
    },
    stageTimings,
    durationMs: totalRunMs,
  };
}
