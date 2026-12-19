#!/usr/bin/env node
// SPDX-License-Identifier: MIT
// Cross-engine AOT interaction trace harness CLI (M0-M3, M6, M8).
// Runs repeatable interaction traces for unchanged apps/counter,
// tests/aot/traces/fixtures/conditional-counter, unchanged apps/virtual-list,
// and tests/aot/traces/fixtures/interaction-a11y on pinned Chromium, V8
// oxreact-runtime, and configurable oxreact-compact, emitting both `report.json`
// and release-gate-ready `accessibility.json`.

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

import {
  DEFAULT_GEOMETRY_TOLERANCE_PX,
  DEFAULT_PIXEL_TOLERANCE,
  compareEngineRuns,
  evaluateFixtureRun,
} from "../../tests/aot/traces/src/assertions.mjs";
import { FIXTURE_IDS, FIXTURE_SPECS } from "../../tests/aot/traces/src/fixtures.mjs";
import { verifyFixtureFonts } from "../../tests/aot/traces/src/fonts.mjs";
import { buildAccessibilityEvidence } from "../../tests/aot/traces/src/release-evidence.mjs";
import {
  REPO_ROOT,
  buildAndPackFixture,
  buildCompactBytecodeArtifact,
  collectEnvironment,
  defaultCompactBin,
  defaultOxreactBin,
  defaultV8RuntimeBin,
  inspectBinary,
  inspectPackFile,
  probeCompactDescriptor,
  runChromiumTrace,
  runCompactControlTrace,
  runCompactTrace,
  runV8Trace,
} from "../../tests/aot/traces/src/runners.mjs";
import {
  validateAcceptanceReport,
  validateAccessibilityEvidence,
  validateTraceSteps,
} from "../../tests/aot/traces/src/schema.mjs";

const ALL_ENGINES = Object.freeze(["chromium", "v8", "compact"]);

function printUsage() {
  console.log(`Usage:
  node scripts/aot/traces.mjs [run] [options]
  node scripts/aot/traces.mjs emit-trace --fixture <id> --out <file.json> [--screenshot-dir <dir>]
  node scripts/aot/traces.mjs validate-report --report <report.json>
  node scripts/aot/traces.mjs validate-accessibility --report <accessibility.json>

Options (run):
  --fixtures <csv>            counter,conditional-counter,virtual-list,interaction-a11y,all (default: all)
  --engines <csv>             chromium,v8,compact,all (default: chromium,v8; adds compact if --compact-bin/OXREACT_COMPACT_BIN set)
  --oxreact-bin <path>        Path to oxreact CLI binary
  --runtime-bin <path>        Path to V8 reference oxreact-runtime binary
  --compact-bin <path>        Path to oxreact-compact binary (or set OXREACT_COMPACT_BIN)
  --compact-pack <path>       Optional external .oxpak / appended binary for compact single-fixture run
  --compact-mode <mode>       auto | source | bytecode (default: auto)
  --variant <A-F>             Optional A-F roadmap variant label
  --gpu-adapter <adapter>     auto | hardware | software (default: OXREACT_GPU_ADAPTER or auto)
  --width <px>                Initial CSS width (default: 800)
  --height <px>               Initial CSS height (default: 600)
  --dpr <scale>               Device pixel ratio (default: 1)
  --out <dir>                 Output directory (default: target/aot/traces/run-<timestamp>)
  --skip-pixels               Skip PNG capture and pixel checks (blocks full acceptance)
  --no-reference              Skip cross-engine parity against Chromium
  --max-channel-delta <N>     Pixel channel tolerance (default: 8)
  --max-diff-ratio <F>        Pixel diff ratio tolerance (default: 0.005)
  --geometry-tolerance <px>   Geometry bounding rect tolerance in px (default: 2)
  --timeout-ms <ms>           Per-engine run timeout in ms (default: 90000)
  --no-strict                 Exit 0 even when checks fail or are blocked (still writes reports)`);
}

