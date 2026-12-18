#!/usr/bin/env node
// SPDX-License-Identifier: MIT
// M3/M8 compatibility matrix runner for OxReact (V8 reference and experimental
// QuickJS-ng compact runtime).
//
// Subcommands:
//   run        Run selected compatibility matrix lanes with isolated outputs (default)
//   verify     Inspect & verify selected runtime, CLI binary, and environment pin only
//   inventory  Emit React 18/19, WPT, app/library/Workbench/frames/Excalidraw inventory
//   negatives  Run wrong-runtime and pack/AOT corruption negative checks only
//   evaluate   Re-evaluate M3/M8 gates from an existing --report <report.json>

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { INTERACTIVE_APPS, REACT_APPS } from "../../tests/compat/src/compare-apps.mjs";
import { REACT_VERSIONS, readInventory } from "../../tests/react-dom/versions.mjs";
import {
  ALL_LANE_NAMES,
  LIBRARY_ONLY_APPS,
  runAppsLane,
  runExcalidrawLane,
  runFramesLane,
  runReactInventoryLane,
  runWptCanvasLane,
  runWptDomLane,
  runWptScrollbarsLane,
  runWptUiLane,
} from "./matrix-lanes.mjs";
import { runAllNegatives } from "./matrix-negatives.mjs";
import {
  MATRIX_SCHEMA_VERSION,
  collectKnownExceptions,
  evaluateMatrixGates,
  exitCodeForVerdict,
  extractFirstDivergence,
  renderMatrixSummaryMarkdown,
  snapshotTrackedResults,
  verifyTrackedResultsUnchanged,
} from "./matrix-report.mjs";
import {
  REPO_ROOT,
  VARIANTS,
  collectEnvironmentMetadata,
  inspectOxreactCli,
  inspectRuntimeBinary,
  resolveDefaultOxreactBin,
  resolveDefaultRuntimeBin,
  verifySelectedRuntime,
} from "./matrix-runtime.mjs";

const THIS_FILE = fileURLToPath(import.meta.url);

export const PRESETS = Object.freeze({
  smoke: Object.freeze({
    milestone: "M3",
    lanes: ["react-inventory", "wpt-dom", "react-apps", "frames", "negatives"],
    reactApps: ["counter"],
    executeReact: false,
    executeRuntimeLane: false,
    excalidrawE2e: false,
    excalidrawScenes: false,
    requireComplete: false,
  }),
  m3: Object.freeze({
    milestone: "M3",
    lanes: [
      "react-inventory",
      "wpt-dom",
      "wpt-ui",
      "wpt-canvas",
      "react-apps",
      "interactive-apps",
      "library-apps",
      "workbench",
      "frames",
      "excalidraw",
      "negatives",
    ],
    executeReact: true,
    executeRuntimeLane: false,
    excalidrawE2e: true,
    excalidrawScenes: true,
    requireComplete: false,
  }),
  m8: Object.freeze({
    milestone: "M8",
    lanes: [...ALL_LANE_NAMES],
    executeReact: true,
    executeRuntimeLane: true,
    excalidrawE2e: true,
    excalidrawScenes: true,
    requireComplete: true,
  }),
  full: Object.freeze({
    milestone: "M8",
    lanes: [...ALL_LANE_NAMES],
    executeReact: true,
    executeRuntimeLane: true,
    excalidrawE2e: true,
    excalidrawScenes: true,
    requireComplete: true,
  }),
});

