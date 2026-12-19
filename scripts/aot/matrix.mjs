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
//   merge      Strictly merge multiple same-runtime matrix reports into one complete report
//   compare    Differentially compare a compact report against a V8 report or committed baselines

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
import { collectMatrixProvenance } from "./matrix-provenance.mjs";
import {
  MATRIX_SCHEMA_VERSION,
  buildDomainSummaries,
  collectKnownExceptions,
  compareMatrixAgainstV8,
  evaluateMatrixGates,
  exitCodeForVerdict,
  extractFirstDivergence,
  mergeMatrixReports,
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
  resolveExecutablePath,
  withMatrixCommands,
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
  const validCommands = new Set(["run", "verify", "inventory", "negatives", "evaluate", "merge", "compare", "help"]);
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
    reports: [],
    candidatePath: null,
    baselinePath: null,
    compareCommittedV8: false,
    preferLatest: false,
    catalogPath: null,
    signingPaths: [],
    accessibilityPath: null,
    reactVersions: null,
    executeReact: null,
    executeRuntimeLane: null,
    reactRuntimeAll: false,
    reactApps: null,
    libraryApps: null,
    wptFilter: null,
    wptUiEngine: "native",
    wptUiSubset: null,
    wptUiSubsets: null,
    wptUiShardSize: 35,
    wptUiJobs: 1,
    wptUiIncludeNode: null,
    wptCanvasEngine: "native",
    wptScrollbarsEngine: "native",
    includeWptIframes: false,
    reuseExcalidrawBinary: null,
    excalidrawE2e: null,
    excalidrawScenes: null,
    requireComplete: null,
    timeoutMs: null,
    runTimeoutMs: null,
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
    else if (a === "--reports") opts.reports.push(...next().split(",").map((s) => s.trim()).filter(Boolean));
    else if (a === "--candidate") opts.candidatePath = next();
    else if (a === "--baseline" || a === "--v8-baseline") opts.baselinePath = next();
    else if (a === "--committed-v8" || a === "--compare-committed-v8") opts.compareCommittedV8 = true;
    else if (a === "--prefer-latest") opts.preferLatest = true;
    else if (a === "--catalog") opts.catalogPath = next();
    else if (a === "--signing") opts.signingPaths.push(...next().split(",").map((s) => s.trim()).filter(Boolean));
    else if (a === "--accessibility") opts.accessibilityPath = next();
    else if (a === "--react-versions") opts.reactVersions = next().split(",").map((s) => s.trim()).filter(Boolean);
    else if (a === "--execute-react") opts.executeReact = true;
    else if (a === "--inventory-only-react") opts.executeReact = false;
    else if (a === "--execute-runtime-lane") opts.executeRuntimeLane = true;
    else if (a === "--react-runtime-all") opts.reactRuntimeAll = true;
    else if (a === "--react-apps") opts.reactApps = next().split(",").map((s) => s.trim()).filter(Boolean);
    else if (a === "--library-apps") opts.libraryApps = next().split(",").map((s) => s.trim()).filter(Boolean);
    else if (a === "--wpt-filter") opts.wptFilter = next();
    else if (a === "--wpt-ui-engine") opts.wptUiEngine = next();
    else if (a === "--wpt-ui-subset") opts.wptUiSubset = next();
    else if (a === "--wpt-ui-subsets") opts.wptUiSubsets = next().split(",").map((s) => s.trim()).filter(Boolean);
    else if (a === "--wpt-ui-jobs") {
      const jobs = Number(next());
      if (!Number.isInteger(jobs) || jobs < 1 || jobs > 16) throw new Error("--wpt-ui-jobs must be between 1 and 16");
      opts.wptUiJobs = jobs;
    } else if (a === "--wpt-ui-shard-size") {
      const n = Number(next());
      if (!Number.isInteger(n) || n <= 0) throw new Error("--wpt-ui-shard-size must be a positive integer");
      opts.wptUiShardSize = n;
    } else if (a === "--wpt-ui-no-node") opts.wptUiIncludeNode = false;
    else if (a === "--wpt-ui-with-node") opts.wptUiIncludeNode = true;
    else if (a === "--wpt-canvas-engine") opts.wptCanvasEngine = next();
    else if (a === "--wpt-scrollbars-engine") opts.wptScrollbarsEngine = next();
    else if (a === "--include-wpt-iframes") opts.includeWptIframes = true;
    else if (a === "--reuse-excalidraw-binary") opts.reuseExcalidrawBinary = next();
    else if (a === "--skip-excalidraw-e2e") opts.excalidrawE2e = false;
    else if (a === "--skip-excalidraw-scenes") opts.excalidrawScenes = false;
    else if (a === "--run-excalidraw-e2e") opts.excalidrawE2e = true;
    else if (a === "--run-excalidraw-scenes") opts.excalidrawScenes = true;
    else if (a === "--require-complete") opts.requireComplete = true;
    else if (a === "--no-require-complete") opts.requireComplete = false;
    else if (a === "--timeout-ms" || a === "--run-timeout-ms") {
      const n = Number(next());
      if (!Number.isInteger(n) || n <= 0 || n > 2_147_483_647) throw new Error(`${a} must be a positive 32-bit integer`);
      if (a === "--run-timeout-ms") opts.runTimeoutMs = n;
      else opts.timeoutMs = n;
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
  // Keep time for cold builds and the full UI shard when no explicit
  // deadline was requested. Never inflate a caller-supplied timeout.
  opts.buildTimeoutMs = opts.timeoutMs ?? 600_000;
  opts.shardTimeoutMs = opts.timeoutMs ?? 300_000;
  opts.timeoutMs ??= 180_000;
  opts.executeReact ??= presetSpec.executeReact;
  opts.executeRuntimeLane ??= presetSpec.executeRuntimeLane;
  opts.excalidrawE2e ??= presetSpec.excalidrawE2e;
  opts.excalidrawScenes ??= presetSpec.excalidrawScenes;
  opts.requireComplete ??= presetSpec.requireComplete;
  opts.reactApps ??= presetSpec.reactApps ?? Object.keys(REACT_APPS);
  opts.libraryApps ??= [...LIBRARY_ONLY_APPS];
  opts.reactVersions ??= Object.keys(REACT_VERSIONS);
  opts.oxreactBin = resolveExecutablePath(opts.oxreactBin ?? resolveDefaultOxreactBin(REPO_ROOT));
  opts.runtimeBin = resolveExecutablePath(opts.runtimeBin ?? resolveDefaultRuntimeBin(opts.runtimeKind, REPO_ROOT));
  opts.v8RuntimeBin = resolveExecutablePath(
    opts.v8RuntimeBin ?? (opts.runtimeKind === "v8" ? opts.runtimeBin : resolveDefaultRuntimeBin("v8", REPO_ROOT)),
  );
  opts.compactRuntimeBin = resolveExecutablePath(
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

function loadAccessibilityAttachment(accessibilityPath) {
  if (!accessibilityPath) return null;
  const resolved = path.resolve(accessibilityPath);
  if (!fs.existsSync(resolved)) {
    return {
      status: "failing",
      passed: false,
      reportPath: resolved,
      reason: `Accessibility report does not exist: ${resolved}`,
    };
  }
  try {
    const raw = JSON.parse(fs.readFileSync(resolved, "utf8"));
    return {
      ...raw,
      reportPath: resolved,
    };
  } catch (err) {
    return {
      status: "failing",
      passed: false,
      reportPath: resolved,
      reason: `Invalid accessibility JSON (${resolved}): ${err.message}`,
    };
  }
}

/**
 * Verifies selected runtime, CLI binary, provenance, and environment metadata without executing lanes.
 */
export async function verifyMatrixRuntime(opts) {
  // Wait for all probes to close before a failure can finalize the report.
  const probes = await Promise.allSettled([
    collectEnvironmentMetadata({ repoRoot: REPO_ROOT, gpuAdapter: opts.gpuAdapter, lavapipe: opts.lavapipe }),
    inspectOxreactCli(opts.oxreactBin, { timeoutMs: Math.min(opts.timeoutMs, 15_000) }),
    inspectRuntimeBinary(opts.runtimeBin, { timeoutMs: Math.min(opts.timeoutMs, 15_000) }),
  ]);
  const failed = probes.find((probe) => probe.status === "rejected");
  if (failed) throw failed.reason;
  const [environment, cli, inspection] = probes.map((probe) => probe.value);
  const verification = verifySelectedRuntime(inspection, {
    runtimeKind: opts.runtimeKind,
    variant: opts.variant,
    expectedEngine: opts.expectedEngine,
    expectedRuntimeSha256: opts.expectedRuntimeSha256,
    requireAbiMarker: opts.requireAbiMarker,
  });
  const provenance = collectMatrixProvenance({
    repoRoot: REPO_ROOT,
    runtimeBin: opts.runtimeBin,
    runtimeSha256: verification.sha256,
    runtimeSizeBytes: verification.sizeBytes,
    catalogPath: opts.catalogPath ?? null,
    signingPaths: opts.signingPaths ?? [],
    extraArtifacts: cli.exists ? [{ label: "oxreact-cli", sha256: cli.sha256, sizeBytes: cli.sizeBytes }] : [],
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
    provenance,
    pass: verification.valid && cli.exists && provenance.valid,
  };
}

function runLane(laneName, opts, runtimeVerification) {
  const common = { ...opts, laneName, runtimeVerification, filter: opts.wptFilter };
  switch (laneName) {
    case "react-inventory":
      return runReactInventoryLane({ ...common, runtimeAll: opts.reactRuntimeAll, timeoutMs: opts.buildTimeoutMs });
    case "wpt-dom":
      return runWptDomLane(common);
    case "wpt-ui":
      return runWptUiLane({
        ...common, engine: opts.wptUiEngine, subset: opts.wptUiSubset, subsets: opts.wptUiSubsets,
        timeoutMs: opts.shardTimeoutMs, shardSize: opts.wptUiShardSize, jobs: opts.wptUiJobs, includeNode: opts.wptUiIncludeNode,
      });
    case "wpt-canvas":
      return runWptCanvasLane({ ...common, engine: opts.wptCanvasEngine });
    case "wpt-scrollbars":
      return runWptScrollbarsLane({ ...common, engine: opts.wptScrollbarsEngine });
    case "react-apps":
      return runAppsLane({ ...common, apps: opts.reactApps, expectedApps: Object.keys(REACT_APPS) });
    case "interactive-apps":
      return runAppsLane({ ...common, apps: Object.keys(INTERACTIVE_APPS), expectedApps: Object.keys(INTERACTIVE_APPS) });
    case "library-apps":
      return runAppsLane({ ...common, apps: opts.libraryApps, expectedApps: LIBRARY_ONLY_APPS });
    case "workbench":
      return runAppsLane({ ...common, apps: ["workbench"], expectedApps: ["workbench"] });
    case "frames":
      return runFramesLane(common);
    case "excalidraw":
      return runExcalidrawLane({
        ...common, timeoutMs: opts.buildTimeoutMs, reuseBinary: opts.reuseExcalidrawBinary,
        runE2e: opts.excalidrawE2e, runScenes: opts.excalidrawScenes,
      });
    case "negatives":
      return runAllNegatives({
        ...common, outDir: path.join(opts.outDir, "negatives"),
        gpuAdapter: opts.lavapipe ? "software" : opts.gpuAdapter, timeoutMs: Math.min(opts.timeoutMs, 30_000),
      });
    default:
      throw new Error(`Unknown lane ${laneName}`);
  }
}

function failedLane(lane, operation, reason) {
  return { lane, status: "failing", reason, firstDivergence: { lane, operation, reason } };
}

// Keep an interrupted run evaluable even when the outer CI timeout kills the
// entire process tree without delivering a signal (Windows taskkill /T).
export async function runMatrix(opts) {
  fs.mkdirSync(opts.outDir, { recursive: true });
  const controller = new AbortController();
  const { signal } = controller;
  const cancel = (reason) => controller.abort(new Error(reason));
  const interrupt = () => cancel("matrix interrupted by signal");
  const timer = opts.runTimeoutMs && setTimeout(() => {
    controller.abort(new DOMException(`matrix timeout after ${opts.runTimeoutMs}ms`, "TimeoutError"));
  }, opts.runTimeoutMs);
  if (isMain) {
    process.once("SIGINT", interrupt);
    process.once("SIGTERM", interrupt);
  }
  const started = performance.now();
  const log = (message) => console.error(`[matrix +${Math.round((performance.now() - started) / 1000)}s] ${message}`);
  const steps = [];
  const lanes = {};
  let preflight = {
    environment: { platform: process.platform, arch: process.arch },
    runtime: { requestedKind: opts.runtimeKind, variant: opts.variant, binaryPath: opts.runtimeBin,
      verification: { valid: false, errors: ["runtime verification incomplete"] } },
  };
  const checkpoint = () => saveReport(opts, preflight, lanes, steps, null);
  let active = "preflight";
  function progress(step) {
    const status = step.durationMs !== undefined
      ? `exit=${step.signal ?? step.code} ${step.durationMs}ms`
      : step.elapsedMs ? `running ${step.elapsedMs}ms` : `pid=${step.pid} limit=${step.timeoutMs}ms`;
    log([`${active} ${step.label}`, status, step.error, step.tail].filter(Boolean).join(" "));
    steps.push({ lane: active, ...step });
    try {
      checkpoint();
    } catch (err) {
      cancel(`writing checkpoint: ${err.message}`);
    }
  }
  try {
    log(`starting ${process.platform}/${process.arch} ${opts.runtimeKind}/${opts.variant} ${opts.lanes.join(",")}`);
    checkpoint();
    const before = snapshotTrackedResults(REPO_ROOT);
    await withMatrixCommands({ signal, progress }, async () => {
      try {
        preflight = await verifyMatrixRuntime(opts);
        signal.throwIfAborted();
      } catch (err) {
        preflight.runtime.verification = { valid: false, errors: [err.message] };
      }
      const { verification } = preflight.runtime;
      if (!verification.valid) return;
      log(`verified ${verification.detectedEngine} control=${verification.controlTransport} sha256=${verification.sha256}`);
      for (const name of opts.lanes) {
        active = name;
        const start = performance.now();
        log(`${name} starting`);
        lanes[name] = failedLane(name, "incomplete", "Lane did not finish");
        checkpoint();
        const offset = steps.length;
        try {
          signal.throwIfAborted();
          lanes[name] = await runLane(name, opts, verification);
          signal.throwIfAborted();
          const failure = steps.slice(offset).find((s) => s.error);
          if (failure && lanes[name].status === "passing") {
            Object.assign(lanes[name], failedLane(name, failure.label, failure.error));
          }
        } catch (err) {
          lanes[name] = failedLane(name, "runner", err.message);
        }
        log(`${name} ${lanes[name].status} ${Math.round(performance.now() - start)}ms ${lanes[name].firstDivergence?.reason ?? ""}`);
        if (signal.aborted) break;
      }
    });
    const tracked = verifyTrackedResultsUnchanged(before, snapshotTrackedResults(REPO_ROOT));
    return saveReport(opts, preflight, lanes, steps, tracked, signal.reason?.message);
  } finally {
    clearTimeout(timer);
    process.off("SIGINT", interrupt);
    process.off("SIGTERM", interrupt);
  }
}

function saveReport(opts, { runtime, cli, environment, provenance }, lanes, steps, trackedResults, interrupted) {
  // Re-bind Excalidraw packaged binary into provenance if present and signing files were supplied.
  if (trackedResults && lanes.excalidraw?.packaging?.binarySha256 && (opts.signingPaths?.length ?? 0) > 0) {
    provenance = collectMatrixProvenance({
      repoRoot: REPO_ROOT,
      runtimeBin: opts.runtimeBin,
      runtimeSha256: runtime.verification.sha256,
      runtimeSizeBytes: runtime.verification.sizeBytes,
      catalogPath: opts.catalogPath ?? null,
      signingPaths: opts.signingPaths,
      extraArtifacts: [
        ...(cli.exists ? [{ label: "oxreact-cli", sha256: cli.sha256, sizeBytes: cli.sizeBytes }] : []),
        {
          label: "excalidraw-binary",
          sha256: lanes.excalidraw.packaging.binarySha256,
          sizeBytes: lanes.excalidraw.packaging.bytes ?? null,
        },
      ],
    });
  }

  const accessibility = loadAccessibilityAttachment(opts.accessibilityPath);
  const exceptions = collectKnownExceptions(lanes);
  const firstDivergence = extractFirstDivergence({
    runtimeVerification: runtime.verification,
    trackedResults,
    lanes,
  });
  const domains = buildDomainSummaries({
    lanes,
    accessibility,
    runtimeVerification: runtime.verification,
  });
  const gates = evaluateMatrixGates({
    milestone: opts.milestone,
    runtimeVerification: runtime.verification,
    trackedResults,
    provenance,
    lanes,
    requireComplete: opts.requireComplete,
  });

  const report = {
    schemaVersion: MATRIX_SCHEMA_VERSION,
    generatedAt: new Date().toISOString(),
    preset: opts.preset,
    execution: { partial: !trackedResults || Boolean(interrupted), interrupted, requested: opts.lanes, steps },
    outDir: opts.outDir,
    environment,
    cli,
    runtime,
    provenance,
    trackedResults,
    firstDivergence,
    exceptions,
    domains,
    ...(accessibility ? { accessibility } : {}),
    gates,
    lanes,
  };

  if (trackedResults && !interrupted && runtime.requestedKind === "compact" && runtime.verification.valid && (opts.baselinePath || opts.compareCommittedV8)) {
    const baseline = opts.baselinePath
      ? JSON.parse(fs.readFileSync(path.resolve(opts.baselinePath), "utf8"))
      : null;
    report.comparisonVsV8 = compareMatrixAgainstV8(report, baseline, { repoRoot: REPO_ROOT });
  }

  const reportJsonPath = path.join(opts.outDir, "report.json");
  const summaryMdPath = path.join(opts.outDir, "summary.md");
  for (const [file, content] of [
    [reportJsonPath, `${JSON.stringify(report, null, 2)}\n`],
    [summaryMdPath, renderMatrixSummaryMarkdown(report)],
  ]) {
    fs.writeFileSync(`${file}.tmp`, content);
    fs.renameSync(`${file}.tmp`, file);
  }
  return { report, reportJsonPath, summaryMdPath };
}

function usageText() {
  return `Usage: node scripts/aot/matrix.mjs [command] [options]

Commands:
  run         Run compatibility matrix lanes with isolated outputs (default)
  verify      Inspect and verify selected runtime, CLI binary, provenance, and environment
  inventory   Output complete React 18/19, WPT, apps, Workbench, frames & Excalidraw inventory
  negatives   Run wrong-runtime and pack/AOT corruption negative checks only
  evaluate    Re-evaluate M3/M8 gates from --report <report.json>
  merge       Strictly merge multiple same-runtime reports (--reports a.json,b.json --out <dir>)
  compare     Compare compact report against V8 report or committed baselines (--candidate <json>)

Key options:
  --preset <smoke|m3|m8|full>       Select lane preset (default: smoke)
  --milestone <M3|M8>               Gate milestone (default from preset)
  --lanes <csv>                     Explicit lane subset (${ALL_LANE_NAMES.join(",")})
  --runtime-kind <v8|compact>       Expected runtime kind (default: v8)
  --variant <A|B|C|D|E|F>           Expected variant ID (default: A for v8, C for compact)
  --runtime <path>                  Path to runtime executable
  --oxreact-bin <path>              Path to oxreact CLI executable
  --expected-runtime-sha256 <hex>   Require exact SHA-256 of runtime binary
  --catalog <catalog.json>          Verify runtime catalog and sibling V8-exclusion audit
  --signing <path>                  Verify signed-artifact provenance (repeatable/csv)
  --accessibility <report.json>     Attach accessibility evidence summary to report
  --wpt-ui-jobs <n>                 Parallel isolated UI workers, 1 to 16 (default 1)
  --wpt-ui-shard-size <n>           Max files per isolated WPT UI shard (default: 35)
  --wpt-ui-subsets <csv>            Explicit WPT UI subset list
  --wpt-ui-no-node                  Skip Node WPT UI sub-lane during native WPT UI runs
  --reuse-excalidraw-binary <path>  Verify and reuse a prebuilt Excalidraw binary
  --v8-baseline <report.json>       Compare compact run against a V8 matrix report
  --compare-committed-v8            Compare compact run against committed V8 baselines
  --gpu-adapter <software|auto|hw>  GPU adapter (default: auto)
  --lavapipe                        Pin Vulkan ICD to Mesa Lavapipe software adapter
  --out <dir>                       Isolated output directory (never writes tests/results/)
  --require-complete                Require full M3/M8 promotion completeness
  --timeout-ms <ms>                 Per-step limit (default 180000, UI 300000, React/Excalidraw 600000)
  --run-timeout-ms <ms>             Overall deadline for run, including preflight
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
      provenance: report.provenance ?? null,
      lanes: report.lanes,
      requireComplete: opts.requireComplete,
    });
    const domains = report.domains ?? buildDomainSummaries({
      lanes: report.lanes,
      accessibility: report.accessibility ?? null,
      runtimeVerification: report.runtime?.verification,
    });
    const out = {
      schemaVersion: MATRIX_SCHEMA_VERSION,
      reportPath: path.resolve(opts.reportPath),
      firstDivergence: report.firstDivergence ?? null,
      domains,
      gates,
    };
    console.log(JSON.stringify(out, null, 2));
    process.exitCode = exitCodeForVerdict(gates.verdict);
    return;
  }
  if (opts.command === "merge") {
    if (opts.reports.length === 0) throw new Error("merge requires --reports <a.json,b.json,...>");
    const entries = opts.reports.map((p) => {
      const resolved = path.resolve(p);
      return { path: resolved, report: JSON.parse(fs.readFileSync(resolved, "utf8")) };
    });
    const anchor = entries[0].report;
    let provenance = anchor.provenance ?? null;
    if (opts.catalogPath || opts.signingPaths.length > 0 || !provenance) {
      const excalidrawPkg = entries
        .map((e) => e.report.lanes?.excalidraw?.packaging)
        .find((p) => p?.binarySha256);
      provenance = collectMatrixProvenance({
        repoRoot: REPO_ROOT,
        runtimeBin: anchor.runtime.binaryPath,
        runtimeSha256: anchor.runtime.verification.sha256,
        runtimeSizeBytes: anchor.runtime.verification.sizeBytes ?? null,
        catalogPath: opts.catalogPath ?? null,
        signingPaths: opts.signingPaths,
        extraArtifacts: [
          ...(anchor.cli?.sha256 ? [{ label: "oxreact-cli", sha256: anchor.cli.sha256, sizeBytes: anchor.cli.sizeBytes ?? null }] : []),
          ...(excalidrawPkg?.binarySha256
            ? [{ label: "excalidraw-binary", sha256: excalidrawPkg.binarySha256, sizeBytes: excalidrawPkg.bytes ?? null }]
            : []),
        ],
      });
    }
    const accessibility = loadAccessibilityAttachment(opts.accessibilityPath);
    const merged = mergeMatrixReports(entries, {
      milestone: opts.milestone,
      requireComplete: opts.requireComplete,
      provenance,
      accessibility,
      preferLatest: opts.preferLatest,
      outDir: opts.outDir,
    });
    if (merged.runtime.requestedKind === "compact" && (opts.baselinePath || opts.compareCommittedV8)) {
      const baseline = opts.baselinePath
        ? JSON.parse(fs.readFileSync(path.resolve(opts.baselinePath), "utf8"))
        : null;
      merged.comparisonVsV8 = compareMatrixAgainstV8(merged, baseline, { repoRoot: REPO_ROOT });
    }
    fs.mkdirSync(opts.outDir, { recursive: true });
    const reportJsonPath = path.join(opts.outDir, "report.json");
    const summaryMdPath = path.join(opts.outDir, "summary.md");
    fs.writeFileSync(reportJsonPath, `${JSON.stringify(merged, null, 2)}\n`);
    fs.writeFileSync(summaryMdPath, renderMatrixSummaryMarkdown(merged));
    if (opts.json) {
      console.log(JSON.stringify(merged, null, 2));
    } else {
      console.log(
        `matrix merge (${merged.mergedFrom.length} reports, ${merged.runtime.requestedKind}/${merged.runtime.variant}, ${merged.gates.milestone}): verdict=${merged.gates.verdict} (promotion=${merged.gates.promotionVerdict}, allowed=${merged.gates.promotionAllowed})`,
      );
      console.log(`  lanes (${Object.keys(merged.lanes).length}): ${Object.entries(merged.lanes).map(([k, v]) => `${k}=${v.status}`).join(", ")}`);
      console.log(`  report: ${reportJsonPath}`);
      console.log(`  summary: ${summaryMdPath}`);
    }
    process.exitCode = exitCodeForVerdict(merged.gates.verdict);
    return;
  }
  if (opts.command === "compare") {
    const candidatePath = opts.candidatePath ?? opts.reportPath;
    if (!candidatePath) throw new Error("compare requires --candidate <compact-report.json>");
    const candidate = JSON.parse(fs.readFileSync(path.resolve(candidatePath), "utf8"));
    const baseline = opts.baselinePath
      ? JSON.parse(fs.readFileSync(path.resolve(opts.baselinePath), "utf8"))
      : null;
    const comparison = compareMatrixAgainstV8(candidate, baseline, { repoRoot: REPO_ROOT });
    if (opts.outDir) {
      fs.mkdirSync(opts.outDir, { recursive: true });
      fs.writeFileSync(path.join(opts.outDir, "comparison-vs-v8.json"), `${JSON.stringify(comparison, null, 2)}\n`);
    }
    if (opts.json) {
      console.log(JSON.stringify(comparison, null, 2));
    } else {
      console.log(
        `matrix compare (${comparison.baselineSource}): ${comparison.status} (${comparison.regressionsCount} regressions)`,
      );
      if (comparison.firstRegression) {
        console.error(
          `  first regression: [${comparison.firstRegression.lane}] ${comparison.firstRegression.id} — ${comparison.firstRegression.reason}`,
        );
      }
    }
    process.exitCode = comparison.status === "no-regressions" ? 0 : 1;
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