export function parseCliArgs(argv) {
  let command = "run";
  let idx = 0;
  if (argv[0] && !argv[0].startsWith("-")) {
    command = argv[0];
    idx = 1;
  }

  const opts = {
    command,
    fixtures: [...FIXTURE_IDS],
    engines: null,
    fixture: null,
    out: null,
    screenshotDir: null,
    report: null,
    oxreactBin: defaultOxreactBin(),
    runtimeBin: defaultV8RuntimeBin(),
    compactBin: defaultCompactBin(),
    compactPack: null,
    compactMode: "auto",
    variant: null,
    gpuAdapter: process.env.OXREACT_GPU_ADAPTER || "auto",
    width: 800,
    height: 600,
    dpr: 1,
    skipPixels: false,
    noReference: false,
    maxChannelDelta: DEFAULT_PIXEL_TOLERANCE.maxChannelDelta,
    maxDiffRatio: DEFAULT_PIXEL_TOLERANCE.maxDiffRatio,
    geometryTolerancePx: DEFAULT_GEOMETRY_TOLERANCE_PX,
    timeoutMs: 90_000,
    strict: true,
    help: false,
  };

  for (let i = idx; i < argv.length; i++) {
    const arg = argv[i];
    const next = () => {
      if (i + 1 >= argv.length) throw new Error(`Missing value for ${arg}`);
      return argv[++i];
    };
    if (arg === "--help" || arg === "-h") opts.help = true;
    else if (arg === "--fixtures") {
      const raw = next().split(",").map((s) => s.trim()).filter(Boolean);
      opts.fixtures = raw.includes("all") ? [...FIXTURE_IDS] : raw;
    } else if (arg === "--fixture") opts.fixture = next();
    else if (arg === "--engines") {
      const raw = next().split(",").map((s) => s.trim()).filter(Boolean);
      opts.engines = raw.includes("all") ? [...ALL_ENGINES] : raw;
    } else if (arg === "--oxreact-bin") opts.oxreactBin = path.resolve(next());
    else if (arg === "--runtime-bin") opts.runtimeBin = path.resolve(next());
    else if (arg === "--compact-bin") opts.compactBin = path.resolve(next());
    else if (arg === "--compact-pack") opts.compactPack = path.resolve(next());
    else if (arg === "--compact-mode") opts.compactMode = next();
    else if (arg === "--variant") opts.variant = next();
    else if (arg === "--gpu-adapter") opts.gpuAdapter = next();
    else if (arg === "--width") opts.width = Number(next());
    else if (arg === "--height") opts.height = Number(next());
    else if (arg === "--dpr") opts.dpr = Number(next());
    else if (arg === "--out") opts.out = path.resolve(next());
    else if (arg === "--screenshot-dir") opts.screenshotDir = path.resolve(next());
    else if (arg === "--report") opts.report = path.resolve(next());
    else if (arg === "--skip-pixels") opts.skipPixels = true;
    else if (arg === "--no-reference") opts.noReference = true;
    else if (arg === "--max-channel-delta") opts.maxChannelDelta = Number(next());
    else if (arg === "--max-diff-ratio") opts.maxDiffRatio = Number(next());
    else if (arg === "--geometry-tolerance") opts.geometryTolerancePx = Number(next());
    else if (arg === "--timeout-ms") opts.timeoutMs = Number(next());
    else if (arg === "--strict") opts.strict = true;
    else if (arg === "--no-strict") opts.strict = false;
    else throw new Error(`Unknown option: ${arg}`);
  }

  if (opts.engines === null) {
    opts.engines = opts.compactBin ? ["chromium", "v8", "compact"] : ["chromium", "v8"];
  }
  for (const eng of opts.engines) {
    if (!ALL_ENGINES.includes(eng)) {
      throw new Error(`Unknown engine "${eng}" (allowed: ${ALL_ENGINES.join(", ")})`);
    }
  }
  for (const f of opts.fixtures) {
    if (!FIXTURE_IDS.includes(f)) {
      throw new Error(`Unknown fixture "${f}" (allowed: ${FIXTURE_IDS.join(", ")})`);
    }
  }
  for (const dimension of ["width", "height"]) {
    if (!Number.isSafeInteger(opts[dimension]) || opts[dimension] <= 0) {
      throw new Error(`--${dimension} must be a positive integer`);
    }
  }
  if (!Number.isFinite(opts.dpr) || opts.dpr <= 0) throw new Error("--dpr must be finite and positive");
  if (!["auto", "source", "bytecode"].includes(opts.compactMode)) {
    throw new Error(`Invalid --compact-mode "${opts.compactMode}" (expected auto|source|bytecode)`);
  }
  return opts;
}

/**
 * Companion 640x580 viewport-resize verification for V8 on apps/virtual-list
 * (when oxreact-runtime --headless --test-control lacks window.resize RPC).
 */