export function parseMatrixArgs(argv) {
  const args = [...argv];
  let command = "run";
  if (args.length > 0 && !args[0].startsWith("-")) {
    command = args.shift();
  }
  const validCommands = new Set(["run", "verify", "inventory", "negatives", "evaluate", "help"]);
  if (!validCommands.has(command)) {
    throw new Error(`Unknown command ${JSON.stringify(command)}; expected one of: ${[...validCommands].join(", ")}`);
  }

  const opts = {
    command,
    preset: "smoke",
    milestone: null,
    lanes: null,
    runtimeKind: "v8",
    variant: null,
    runtimeBin: null,
    compactRuntimeBin: null,
    v8RuntimeBin: null,
    oxreactBin: null,
    expectedRuntimeSha256: null,
    expectedEngine: null,
    requireAbiMarker: true,
    gpuAdapter: process.env.OXREACT_GPU_ADAPTER || "auto",
    lavapipe: false,
    outDir: null,
    reportPath: null,
    reactVersions: null,
    executeReact: null,
    executeRuntimeLane: null,
    reactApps: null,
    libraryApps: null,
    wptFilter: null,
    wptUiEngine: "native",
    wptUiSubset: null,
    wptCanvasEngine: "native",
    wptScrollbarsEngine: "native",
    includeWptIframes: false,
    excalidrawE2e: null,
    excalidrawScenes: null,
    requireComplete: null,
    timeoutMs: 180_000,
    json: false,
  };

  for (let i = 0; i < args.length; i++) {
    const a = args[i];
    const next = () => {
      if (i + 1 >= args.length) throw new Error(`Missing value for ${a}`);
      return args[++i];
    };
    if (a === "--help" || a === "-h") opts.command = "help";
    else if (a === "--preset") opts.preset = next();
    else if (a === "--milestone") opts.milestone = next().toUpperCase();
    else if (a === "--lanes") opts.lanes = next().split(",").map((s) => s.trim()).filter(Boolean);
    else if (a === "--runtime-kind") opts.runtimeKind = next();
    else if (a === "--variant") opts.variant = next().toUpperCase();
    else if (a === "--runtime") opts.runtimeBin = next();
    else if (a === "--v8-runtime") opts.v8RuntimeBin = next();
    else if (a === "--compact-runtime") opts.compactRuntimeBin = next();
    else if (a === "--oxreact-bin") opts.oxreactBin = next();
    else if (a === "--expected-runtime-sha256") opts.expectedRuntimeSha256 = next();
    else if (a === "--expected-engine") opts.expectedEngine = next();
    else if (a === "--no-require-abi-marker") opts.requireAbiMarker = false;
    else if (a === "--gpu-adapter") opts.gpuAdapter = next();
    else if (a === "--lavapipe") opts.lavapipe = true;
    else if (a === "--out") opts.outDir = next();
    else if (a === "--report") opts.reportPath = next();
    else if (a === "--react-versions") opts.reactVersions = next().split(",").map((s) => s.trim()).filter(Boolean);
    else if (a === "--execute-react") opts.executeReact = true;
    else if (a === "--inventory-only-react") opts.executeReact = false;
    else if (a === "--execute-runtime-lane") opts.executeRuntimeLane = true;
    else if (a === "--react-apps") opts.reactApps = next().split(",").map((s) => s.trim()).filter(Boolean);
    else if (a === "--library-apps") opts.libraryApps = next().split(",").map((s) => s.trim()).filter(Boolean);
    else if (a === "--wpt-filter") opts.wptFilter = next();
    else if (a === "--wpt-ui-engine") opts.wptUiEngine = next();
    else if (a === "--wpt-ui-subset") opts.wptUiSubset = next();
    else if (a === "--wpt-canvas-engine") opts.wptCanvasEngine = next();
    else if (a === "--wpt-scrollbars-engine") opts.wptScrollbarsEngine = next();
    else if (a === "--include-wpt-iframes") opts.includeWptIframes = true;
    else if (a === "--skip-excalidraw-e2e") opts.excalidrawE2e = false;
    else if (a === "--skip-excalidraw-scenes") opts.excalidrawScenes = false;
    else if (a === "--run-excalidraw-e2e") opts.excalidrawE2e = true;
    else if (a === "--run-excalidraw-scenes") opts.excalidrawScenes = true;
    else if (a === "--require-complete") opts.requireComplete = true;
    else if (a === "--no-require-complete") opts.requireComplete = false;
    else if (a === "--timeout-ms") {
      const n = Number(next());
      if (!Number.isFinite(n) || n <= 0) throw new Error("--timeout-ms must be a positive number");
      opts.timeoutMs = n;
    } else if (a === "--json") opts.json = true;
    else throw new Error(`Unknown option: ${a}`);
  }

  if (!PRESETS[opts.preset]) {
    throw new Error(`Unknown preset ${JSON.stringify(opts.preset)}; expected one of: ${Object.keys(PRESETS).join(", ")}`);
  }
  if (!["v8", "compact"].includes(opts.runtimeKind)) {
    throw new Error(`Unknown --runtime-kind ${JSON.stringify(opts.runtimeKind)}; expected "v8" or "compact"`);
  }
  opts.variant ??= opts.runtimeKind === "compact" ? "C" : "A";
  if (!VARIANTS[opts.variant]) {
    throw new Error(`Unknown --variant ${JSON.stringify(opts.variant)}; expected one of: ${Object.keys(VARIANTS).join(", ")}`);
  }
  const presetSpec = PRESETS[opts.preset];
  opts.milestone ??= presetSpec.milestone;
  if (!["M3", "M8"].includes(opts.milestone)) {
    throw new Error(`Unknown --milestone ${JSON.stringify(opts.milestone)}; expected M3 or M8`);
  }
  if (opts.lanes) {
    for (const lane of opts.lanes) {
      if (!ALL_LANE_NAMES.includes(lane)) {
        throw new Error(`Unknown lane ${JSON.stringify(lane)}; expected one of: ${ALL_LANE_NAMES.join(", ")}`);
      }
    }
  } else {
    opts.lanes = [...presetSpec.lanes];
  }
  opts.executeReact ??= presetSpec.executeReact;
  opts.executeRuntimeLane ??= presetSpec.executeRuntimeLane;
  opts.excalidrawE2e ??= presetSpec.excalidrawE2e;
  opts.excalidrawScenes ??= presetSpec.excalidrawScenes;
  opts.requireComplete ??= presetSpec.requireComplete;
  opts.reactApps ??= presetSpec.reactApps ?? Object.keys(REACT_APPS);
  opts.libraryApps ??= [...LIBRARY_ONLY_APPS];
  opts.reactVersions ??= Object.keys(REACT_VERSIONS);
  opts.oxreactBin = path.resolve(opts.oxreactBin ?? resolveDefaultOxreactBin(REPO_ROOT));
  opts.runtimeBin = path.resolve(opts.runtimeBin ?? resolveDefaultRuntimeBin(opts.runtimeKind, REPO_ROOT));
  opts.v8RuntimeBin = path.resolve(
    opts.v8RuntimeBin ?? (opts.runtimeKind === "v8" ? opts.runtimeBin : resolveDefaultRuntimeBin("v8", REPO_ROOT)),
  );
  opts.compactRuntimeBin = path.resolve(
    opts.compactRuntimeBin ?? (opts.runtimeKind === "compact" ? opts.runtimeBin : resolveDefaultRuntimeBin("compact", REPO_ROOT)),
  );

  const stamp = new Date().toISOString().replace(/[:.]/g, "-");
  opts.outDir = path.resolve(opts.outDir ?? path.join(REPO_ROOT, "target/aot/matrix", `${opts.preset}-${opts.runtimeKind}-${stamp}`));
  return opts;
}