async function runV8CompanionResizedVirtualList({
  distDir,
  packPath,
  runtimeBin,
  gpuAdapter,
  outDir,
  skipPixels,
  pixelTolerance,
  geometryTolerancePx,
  timeoutMs,
  runChromiumRef,
}) {
  const resizedViewport = FIXTURE_SPECS["virtual-list"].resizedViewport;
  const shotDirV8 = path.join(outDir, "screenshots", "virtual-list", "v8-companion-resized");
  const shotDirChrom = path.join(outDir, "screenshots", "virtual-list", "chromium-companion-resized");
  const buildCompanionSteps = (shotDir) => {
    const steps = [
      {
        id: "companion-jump-near-end",
        kind: "action",
        step: {
          eval: `(() => {
            const el = document.querySelector('[data-testid="scroll-container"]');
            if (!el) throw new Error('missing scroll-container');
            el.scrollTop = 398000;
            el.dispatchEvent(new Event('scroll'));
            return Math.round(el.scrollTop);
          })()`,
        },
      },
      { id: "companion-settle", kind: "action", step: { wait: 80 } },
      {
        id: "companion-resized-state",
        checkpoint: "companion-viewport-resized",
        kind: "state",
        step: {
          eval: `(() => {
            const scroller = document.querySelector('[data-testid="scroll-container"]');
            const sr = scroller ? scroller.getBoundingClientRect() : null;
            const rows = Array.from(document.querySelectorAll('[data-testid="virtual-row"]'));
            const indices = rows.map((el) => Number(el.getAttribute('data-index')));
            return {
              viewport: { width: Math.round(window.innerWidth), height: Math.round(window.innerHeight) },
              scrollerRect: sr ? { x: Math.round(sr.x), y: Math.round(sr.y), width: Math.round(sr.width), height: Math.round(sr.height) } : null,
              scrollTop: scroller ? Math.round(scroller.scrollTop) : null,
              mountedRows: rows.length,
              minIndex: indices.length > 0 ? Math.min(...indices) : -1,
              maxIndex: indices.length > 0 ? Math.max(...indices) : -1,
              firstVisibleRowText: document.querySelector('[data-testid="first-visible-row"]')?.textContent?.trim() ?? null,
            };
          })()`,
        },
      },
    ];
    if (!skipPixels) {
      steps.push({
        id: "companion-resized-shot",
        kind: "screenshot",
        screenshotName: `virtual-list-companion-${resizedViewport.width}x${resizedViewport.height}`,
        step: {
          screenshot: path.join(
            shotDir,
            `virtual-list-companion-${resizedViewport.width}x${resizedViewport.height}.png`,
          ),
        },
      });
    }
    return steps;
  };

  const v8Steps = buildCompanionSteps(shotDirV8);
  const v8Run = await runV8Trace({
    runtimeBin,
    packPath,
    annotatedSteps: v8Steps,
    viewport: resizedViewport,
    gpuAdapter,
    timeoutMs,
  });

  const v8State = v8Run.results[2];
  const invariantsPass = Boolean(
    v8Run.shutdown &&
      !v8Run.error &&
      v8State &&
      v8State.viewport?.width === resizedViewport.width &&
      v8State.viewport?.height === resizedViewport.height &&
      v8State.scrollerRect?.width <= 600 &&
      v8State.mountedRows > 0 &&
      v8State.mountedRows < 60 &&
      v8State.maxIndex >= 9950,
  );

  let comparison = null;
  if (runChromiumRef) {
    const chromSteps = buildCompanionSteps(shotDirChrom);
    const chromRun = await runChromiumTrace({
      distDir,
      annotatedSteps: chromSteps,
      viewport: resizedViewport,
      timeoutMs,
    });
    comparison = compareEngineRuns(
      "virtual-list",
      chromSteps,
      chromRun,
      v8Run,
      {
        pixelTolerance,
        geometryTolerancePx,
        diffDir: path.join(outDir, "diffs", "virtual-list", "v8_companion_vs_chromium"),
        skipPixels,
      },
    );
  }

  return {
    viewport: resizedViewport,
    pass: invariantsPass && (comparison ? comparison.pass : true),
    v8State,
    v8Error: v8Run.error,
    comparison,
  };
}

/**
 * Companion 640x580 viewport-resize verification for V8 on interaction-a11y
 * (when oxreact-runtime --headless --test-control lacks live window.resize RPC).
 */
async function runV8CompanionResizedInteractionA11y({
  distDir,
  packPath,
  runtimeBin,
  gpuAdapter,
  outDir,
  skipPixels,
  pixelTolerance,
  geometryTolerancePx,
  timeoutMs,
  runChromiumRef,
}) {
  const resizedViewport = FIXTURE_SPECS["interaction-a11y"].resizedViewport;
  const shotDirV8 = path.join(outDir, "screenshots", "interaction-a11y", "v8-companion-resized");
  const shotDirChrom = path.join(outDir, "screenshots", "interaction-a11y", "chromium-companion-resized");
  const buildCompanionSteps = (shotDir) => {
    const steps = [
      {
        id: "companion-resized-state",
        checkpoint: "companion-viewport-resized",
        kind: "state",
        step: {
          eval: `(() => {
            const card = document.querySelector('.card')?.getBoundingClientRect();
            const banner = document.querySelector('[data-testid="present-banner"]')?.getBoundingClientRect();
            return {
              viewport: { width: Math.round(window.innerWidth), height: Math.round(window.innerHeight) },
              rects: {
                card: card ? { x: Math.round(card.x), y: Math.round(card.y), width: Math.round(card.width), height: Math.round(card.height) } : null,
                banner: banner ? { x: Math.round(banner.x), y: Math.round(banner.y), width: Math.round(banner.width), height: Math.round(banner.height) } : null,
              },
              bannerText: document.querySelector('[data-testid="present-banner"]')?.textContent?.trim() ?? null,
            };
          })()`,
        },
      },
    ];
    if (!skipPixels) {
      steps.push({
        id: "companion-resized-shot",
        kind: "screenshot",
        screenshotName: `interaction-a11y-companion-${resizedViewport.width}x${resizedViewport.height}`,
        step: {
          screenshot: path.join(
            shotDir,
            `interaction-a11y-companion-${resizedViewport.width}x${resizedViewport.height}.png`,
          ),
        },
      });
    }
    return steps;
  };

  const v8Steps = buildCompanionSteps(shotDirV8);
  const v8Run = await runV8Trace({
    runtimeBin,
    packPath,
    annotatedSteps: v8Steps,
    viewport: resizedViewport,
    gpuAdapter,
    timeoutMs,
  });

  const v8State = v8Run.results[0];
  const invariantsPass = Boolean(
    v8Run.shutdown &&
      !v8Run.error &&
      v8State &&
      v8State.viewport?.width === resizedViewport.width &&
      v8State.viewport?.height === resizedViewport.height &&
      v8State.rects?.card?.width <= resizedViewport.width - 30 &&
      v8State.rects?.banner?.width > 0 &&
      v8State.bannerText === "Standby",
  );

  let comparison = null;
  if (runChromiumRef) {
    const chromSteps = buildCompanionSteps(shotDirChrom);
    const chromRun = await runChromiumTrace({
      distDir,
      annotatedSteps: chromSteps,
      viewport: resizedViewport,
      timeoutMs,
    });
    comparison = compareEngineRuns(
      "interaction-a11y",
      chromSteps,
      chromRun,
      v8Run,
      {
        pixelTolerance,
        geometryTolerancePx,
        diffDir: path.join(outDir, "diffs", "interaction-a11y", "v8_companion_vs_chromium"),
        skipPixels,
      },
    );
  }

  return {
    viewport: resizedViewport,
    pass: invariantsPass && (comparison ? comparison.pass : true),
    v8State,
    v8Error: v8Run.error,
    comparison,
  };
}