/**
 * Builds a read-only inventory snapshot across React 18/19, WPT, Apps,
 * Library apps, Workbench, Frames, and Excalidraw.
 */
export function buildMatrixInventory(repoRoot = REPO_ROOT) {
  const react = {};
  for (const version of Object.keys(REACT_VERSIONS)) {
    const inv = readInventory(version);
    let passing = 0;
    let excluded = 0;
    for (const info of Object.values(inv.suites)) {
      passing += info.passing.length;
      excluded += info.excluded.length;
    }
    react[version] = {
      commit: REACT_VERSIONS[version].commit,
      releaseChannel: inv.releaseChannel,
      suites: Object.keys(inv.suites).length,
      passing,
      excluded,
      total: passing + excluded,
    };
  }
  const wptDomCases = JSON.parse(fs.readFileSync(path.join(repoRoot, "tests/wpt/cases.json"), "utf8"));
  const wptUiCases = JSON.parse(fs.readFileSync(path.join(repoRoot, "tests/wpt/ui/cases.json"), "utf8"));
  const wptCanvasCases = JSON.parse(fs.readFileSync(path.join(repoRoot, "tests/wpt/canvas/cases.json"), "utf8"));
  const wptScrollbarsCases = JSON.parse(fs.readFileSync(path.join(repoRoot, "tests/wpt/scrollbars/cases.json"), "utf8"));
  const iframeCasesDir = path.join(repoRoot, "tests/reftests/cases/iframes");
  const iframeReftests = fs.existsSync(iframeCasesDir)
    ? fs.readdirSync(iframeCasesDir).filter((f) => f.endsWith(".html")).sort()
    : [];

  return {
    schemaVersion: MATRIX_SCHEMA_VERSION,
    react,
    wpt: {
      domFiles: wptDomCases.length,
      uiSubsets: Object.keys(wptUiCases),
      canvasFiles: wptCanvasCases.length,
      scrollbarHarnessFiles: wptScrollbarsCases.harness.length,
      scrollbarReferencePairs: Object.keys(wptScrollbarsCases.pairs).length,
    },
    apps: {
      reactApps: Object.keys(REACT_APPS),
      interactiveApps: Object.keys(INTERACTIVE_APPS),
      libraryApps: [...LIBRARY_ONLY_APPS],
      workbench: "workbench",
      frames: {
        app: "frame-preview",
        reftests: iframeReftests,
        compatTests: ["frame-focus.test.mjs", "frame-menu.test.mjs"],
      },
      excalidraw: {
        expectedVersion: "v0.18.1",
        expectedCommit: "a2ec2889babf7d2295469c6d90ebe77fae57df84",
        e2eCheckpoints: 20,
        canonicalScenes: 10,
      },
    },
    lanes: [...ALL_LANE_NAMES],
    presets: Object.keys(PRESETS),
  };
}

/**
 * Verifies selected runtime, CLI binary, and environment metadata without executing lanes.
 */
export async function verifyMatrixRuntime(opts) {
  const [environment, cli, inspection] = await Promise.all([
    collectEnvironmentMetadata({ repoRoot: REPO_ROOT, gpuAdapter: opts.gpuAdapter, lavapipe: opts.lavapipe }),
    inspectOxreactCli(opts.oxreactBin, { timeoutMs: Math.min(opts.timeoutMs, 15_000) }),
    inspectRuntimeBinary(opts.runtimeBin, { timeoutMs: Math.min(opts.timeoutMs, 15_000) }),
  ]);
  const verification = verifySelectedRuntime(inspection, {
    runtimeKind: opts.runtimeKind,
    variant: opts.variant,
    expectedEngine: opts.expectedEngine,
    expectedRuntimeSha256: opts.expectedRuntimeSha256,
    requireAbiMarker: opts.requireAbiMarker,
  });
  return {
    schemaVersion: MATRIX_SCHEMA_VERSION,
    generatedAt: new Date().toISOString(),
    environment,
    cli,
    runtime: {
      requestedKind: opts.runtimeKind,
      variant: opts.variant,
      binaryPath: opts.runtimeBin,
      inspection,
      verification,
    },
    pass: verification.valid && cli.exists,
  };
}

/**
 * Executes the compatibility matrix run with isolated outputs and immutability guard.
 */