/**
 * Runs the full cross-engine trace suite and writes `report.json`,
 * `accessibility.json` (release-gate-ready), and `summary.md`.
 */
export async function runTraceSuite(opts) {
  const timestamp = new Date().toISOString().replace(/[:.]/g, "-");
  const outDir = opts.out ?? path.join(REPO_ROOT, "target/aot/traces", `run-${timestamp}`);
  const workDir = path.join(outDir, "work");
  fs.mkdirSync(outDir, { recursive: true });
  fs.mkdirSync(workDir, { recursive: true });

  const viewport = { width: opts.width, height: opts.height, dpr: opts.dpr };
  const pixelTolerance = {
    maxChannelDelta: opts.maxChannelDelta,
    maxDiffRatio: opts.maxDiffRatio,
  };
  const environment = collectEnvironment();
  const blockers = [];

  const binaries = {
    oxreact: inspectBinary(opts.oxreactBin, { required: false }),
    v8: opts.engines.includes("v8")
      ? { ...inspectBinary(opts.runtimeBin, { required: false }), engine: "v8" }
      : null,
    compact: null,
  };

  let compactAvailable = false;
  if (opts.engines.includes("compact")) {
    if (!opts.compactBin || !fs.existsSync(opts.compactBin)) {
      blockers.push(
        `compact engine requested but binary not found (checked ${opts.compactBin ?? "OXREACT_COMPACT_BIN / target/{dist,debug}/oxreact-compact"})`,
      );
    } else {
      try {
        binaries.compact = await probeCompactDescriptor(opts.compactBin, {
          timeoutMs: Math.min(opts.timeoutMs, 15_000),
        });
        compactAvailable = true;
      } catch (err) {
        blockers.push(`compact descriptor verification failed: ${err?.message ?? String(err)}`);
      }
    }
  }

  if (opts.engines.includes("v8") && !binaries.v8?.path) {
    blockers.push(`v8 runtime binary not found at ${opts.runtimeBin}`);
  }
  if ((opts.engines.includes("v8") || opts.engines.includes("compact")) && !binaries.oxreact?.path) {
    blockers.push(`oxreact CLI binary not found at ${opts.oxreactBin}`);
  }

  const fixturesReport = {};

  for (const fixtureId of opts.fixtures) {
    const spec = FIXTURE_SPECS[fixtureId];
    let built;
    try {
      built = buildAndPackFixture(fixtureId, {
        workDir,
        oxreactBin: opts.oxreactBin,
        timeoutMs: opts.timeoutMs,
      });
    } catch (err) {
      fixturesReport[fixtureId] = {
        pass: false,
        sourceDir: spec.sourceDir,
        milestones: spec.milestones,
        error: `Build/pack failed: ${err?.message ?? String(err)}`,
        runs: {},
        comparisons: {},
      };
      continue;
    }

    // M6 artifact guard: confirm virtual-list pack never embeds a 10,000-row static snapshot.
    const packAssertions = [];
    if (fixtureId === "virtual-list") {
      const records = built.pack.documentRecords;
      const binBytes = built.pack.documentBinBytes;
      const smallInitialDoc =
        records !== null && records <= 256 && binBytes !== null && binBytes <= 16_384;
      packAssertions.push({
        name: "virtual-list.pack.noTenThousandRowSnapshot",
        pass: smallInitialDoc,
        ...(smallInitialDoc
          ? {}
          : {
              detail: `expected initial document.bin <= 256 records and <= 16384 bytes, got records=${records}, bytes=${binBytes}`,
            }),
      });
    }

    const runs = {};
    const stepCatalogByEngine = {};

    // 1. Pinned Chromium reference
    if (opts.engines.includes("chromium")) {
      const shotDir = path.join(outDir, "screenshots", fixtureId, "chromium");
      const steps = spec.buildSteps({ screenshotDir: shotDir, skipPixels: opts.skipPixels });
      stepCatalogByEngine.chromium = steps;
      const run = await runChromiumTrace({
        distDir: built.distDir,
        annotatedSteps: steps,
        viewport,
        timeoutMs: opts.timeoutMs,
      });
      const evalRes = evaluateFixtureRun(fixtureId, steps, run);
      runs.chromium = {
        pass: evalRes.pass,
        supportedChecksPass: evalRes.supportedChecksPass,
        unsupportedCount: evalRes.unsupportedCount,
        hardFailureCount: evalRes.hardFailureCount,
        ...run,
        assertionsPassed: evalRes.passedCount,
        assertionsTotal: evalRes.totalCount,
        firstFailure: evalRes.firstFailure,
        assertions: evalRes.assertions,
      };
    }

    // 2. V8 reference (`oxreact-runtime --headless --test-control`)
    if (opts.engines.includes("v8")) {
      const shotDir = path.join(outDir, "screenshots", fixtureId, "v8");
      const steps = spec.buildSteps({ screenshotDir: shotDir, skipPixels: opts.skipPixels });
      stepCatalogByEngine.v8 = steps;
      if (!binaries.v8?.path) {
        runs.v8 = {
          pass: false,
          engine: "v8",
          error: `V8 runtime binary not found at ${opts.runtimeBin}`,
          shutdown: false,
          results: [],
          screenshots: {},
        };
      } else {
        const run = await runV8Trace({
          runtimeBin: binaries.v8.path,
          packPath: built.pack.path,
          annotatedSteps: steps,
          viewport,
          gpuAdapter: opts.gpuAdapter,
          timeoutMs: opts.timeoutMs,
        });
        const evalRes = evaluateFixtureRun(fixtureId, steps, run);
        let companionResized = null;
        if (fixtureId === "virtual-list" && run.capabilities?.liveViewportResize === false) {
          companionResized = await runV8CompanionResizedVirtualList({
            distDir: built.distDir,
            packPath: built.pack.path,
            runtimeBin: binaries.v8.path,
            gpuAdapter: opts.gpuAdapter,
            outDir,
            skipPixels: opts.skipPixels,
            pixelTolerance,
            geometryTolerancePx: opts.geometryTolerancePx,
            timeoutMs: opts.timeoutMs,
            runChromiumRef: opts.engines.includes("chromium") && !opts.noReference,
          });
        } else if (fixtureId === "interaction-a11y" && run.capabilities?.liveViewportResize === false) {
          companionResized = await runV8CompanionResizedInteractionA11y({
            distDir: built.distDir,
            packPath: built.pack.path,
            runtimeBin: binaries.v8.path,
            gpuAdapter: opts.gpuAdapter,
            outDir,
            skipPixels: opts.skipPixels,
            pixelTolerance,
            geometryTolerancePx: opts.geometryTolerancePx,
            timeoutMs: opts.timeoutMs,
            runChromiumRef: opts.engines.includes("chromium") && !opts.noReference,
          });
        }
        runs.v8 = {
          pass: evalRes.pass && (companionResized ? companionResized.pass : true),
          supportedChecksPass: evalRes.supportedChecksPass && (companionResized ? companionResized.pass : true),
          unsupportedCount: evalRes.unsupportedCount,
          hardFailureCount: evalRes.hardFailureCount,
          ...run,
          assertionsPassed: evalRes.passedCount,
          assertionsTotal: evalRes.totalCount,
          firstFailure: evalRes.firstFailure,
          assertions: evalRes.assertions,
          ...(companionResized ? { companionViewportResize: companionResized } : {}),
        };
      }
    }

    // 3. Compact runtime (`oxreact-compact`: batch `--trace` for batch fixtures, `--test-control` for control fixtures)
    if (opts.engines.includes("compact")) {
      const shotDir = path.join(outDir, "screenshots", fixtureId, "compact");
      const steps = spec.buildSteps({ screenshotDir: shotDir, skipPixels: opts.skipPixels });
      stepCatalogByEngine.compact = steps;
      const traceFilePath = path.join(outDir, "traces", `${fixtureId}.compact-trace.json`);

      if (!compactAvailable) {
        if (spec.transport !== "control") {
          fs.mkdirSync(path.dirname(traceFilePath), { recursive: true });
          fs.writeFileSync(traceFilePath, `${JSON.stringify(steps.map((s) => s.step), null, 2)}\n`);
        }
        runs.compact = {
          pass: false,
          engine: "quickjs-ng",
          blocked: true,
          ...(spec.transport !== "control" ? { traceFilePath } : {}),
          error: blockers.find((b) => b.startsWith("compact")) ?? "compact binary unavailable",
          shutdown: false,
          results: [],
          screenshots: {},
        };
      } else {
        let compactExe = binaries.compact.path;
        let packForCompact = built.pack.path;
        let compactPackMeta = built.pack;
        let bytecodeBuildMs = null;

        if (opts.compactPack && opts.fixtures.length === 1) {
          packForCompact = opts.compactPack;
          compactPackMeta = inspectPackFile(packForCompact, {
            oxreactBin: opts.oxreactBin,
            timeoutMs: opts.timeoutMs,
          });
        } else if (opts.compactMode === "bytecode") {
          const bc = buildCompactBytecodeArtifact(fixtureId, {
            distDir: built.distDir,
            workDir,
            oxreactBin: opts.oxreactBin,
            compactBin: binaries.compact.path,
            timeoutMs: opts.timeoutMs,
          });
          compactExe = bc.executablePath;
          packForCompact = bc.executablePath;
          compactPackMeta = bc.pack;
          bytecodeBuildMs = bc.bytecodeBuildMs;
        }

        const run =
          spec.transport === "control"
            ? await runCompactControlTrace({
                compactBin: compactExe,
                packPath: packForCompact,
                annotatedSteps: steps,
                viewport,
                gpuAdapter: opts.gpuAdapter,
                timeoutMs: opts.timeoutMs,
              })
            : await runCompactTrace({
                compactBin: compactExe,
                packPath: packForCompact,
                annotatedSteps: steps,
                traceFilePath,
                viewport,
                compactMode: opts.compactMode,
                gpuAdapter: opts.gpuAdapter,
                timeoutMs: opts.timeoutMs,
              });

        const evalRes = evaluateFixtureRun(fixtureId, steps, run);
        runs.compact = {
          pass: evalRes.pass,
          supportedChecksPass: evalRes.supportedChecksPass,
          unsupportedCount: evalRes.unsupportedCount,
          hardFailureCount: evalRes.hardFailureCount,
          ...(spec.transport !== "control" ? { traceFilePath } : {}),
          compactMode: opts.compactMode,
          ...(bytecodeBuildMs !== null ? { bytecodeBuildMs } : {}),
          pack: compactPackMeta,
          ...run,
          assertionsPassed: evalRes.passedCount,
          assertionsTotal: evalRes.totalCount,
          firstFailure: evalRes.firstFailure,
          assertions: evalRes.assertions,
        };
      }
    }

    // Cross-engine comparisons (ordered results, geometry, focus/a11y, first-present, pixels).
    const comparisons = {};
    if (!opts.noReference && runs.chromium) {
      if (runs.v8 && !runs.v8.error) {
        comparisons.v8_vs_chromium = compareEngineRuns(
          fixtureId,
          stepCatalogByEngine.chromium,
          runs.chromium,
          runs.v8,
          {
            pixelTolerance,
            geometryTolerancePx: opts.geometryTolerancePx,
            diffDir: path.join(outDir, "diffs", fixtureId, "v8_vs_chromium"),
            skipPixels: opts.skipPixels,
          },
        );
      }
      if (runs.compact && !runs.compact.blocked && !runs.compact.error) {
        comparisons.compact_vs_chromium = compareEngineRuns(
          fixtureId,
          stepCatalogByEngine.chromium,
          runs.chromium,
          runs.compact,
          {
            pixelTolerance,
            geometryTolerancePx: opts.geometryTolerancePx,
            diffDir: path.join(outDir, "diffs", fixtureId, "compact_vs_chromium"),
            skipPixels: opts.skipPixels,
          },
        );
      }
    }
    if (runs.v8 && !runs.v8.error && runs.compact && !runs.compact.blocked && !runs.compact.error) {
      comparisons.compact_vs_v8 = compareEngineRuns(
        fixtureId,
        stepCatalogByEngine.v8,
        runs.v8,
        runs.compact,
        {
          pixelTolerance,
          geometryTolerancePx: opts.geometryTolerancePx,
          diffDir: path.join(outDir, "diffs", fixtureId, "compact_vs_v8"),
          skipPixels: opts.skipPixels,
        },
      );
    }

    // Check the requested CSS size even if all engines fell back to the same
    // default. The first step of each canonical script records this viewport.
    const inputErrors = [];
    for (const [engine, run] of Object.entries(runs)) {
      if (run.error || run.blocked) continue;
      const actual = run.results[0]?.viewport;
      if (actual?.width !== viewport.width || actual?.height !== viewport.height) {
        inputErrors.push(`${engine}: expected ${viewport.width}x${viewport.height}, got ${JSON.stringify(actual)}`);
      }
    }
    if (runs.compact?.pack && opts.compactMode !== "auto" &&
        runs.compact.pack.bytecodeManifest !== (opts.compactMode === "bytecode")) {
      inputErrors.push(`compact pack does not match requested ${opts.compactMode} mode`);
    }
    if (built.fonts.policy === "fixture") {
      try {
        verifyFixtureFonts(built.fonts, built.pack, runs.chromium?.renderedFonts);
        if (runs.compact?.pack) verifyFixtureFonts(built.fonts, runs.compact.pack);
        packAssertions.push({ name: "fixture.fonts", pass: true });
      } catch (error) {
        packAssertions.push({ name: "fixture.fonts", pass: false, detail: error.message });
        inputErrors.push(error.message);
      }
    }
    for (const message of inputErrors) blockers.push(`${fixtureId}: ${message}`);
    const packPass = packAssertions.every((a) => a.pass);
    const runsPass = Object.values(runs).every((r) => r.pass);
    const comparisonsPass = Object.values(comparisons).every((c) => c.pass);

    fixturesReport[fixtureId] = {
      pass: packPass && runsPass && comparisonsPass && inputErrors.length === 0,
      inputErrors,
      sourceDir: spec.sourceDir,
      unmodifiedUpstream: spec.unmodifiedUpstream,
      fonts: built.fonts,
      transport: spec.transport ?? "batch-or-control",
      milestones: spec.milestones,
      pack: built.pack,
      packAssertions,
      timings: built.timings,
      runs,
      comparisons,
    };
  }

  const generatedAt = new Date().toISOString();
  const accessibilityAndInput = buildAccessibilityEvidence({
    generatedAt,
    variant: opts.variant,
    environment,
    binaries,
    viewport,
    pixelTolerance,
    pixelChecks: opts.skipPixels ? "skipped" : "enabled",
    noReference: opts.noReference,
    fixtures: fixturesReport,
    enginesRequested: opts.engines,
    blockers,
  });

  const fixtureEntries = Object.values(fixturesReport);
  const fixturesPassed = fixtureEntries.filter((f) => f.pass).length;
  const allPass = fixturesPassed === fixtureEntries.length && blockers.length === 0;

  const report = {
    schemaVersion: 1,
    generatedAt,
    platform: environment.platformId,
    variant: opts.variant,
    ok: allPass && accessibilityAndInput.ok,
    status: allPass && accessibilityAndInput.ok
      ? "passing"
      : accessibilityAndInput.verdict === "blocked" && blockers.length === 0 && fixtureEntries.every((f) => Object.values(f.runs ?? {}).every((r) => r.supportedChecksPass !== false))
        ? "blocked"
        : "failing",
    verdict: allPass && accessibilityAndInput.ok
      ? "pass"
      : accessibilityAndInput.verdict === "blocked" && blockers.length === 0 && fixtureEntries.every((f) => Object.values(f.runs ?? {}).every((r) => r.supportedChecksPass !== false))
        ? "blocked"
        : "fail",
    gitRevision: environment.gitRevision,
    environment,
    chromium: environment.chromium,
    viewport,
    pixelTolerance,
    pixelChecks: opts.skipPixels ? "skipped" : "enabled",
    geometryTolerancePx: opts.geometryTolerancePx,
    binaries,
    fixtures: fixturesReport,
    accessibilityAndInput,
    unsupportedCapabilities: accessibilityAndInput.unsupportedCapabilities,
    stageTimings: accessibilityAndInput.stageTimings,
    summary: {
      pass: allPass,
      acceptancePassed: allPass && !opts.skipPixels && accessibilityAndInput.ok,
      releaseGateVerdict: accessibilityAndInput.verdict,
      fixturesPassed,
      fixturesTotal: fixtureEntries.length,
      enginesRequested: opts.engines,
      blockers,
    },
  };

  const reportPath = path.join(outDir, "report.json");
  fs.writeFileSync(reportPath, `${JSON.stringify(report, null, 2)}\n`);
  const accessibilityPath = path.join(outDir, "accessibility.json");
  fs.writeFileSync(accessibilityPath, `${JSON.stringify(accessibilityAndInput, null, 2)}\n`);
  const summaryPath = path.join(outDir, "summary.md");
  fs.writeFileSync(summaryPath, formatSummaryMarkdown(report, outDir));

  return { report, outDir, reportPath, accessibilityPath, summaryPath };
}