export async function runMatrix(opts) {
  fs.mkdirSync(opts.outDir, { recursive: true });
  const beforeTracked = snapshotTrackedResults(REPO_ROOT);

  const preflight = await verifyMatrixRuntime(opts);
  const { environment, cli, runtime } = preflight;
  const lanes = {};

  // Refuse to execute compatibility lanes if the selected runtime failed verification!
  if (runtime.verification.valid) {
    for (const laneName of opts.lanes) {
      if (laneName === "react-inventory") {
        lanes[laneName] = await runReactInventoryLane({
          outDir: opts.outDir,
          runtimeVerification: runtime.verification,
          reactVersions: opts.reactVersions,
          executeReact: opts.executeReact,
          executeRuntimeLane: opts.executeRuntimeLane,
          timeoutMs: opts.timeoutMs,
        });
      } else if (laneName === "wpt-dom") {
        lanes[laneName] = await runWptDomLane({
          outDir: opts.outDir,
          runtimeVerification: runtime.verification,
          filter: opts.wptFilter,
          timeoutMs: opts.timeoutMs,
        });
      } else if (laneName === "wpt-ui") {
        lanes[laneName] = await runWptUiLane({
          outDir: opts.outDir,
          runtimeVerification: runtime.verification,
          oxreactBin: opts.oxreactBin,
          runtimeBin: opts.runtimeBin,
          gpuAdapter: opts.gpuAdapter,
          lavapipe: opts.lavapipe,
          engine: opts.wptUiEngine,
          subset: opts.wptUiSubset,
          filter: opts.wptFilter,
          timeoutMs: opts.timeoutMs,
        });
      } else if (laneName === "wpt-canvas") {
        lanes[laneName] = await runWptCanvasLane({
          outDir: opts.outDir,
          runtimeVerification: runtime.verification,
          oxreactBin: opts.oxreactBin,
          runtimeBin: opts.runtimeBin,
          gpuAdapter: opts.gpuAdapter,
          lavapipe: opts.lavapipe,
          engine: opts.wptCanvasEngine,
          filter: opts.wptFilter,
          timeoutMs: opts.timeoutMs,
        });
      } else if (laneName === "wpt-scrollbars") {
        lanes[laneName] = await runWptScrollbarsLane({
          outDir: opts.outDir,
          runtimeVerification: runtime.verification,
          oxreactBin: opts.oxreactBin,
          runtimeBin: opts.runtimeBin,
          gpuAdapter: opts.gpuAdapter,
          lavapipe: opts.lavapipe,
          engine: opts.wptScrollbarsEngine,
          filter: opts.wptFilter,
          timeoutMs: opts.timeoutMs,
        });
      } else if (laneName === "react-apps") {
        lanes[laneName] = await runAppsLane({
          laneName,
          apps: opts.reactApps,
          outDir: opts.outDir,
          oxreactBin: opts.oxreactBin,
          runtimeBin: opts.runtimeBin,
          variant: opts.variant,
          runtimeVerification: runtime.verification,
          gpuAdapter: opts.gpuAdapter,
          lavapipe: opts.lavapipe,
          timeoutMs: opts.timeoutMs,
        });
      } else if (laneName === "interactive-apps") {
        lanes[laneName] = await runAppsLane({
          laneName,
          apps: Object.keys(INTERACTIVE_APPS),
          outDir: opts.outDir,
          oxreactBin: opts.oxreactBin,
          runtimeBin: opts.runtimeBin,
          variant: opts.variant,
          runtimeVerification: runtime.verification,
          gpuAdapter: opts.gpuAdapter,
          lavapipe: opts.lavapipe,
          timeoutMs: opts.timeoutMs,
        });
      } else if (laneName === "library-apps") {
        lanes[laneName] = await runAppsLane({
          laneName,
          apps: opts.libraryApps,
          outDir: opts.outDir,
          oxreactBin: opts.oxreactBin,
          runtimeBin: opts.runtimeBin,
          variant: opts.variant,
          runtimeVerification: runtime.verification,
          gpuAdapter: opts.gpuAdapter,
          lavapipe: opts.lavapipe,
          timeoutMs: opts.timeoutMs,
        });
      } else if (laneName === "workbench") {
        lanes[laneName] = await runAppsLane({
          laneName,
          apps: ["workbench"],
          outDir: opts.outDir,
          oxreactBin: opts.oxreactBin,
          runtimeBin: opts.runtimeBin,
          variant: opts.variant,
          runtimeVerification: runtime.verification,
          gpuAdapter: opts.gpuAdapter,
          lavapipe: opts.lavapipe,
          timeoutMs: opts.timeoutMs,
        });
      } else if (laneName === "frames") {
        lanes[laneName] = await runFramesLane({
          outDir: opts.outDir,
          oxreactBin: opts.oxreactBin,
          runtimeBin: opts.runtimeBin,
          variant: opts.variant,
          runtimeVerification: runtime.verification,
          gpuAdapter: opts.gpuAdapter,
          lavapipe: opts.lavapipe,
          includeWptIframes: opts.includeWptIframes,
          timeoutMs: opts.timeoutMs,
        });
      } else if (laneName === "excalidraw") {
        lanes[laneName] = await runExcalidrawLane({
          outDir: opts.outDir,
          oxreactBin: opts.oxreactBin,
          runtimeBin: opts.runtimeBin,
          variant: opts.variant,
          runtimeVerification: runtime.verification,
          gpuAdapter: opts.gpuAdapter,
          lavapipe: opts.lavapipe,
          runE2e: opts.excalidrawE2e,
          runScenes: opts.excalidrawScenes,
          timeoutMs: Math.max(opts.timeoutMs, 600_000),
        });
      } else if (laneName === "negatives") {
        lanes[laneName] = await runAllNegatives({
          outDir: path.join(opts.outDir, "negatives"),
          oxreactBin: opts.oxreactBin,
          v8RuntimeBin: opts.v8RuntimeBin,
          compactRuntimeBin: opts.compactRuntimeBin,
          gpuAdapter: opts.lavapipe ? "software" : opts.gpuAdapter,
          timeoutMs: Math.min(opts.timeoutMs, 30_000),
        });
      }
    }
  }

  const afterTracked = snapshotTrackedResults(REPO_ROOT);
  const trackedResults = verifyTrackedResultsUnchanged(beforeTracked, afterTracked);
  const exceptions = collectKnownExceptions(lanes);
  const firstDivergence = extractFirstDivergence({
    runtimeVerification: runtime.verification,
    trackedResults,
    lanes,
  });
  const gates = evaluateMatrixGates({
    milestone: opts.milestone,
    runtimeVerification: runtime.verification,
    trackedResults,
    lanes,
    requireComplete: opts.requireComplete,
  });

  const report = {
    schemaVersion: MATRIX_SCHEMA_VERSION,
    generatedAt: new Date().toISOString(),
    preset: opts.preset,
    outDir: opts.outDir,
    environment,
    cli,
    runtime,
    trackedResults,
    firstDivergence,
    exceptions,
    gates,
    lanes,
  };

  const reportJsonPath = path.join(opts.outDir, "report.json");
  const summaryMdPath = path.join(opts.outDir, "summary.md");
  fs.writeFileSync(reportJsonPath, `${JSON.stringify(report, null, 2)}\n`);
  fs.writeFileSync(summaryMdPath, renderMatrixSummaryMarkdown(report));
  return { report, reportJsonPath, summaryMdPath };
}