function formatSummaryMarkdown(report, outDir) {
  const lines = [
    "# OxReact AOT Interaction Trace Acceptance Evidence",
    "",
    `- Generated: \`${report.generatedAt}\``,
    `- Platform: \`${report.platform ?? "unknown"}\``,
    `- Git revision: \`${report.gitRevision ?? "unknown"}\``,
    `- Chromium: \`${report.chromium?.version ?? "unknown"}\` (rev \`${report.chromium?.revision ?? "?"}\`)`,
    `- Viewport: \`${report.viewport.width}x${report.viewport.height}@${report.viewport.dpr}x\``,
    `- Pixel tolerance: \`maxChannelDelta=${report.pixelTolerance.maxChannelDelta}, maxDiffRatio=${report.pixelTolerance.maxDiffRatio}\` (${report.pixelChecks})`,
    `- Overall suite pass: **${report.summary.pass ? "PASS" : "FAIL"}** (${report.summary.fixturesPassed}/${report.summary.fixturesTotal} fixtures)`,
    `- Release-gate accessibility/input verdict: **${String(report.accessibilityAndInput?.verdict ?? "unknown").toUpperCase()}** (\`accessibility.json\`)`,
    `- Output directory: \`${outDir}\``,
    "",
  ];
  if (report.summary.blockers.length > 0) {
    lines.push("## Blockers", "");
    for (const b of report.summary.blockers) lines.push(`- ${b}`);
    lines.push("");
  }
  if (report.unsupportedCapabilities?.length > 0) {
    lines.push("## Unsupported Host Capabilities (Honest Diagnostics)", "");
    for (const u of report.unsupportedCapabilities) {
      lines.push(`- \`${u.fixtureId}\` (${u.engine}): RPC \`${u.rpc}\` at step ${u.stepIndex} (\`${u.stepId}\`) — ${u.hostError}`);
    }
    lines.push("");
  }
  lines.push("## Fixtures", "");
  lines.push("| Fixture | Milestones | Status | Runs | Comparisons |");
  lines.push("| --- | --- | --- | --- | --- |");
  for (const [id, fx] of Object.entries(report.fixtures)) {
    const runText = Object.entries(fx.runs ?? {})
      .map(([e, r]) => {
        const tag = r.pass ? "PASS" : r.blocked ? "BLOCKED" : r.supportedChecksPass ? "UNSUPPORTED" : "FAIL";
        const extra = r.unsupportedCount ? `,unsup=${r.unsupportedCount}` : "";
        return `${e}:${tag}(${r.assertionsPassed ?? 0}/${r.assertionsTotal ?? 0}${extra})`;
      })
      .join(", ");
    const cmpText =
      Object.entries(fx.comparisons ?? {})
        .map(([k, c]) => {
          const px = c.pixels?.length
            ? ` px=${c.pixels.filter((p) => p.pass).length}/${c.pixels.length}`
            : "";
          return `${k}:${c.pass ? "PASS" : "FAIL"}${px}`;
        })
        .join(", ") || "—";
    lines.push(`| \`${id}\` | ${(fx.milestones ?? []).join(",")} | **${fx.pass ? "PASS" : "FAIL"}** | ${runText} | ${cmpText} |`);
  }
  lines.push("");
  if (report.accessibilityAndInput?.categories) {
    lines.push("## Release-Gate Accessibility & Input Categories", "");
    lines.push("| Category | Status | Passed | Failed | Unsupported |");
    lines.push("| --- | --- | ---: | ---: | ---: |");
    for (const [catName, cat] of Object.entries(report.accessibilityAndInput.categories)) {
      lines.push(`| \`${catName}\` | **${cat.status.toUpperCase()}** | ${cat.passed}/${cat.total} | ${cat.failed} | ${cat.unsupported} |`);
    }
    lines.push("");
  }
  return `${lines.join("\n")}\n`;
}

function emitTraceCommand(opts) {
  if (!opts.fixture || !FIXTURE_SPECS[opts.fixture]) {
    throw new Error(`--fixture must be one of: ${FIXTURE_IDS.join(", ")}`);
  }
  if (!opts.out) {
    throw new Error("--out <trace.json> is required for emit-trace");
  }
  const spec = FIXTURE_SPECS[opts.fixture];
  const annotated = spec.buildSteps({
    screenshotDir: opts.screenshotDir,
    skipPixels: !opts.screenshotDir,
  });
  const rawSteps = annotated.map((s) => s.step);
  const check = validateTraceSteps(rawSteps, { allowInteractive: spec.transport === "control" });
  if (!check.valid) {
    throw new Error(`Internal trace validation failed: ${check.errors.join("; ")}`);
  }
  fs.mkdirSync(path.dirname(opts.out), { recursive: true });
  fs.writeFileSync(opts.out, `${JSON.stringify(rawSteps, null, 2)}\n`);
  console.log(JSON.stringify({ fixture: opts.fixture, transport: spec.transport, stepCount: rawSteps.length, out: opts.out }));
}

function validateReportCommand(opts) {
  if (!opts.report) {
    throw new Error("--report <report.json> is required for validate-report");
  }
  const data = JSON.parse(fs.readFileSync(opts.report, "utf8"));
  const res = validateAcceptanceReport(data);
  console.log(JSON.stringify({ report: opts.report, ...res }, null, 2));
  if (!res.valid) process.exit(1);
}