function usageText() {
  return `Usage: node scripts/aot/matrix.mjs [command] [options]

Commands:
  run         Run compatibility matrix lanes with isolated outputs (default)
  verify      Inspect and verify selected runtime, CLI binary, and environment
  inventory   Output complete React 18/19, WPT, apps, Workbench, frames & Excalidraw inventory
  negatives   Run wrong-runtime and pack/AOT corruption negative checks only
  evaluate    Re-evaluate M3/M8 gates from --report <report.json>

Key options:
  --preset <smoke|m3|m8|full>       Select lane preset (default: smoke)
  --milestone <M3|M8>               Gate milestone (default from preset)
  --lanes <csv>                     Explicit lane subset (${ALL_LANE_NAMES.join(",")})
  --runtime-kind <v8|compact>       Expected runtime kind (default: v8)
  --variant <A|B|C|D|E|F>           Expected variant ID (default: A for v8, C for compact)
  --runtime <path>                  Path to runtime executable
  --oxreact-bin <path>              Path to oxreact CLI executable
  --expected-runtime-sha256 <hex>   Require exact SHA-256 of runtime binary
  --gpu-adapter <software|auto|hw>  GPU adapter (default: auto)
  --lavapipe                        Pin Vulkan ICD to Mesa Lavapipe software adapter
  --out <dir>                       Isolated output directory (never writes tests/results/)
  --require-complete                Require full M3/M8 promotion completeness
  --timeout-ms <ms>                 Per-step timeout in ms (default: 180000)
  --json                            Print JSON output to stdout
`;
}