function validateAccessibilityCommand(opts) {
  if (!opts.report) {
    throw new Error("--report <accessibility.json> is required for validate-accessibility");
  }
  const data = JSON.parse(fs.readFileSync(opts.report, "utf8"));
  const res = validateAccessibilityEvidence(data);
  console.log(JSON.stringify({ report: opts.report, ...res }, null, 2));
  if (!res.valid) process.exit(1);
}

const isMain = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  try {
    const opts = parseCliArgs(process.argv.slice(2));
    if (opts.help) {
      printUsage();
      process.exit(0);
    }
    if (opts.command === "emit-trace") {
      emitTraceCommand(opts);
    } else if (opts.command === "validate-report") {
      validateReportCommand(opts);
    } else if (opts.command === "validate-accessibility") {
      validateAccessibilityCommand(opts);
    } else if (opts.command === "run") {
      const { report, reportPath, accessibilityPath, summaryPath } = await runTraceSuite(opts);
      for (const [id, fx] of Object.entries(report.fixtures)) {
        const runs = Object.entries(fx.runs ?? {})
          .map(([k, r]) => {
            const status = r.pass ? "PASS" : r.blocked ? "BLOCKED" : r.supportedChecksPass ? "UNSUPPORTED" : "FAIL";
            const extra = r.unsupportedCount ? `,unsup=${r.unsupportedCount}` : "";
            return `${k}:${status}(${r.assertionsPassed ?? 0}/${r.assertionsTotal ?? 0}${extra}${r.firstFailure ? ` firstFail=${r.firstFailure.name}` : ""}${r.error ? ` err=${r.error}` : ""})`;
          })
          .join(" | ");
        const cmps = Object.entries(fx.comparisons ?? {})
          .map(([k, c]) => {
            const shots = (c.pixels ?? [])
              .map((p) => `${p.name}:${p.pass ? "PASS" : "FAIL"}${p.diffRatio !== undefined ? `(${(p.diffRatio * 100).toFixed(3)}%)` : ""}`)
              .join(",");
            return `${k}:${c.pass ? "PASS" : "FAIL"}${shots ? `[${shots}]` : ""}${c.firstDivergence ? ` firstDiv=${c.firstDivergence.kind}@${c.firstDivergence.checkpoint}:${c.firstDivergence.detail}` : ""}`;
          })
          .join(" | ");
        console.log(`trace/${id}: ${fx.pass ? "PASS" : "FAIL"} | ${runs}${cmps ? ` || ${cmps}` : ""}`);
      }
      console.log(
        `release-gate accessibility.json: verdict=${report.accessibilityAndInput.verdict} (ok=${report.accessibilityAndInput.ok}, unsupported=${report.unsupportedCapabilities.length})`,
      );
      if (report.summary.blockers.length > 0) {
        console.error(`Blockers:\n  - ${report.summary.blockers.join("\n  - ")}`);
      }
      console.log(`Evidence written to: ${reportPath} | ${accessibilityPath} | ${summaryPath}`);
      if (opts.strict && !report.summary.pass) {
        process.exit(1);
      }
    } else {
      throw new Error(`Unknown command "${opts.command}"`);
    }
  } catch (err) {
    console.error(`ERROR: ${err?.message ?? err}`);
    process.exit(1);
  }
}