async function main(argv) {
  const opts = parseMatrixArgs(argv);
  if (opts.command === "help") {
    console.log(usageText());
    return;
  }
  if (opts.command === "inventory") {
    const inv = buildMatrixInventory(REPO_ROOT);
    console.log(JSON.stringify(inv, null, 2));
    return;
  }
  if (opts.command === "verify") {
    const res = await verifyMatrixRuntime(opts);
    if (opts.json) {
      console.log(JSON.stringify(res, null, 2));
    } else {
      console.log(
        `matrix verify (${res.runtime.requestedKind}/${res.runtime.variant}): ${res.pass ? "PASS" : "FAIL"} | engine=${res.runtime.verification.detectedEngine ?? "unknown"} | sha256=${res.runtime.verification.sha256 ?? "missing"}`,
      );
      for (const err of res.runtime.verification.errors) console.error(`  ERROR: ${err}`);
      if (!res.cli.exists) console.error(`  ERROR: oxreact CLI missing at ${res.cli.path}`);
    }
    if (!res.pass) process.exitCode = 1;
    return;
  }
  if (opts.command === "negatives") {
    fs.mkdirSync(opts.outDir, { recursive: true });
    const beforeTracked = snapshotTrackedResults(REPO_ROOT);
    const res = await runAllNegatives({
      outDir: opts.outDir,
      oxreactBin: opts.oxreactBin,
      v8RuntimeBin: opts.v8RuntimeBin,
      compactRuntimeBin: opts.compactRuntimeBin,
      gpuAdapter: opts.lavapipe ? "software" : opts.gpuAdapter,
      timeoutMs: Math.min(opts.timeoutMs, 30_000),
    });
    const afterTracked = snapshotTrackedResults(REPO_ROOT);
    const trackedResults = verifyTrackedResultsUnchanged(beforeTracked, afterTracked);
    const payload = { schemaVersion: MATRIX_SCHEMA_VERSION, generatedAt: new Date().toISOString(), trackedResults, ...res };
    fs.writeFileSync(path.join(opts.outDir, "negatives.json"), `${JSON.stringify(payload, null, 2)}\n`);
    if (opts.json) {
      console.log(JSON.stringify(payload, null, 2));
    } else {
      console.log(
        `matrix negatives: ${res.status.toUpperCase()} (${res.passed}/${res.total} passed, ${res.failed} failed, ${res.blocked} blocked, AOT live=${res.aotLiveRuntimeChecks})`,
      );
      for (const c of res.cases.filter((x) => !x.pass)) {
        console.error(`  FAIL ${c.id}: ${c.reason ?? c.errors?.[0] ?? "did not reject"}`);
      }
    }
    if (!trackedResults.unchanged || res.status === "failing") process.exitCode = 1;
    else if (res.status === "blocked") process.exitCode = 2;
    return;
  }
  if (opts.command === "evaluate") {
    if (!opts.reportPath) throw new Error("evaluate requires --report <path/to/report.json>");
    const report = JSON.parse(fs.readFileSync(path.resolve(opts.reportPath), "utf8"));
    const gates = evaluateMatrixGates({
      milestone: opts.milestone,
      runtimeVerification: report.runtime?.verification,
      trackedResults: report.trackedResults,
      lanes: report.lanes,
      requireComplete: opts.requireComplete,
    });
    const out = {
      schemaVersion: MATRIX_SCHEMA_VERSION,
      reportPath: path.resolve(opts.reportPath),
      firstDivergence: report.firstDivergence ?? null,
      gates,
    };
    console.log(JSON.stringify(out, null, 2));
    process.exitCode = exitCodeForVerdict(gates.verdict);
    return;
  }

  // Default: `run`
  const { report, reportJsonPath, summaryMdPath } = await runMatrix(opts);
  if (opts.json) {
    console.log(JSON.stringify(report, null, 2));
  } else {
    console.log(
      `matrix run (${opts.preset}, ${opts.runtimeKind}/${opts.variant}, ${opts.milestone}): verdict=${report.gates.verdict} (promotion=${report.gates.promotionVerdict}, allowed=${report.gates.promotionAllowed})`,
    );
    console.log(
      `  runtime: ${report.runtime.binaryPath} (${report.runtime.verification.detectedEngine ?? "unknown"}, sha256=${report.runtime.verification.sha256 ?? "missing"})`,
    );
    for (const [lane, data] of Object.entries(report.lanes)) {
      console.log(`  lane ${lane}: ${data.status}`);
    }
    if (report.firstDivergence) {
      console.error(
        `  first divergence: [${report.firstDivergence.lane}] ${report.firstDivergence.operation} — ${report.firstDivergence.reason}`,
      );
    }
    console.log(`  report: ${reportJsonPath}`);
    console.log(`  summary: ${summaryMdPath}`);
  }
  process.exitCode = exitCodeForVerdict(report.gates.verdict);
}

const isMain = process.argv[1] && path.resolve(process.argv[1]) === THIS_FILE;
if (isMain) {
  main(process.argv.slice(2)).catch((error) => {
    console.error(`ERROR: ${error?.message ?? error}`);
    process.exitCode = 1;
  });
}
