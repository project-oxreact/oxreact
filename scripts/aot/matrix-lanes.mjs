// SPDX-License-Identifier: MIT
// Real M3/M8 compatibility matrix lane runners.
// Every lane wraps the repository's existing upstream harnesses using strictly
// isolated output paths under `outDir` — NEVER rewriting tracked files under
// `tests/results/**` or `tests/react-dom/runtime/results*.json`.

import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { comparePngBuffers } from "../../tests/reftests/src/compare.mjs";
import { runReftests } from "../../tests/reftests/src/runner.mjs";
import { ChromiumDriver } from "../../tests/compat/src/chromium-driver.mjs";
import {
  APP_SCREENSHOT_TOLERANCE,
  INTERACTIVE_APPS,
  LIBRARY_APPS,
  REACT_APPS,
  compareAppAcrossEngines,
} from "../../tests/compat/src/compare-apps.mjs";
import { runCounterScript } from "../../tests/compat/src/scripts/counter.mjs";
import {
  EXCALIDRAW_D2_ENV,
  MAX_BINARY_BYTES,
  buildDir as EXCALIDRAW_BUILD_DIR,
  excalidrawDir as EXCALIDRAW_DIR,
  launchable,
  submoduleStatus,
} from "../../tests/excalidraw/src/build.mjs";
import { ChromiumExcalidraw, NativeExcalidraw } from "../../tests/excalidraw/src/flow/drivers.mjs";
import { compareCheckpoints } from "../../tests/excalidraw/src/flow/state.mjs";
import { runFlow } from "../../tests/excalidraw/src/flow/steps.mjs";
import { tinyPngBase64 } from "../../tests/excalidraw/src/fixtures.mjs";
import { SCREENSHOT_TOLERANCE as EXCALIDRAW_SCREENSHOT_TOLERANCE, renderNativeScenes } from "../../tests/excalidraw/src/scenes.mjs";
import { REACT_VERSIONS, reactCheckout, readInventory } from "../../tests/react-dom/versions.mjs";
import { inspectPackAotMetadata, sha256File } from "./matrix-pack.mjs";
import { REPO_ROOT, buildHarnessEnv, runCommand } from "./matrix-runtime.mjs";

const THIS_FILE = fileURLToPath(import.meta.url);
const EXCALIDRAW_V0181_COMMIT = "a2ec2889babf7d2295469c6d90ebe77fae57df84";

export const LIBRARY_ONLY_APPS = Object.freeze(
  Object.keys(LIBRARY_APPS)
    .filter((name) => name !== "workbench")
    .sort(),
);

export const ALL_LANE_NAMES = Object.freeze([
  "react-inventory",
  "wpt-dom",
  "wpt-ui",
  "wpt-canvas",
  "wpt-scrollbars",
  "react-apps",
  "interactive-apps",
  "library-apps",
  "workbench",
  "frames",
  "excalidraw",
  "negatives",
]);

function readJson(filePath) {
  return JSON.parse(fs.readFileSync(filePath, "utf8"));
}

function writeJson(filePath, data) {
  fs.mkdirSync(path.dirname(filePath), { recursive: true });
  fs.writeFileSync(filePath, `${JSON.stringify(data, null, 2)}\n`);
}

function summarizeReactInventoryFile(version) {
  const meta = REACT_VERSIONS[version];
  const inventory = readInventory(version);
  const runtimeResultsFile = path.join(
    REPO_ROOT,
    "tests/react-dom/runtime",
    meta.inventory.replace(/^cases/, "results"),
  );
  const runtimeExpected = fs.existsSync(runtimeResultsFile) ? readJson(runtimeResultsFile) : null;

  let passing = 0;
  let excluded = 0;
  const byMissingFeature = {};
  const suites = {};
  for (const [suiteFile, info] of Object.entries(inventory.suites)) {
    const p = info.passing.length;
    const e = info.excluded.length;
    passing += p;
    excluded += e;
    suites[suiteFile] = { passing: p, excluded: e, total: p + e };
    for (const item of info.excluded) {
      const feature = item.missingFeature ?? "unknown";
      byMissingFeature[feature] = (byMissingFeature[feature] ?? 0) + 1;
    }
  }
  const runtimeKnownFailures = (runtimeExpected?.cases ?? [])
    .filter((c) => c.status !== "pass")
    .map((c) => ({ suite: c.suite, name: c.name, missingFeature: c.missingFeature, reason: c.reason ?? null }));

  return {
    version,
    commit: meta.commit,
    releaseChannel: inventory.releaseChannel,
    suitesTotal: Object.keys(suites).length,
    passing,
    excluded,
    total: passing + excluded,
    excludedByMissingFeature: byMissingFeature,
    runtimeLaneExpected: runtimeExpected
      ? {
          total: runtimeExpected.summary.total,
          pass: runtimeExpected.summary.pass,
          fail: runtimeExpected.summary.fail,
          knownFailures: runtimeKnownFailures,
        }
      : null,
    suites,
  };
}

/**
 * Lane 1: React 18.3.1, 19.0.0, 19.3.1 inventory & execution.
 * - Always validates complete upstream inventories & records all existing exceptions.
 * - Runs `tests/react-dom/run.mjs --report <isolated>` when pinned checkouts exist
 *   (or when `executeReact` is enabled and checkouts are prepared).
 * - Never calls `tests/react-dom/runtime/run.mjs --update`.
 * - For `compact` runtimeKind, never substitutes V8 for the runtime lane.
 */
export async function runReactInventoryLane({
  outDir,
  runtimeVerification,
  reactVersions = Object.keys(REACT_VERSIONS),
  executeReact = true,
  executeRuntimeLane = false,
  timeoutMs = 300_000,
}) {
  const laneOut = path.join(outDir, "react-inventory");
  fs.mkdirSync(laneOut, { recursive: true });
  const results = [];
  const exceptions = [];
  let firstDivergence = null;

  for (const version of reactVersions) {
    const inv = summarizeReactInventoryFile(version);
    exceptions.push({
      reactVersion: version,
      nodeLaneExcluded: inv.excluded,
      excludedByMissingFeature: inv.excludedByMissingFeature,
      runtimeLaneKnownFailures: inv.runtimeLaneExpected?.knownFailures ?? [],
    });

    const checkout = reactCheckout(REPO_ROOT, version);
    const hasCheckout =
      fs.existsSync(path.join(checkout, ".git")) &&
      fs.existsSync(path.join(checkout, "node_modules/jest-cli/bin/jest.js"));

    let nodeLane = { status: "inventory-only", executed: false };
    if (executeReact) {
      if (!hasCheckout) {
        nodeLane = {
          status: "blocked",
          executed: false,
          reason: `Pinned React v${version} checkout/dependencies not prepared at ${path.relative(REPO_ROOT, checkout)} (run node tests/react-dom/prepare.mjs --react ${version})`,
        };
      } else {
        const reportFile = path.join(laneOut, `react-dom-${version}.json`);
        const runRes = await runCommand(
          process.execPath,
          [path.join(REPO_ROOT, "tests/react-dom/run.mjs"), "--react", version, "--report", reportFile],
          { timeoutMs },
        );
        let jestSummary = null;
        let firstFail = null;
        if (fs.existsSync(reportFile)) {
          const json = readJson(reportFile);
          jestSummary = {
            numTotalTests: json.numTotalTests,
            numPassedTests: json.numPassedTests,
            numFailedTests: json.numFailedTests,
            numPendingTests: json.numPendingTests,
          };
          for (const suite of json.testResults ?? []) {
            for (const assertion of suite.assertionResults ?? []) {
              if (assertion.status === "failed") {
                firstFail = {
                  suite: path.basename(suite.name),
                  test: assertion.fullName,
                  message: (assertion.failureMessages?.[0] ?? "failed").split("\n").slice(0, 6).join("\n"),
                };
                break;
              }
            }
            if (firstFail) break;
          }
        }
        const ok = runRes.code === 0 && !runRes.timedOut && (!jestSummary || jestSummary.numPassedTests === inv.passing);
        nodeLane = {
          status: ok ? "passing" : "failing",
          executed: true,
          exitCode: runRes.code,
          timedOut: runRes.timedOut,
          durationMs: runRes.durationMs,
          reportFile,
          jestSummary,
          firstFailure: firstFail,
        };
        if (!ok && !firstDivergence) {
          firstDivergence = {
            lane: "react-inventory",
            operation: firstFail ? `React ${version} / ${firstFail.suite} :: ${firstFail.test}` : `React ${version} node lane`,
            engineVersion: runtimeVerification.engineVersion,
            reason: firstFail?.message ?? (runRes.stderr || runRes.stdout || `exit ${runRes.code}`).trim().slice(0, 400),
          };
        }
      }
    }

    let runtimeLane = { status: "not-requested", executed: false };
    if (executeRuntimeLane) {
      const compact = runtimeVerification.runtimeKind === "compact";
      if (!hasCheckout) {
        runtimeLane = {
          status: "blocked",
          executed: false,
          reason: `Pinned React v${version} checkout not prepared at ${path.relative(REPO_ROOT, checkout)}`,
        };
      } else {
        const runRes = await runCommand(
          process.execPath,
          [path.join(REPO_ROOT, "tests/react-dom/runtime/run.mjs"), "--react", version, ...(compact ? ["--compact"] : [])],
          { timeoutMs: Math.max(timeoutMs, 600_000), env: { ...process.env, CARGO_BUILD_JOBS: "2" } },
        );
        const ok = runRes.code === 0 && !runRes.timedOut;
        runtimeLane = {
          engine: compact ? "quickjs-ng" : "v8",
          execution: "document-source",
          status: ok ? "passing" : "failing",
          executed: true,
          exitCode: runRes.code,
          timedOut: runRes.timedOut,
          durationMs: runRes.durationMs,
        };
        if (!ok && !firstDivergence) {
          firstDivergence = {
            lane: "react-inventory",
            operation: `React ${version} runtime lane`,
            engineVersion: runtimeVerification.engineVersion,
            reason: (runRes.stderr || runRes.stdout || `exit ${runRes.code}`).trim().slice(0, 400),
          };
        }
      }
    }

    results.push({ version, inventory: inv, nodeLane, runtimeLane });
  }

  const anyFailing = results.some(
    (r) => r.nodeLane.status === "failing" || r.runtimeLane.status === "failing",
  );
  const anyBlocked = results.some(
    (r) => r.nodeLane.status === "blocked" || r.runtimeLane.status === "blocked",
  );
  const status = anyFailing ? "failing" : anyBlocked ? "blocked" : "passing";

  const summary = {
    lane: "react-inventory",
    status,
    versionsRequested: reactVersions,
    inventoryTotals: {
      versions: results.length,
      passingCases: results.reduce((s, r) => s + r.inventory.passing, 0),
      excludedCases: results.reduce((s, r) => s + r.inventory.excluded, 0),
      totalCases: results.reduce((s, r) => s + r.inventory.total, 0),
    },
    exceptions,
    firstDivergence,
    versions: results,
  };
  writeJson(path.join(laneOut, "summary.json"), summary);
  return summary;
}

/**
 * Lane 2a: WPT DOM subset (tests/wpt/run.mjs, Node oxreact-dom realm).
 * Uses `--experimental-vm-modules` in a subprocess and isolates output to `outDir`.
 */
export async function runWptDomLane({ outDir, runtimeVerification, filter = null, timeoutMs = 120_000 }) {
  const laneOut = path.join(outDir, "wpt-dom");
  fs.mkdirSync(laneOut, { recursive: true });
  const reportFile = path.join(laneOut, "report.json");
  const args = [
    "--experimental-vm-modules",
    path.join(REPO_ROOT, "tests/wpt/run.mjs"),
    "--out",
    reportFile,
  ];
  if (filter) args.push("--filter", filter);

  const res = await runCommand(process.execPath, args, { timeoutMs });
  let report = null;
  if (fs.existsSync(reportFile)) report = readJson(reportFile);

  const unexpectedFailures = (report?.failures ?? []).filter((f) => !f.missingFeature);
  const expectedFailures = (report?.failures ?? []).filter((f) => Boolean(f.missingFeature));
  const passRate = report?.passRate ?? 0;
  const requiredPassRate = 0.95;
  const ok =
    res.code === 0 &&
    !res.timedOut &&
    report !== null &&
    unexpectedFailures.length === 0 &&
    passRate >= requiredPassRate;

  let firstDivergence = null;
  if (!ok) {
    const first = unexpectedFailures[0] ?? report?.failures?.[0];
    firstDivergence = {
      lane: "wpt-dom",
      operation: first ? `${first.file} :: ${first.subtest}` : "wpt-dom runner",
      engineVersion: runtimeVerification.engineVersion,
      reason: first?.message ?? (res.stderr || res.stdout || `exit ${res.code}`).trim().slice(0, 400),
    };
  }

  return {
    lane: "wpt-dom",
    status: ok ? "passing" : "failing",
    revision: report?.revision ?? null,
    filter,
    totalFiles: report?.totalFiles ?? 0,
    totalSubtests: report?.totalSubtests ?? 0,
    passed: report?.passed ?? 0,
    failed: report?.failed ?? 0,
    passRate,
    requiredPassRate,
    expectedFailureCount: expectedFailures.length,
    unexpectedFailureCount: unexpectedFailures.length,
    exceptions: expectedFailures.map((f) => ({
      file: f.file,
      subtest: f.subtest,
      missingFeature: f.missingFeature,
    })),
    durationMs: res.durationMs,
    reportFile,
    firstDivergence,
  };
}

/**
 * Lane 2b: WPT UI/Pointer/Observers/Iframes/Editing/Popover (tests/wpt/ui/run.mjs).
 */
export async function runWptUiLane({
  outDir,
  runtimeVerification,
  oxreactBin,
  runtimeBin,
  gpuAdapter,
  lavapipe,
  engine = null,
  subset = null,
  filter = null,
  timeoutMs = 300_000,
}) {
  const effectiveEngine = engine ?? "native";
  const laneOut = path.join(outDir, "wpt-ui");
  fs.mkdirSync(laneOut, { recursive: true });
  const reportFile = path.join(laneOut, `${effectiveEngine}${subset ? `-${subset}` : ""}.json`);

  if (effectiveEngine === "native" && !runtimeVerification.protocols?.testControl) {
    return {
      lane: "wpt-ui",
      engine: effectiveEngine,
      subset,
      filter,
      status: "blocked",
      reason: `${runtimeVerification.runtimeKind} runtime does not support --test-control NDJSON required by tests/wpt/ui/run.mjs --engine native`,
      firstDivergence: {
        lane: "wpt-ui",
        operation: "runtime-protocol-check",
        engineVersion: runtimeVerification.engineVersion,
        reason: "selected runtime does not expose --test-control protocol",
      },
    };
  }

  const args = [];
  if (effectiveEngine === "node") args.push("--experimental-vm-modules");
  args.push(path.join(REPO_ROOT, "tests/wpt/ui/run.mjs"), "--engine", effectiveEngine, "--out", reportFile);
  if (subset) args.push("--subset", subset);
  if (filter) args.push("--filter", filter);

  const env = buildHarnessEnv({
    directRuntime: true,
    oxreactBin,
    runtimeBin,
    runtimeKind: runtimeVerification.runtimeKind,
    gpuAdapter,
    lavapipe,
    aotDir: path.join(laneOut, "aot-cache"),
  });
  const res = await runCommand(process.execPath, args, { env, timeoutMs });
  const report = fs.existsSync(reportFile) ? readJson(reportFile) : null;

  const knownExceptions = [];
  for (const c of report?.cases ?? []) {
    for (const sub of c.subtests ?? []) {
      if (sub.expected && sub.status !== "PASS") {
        knownExceptions.push({ file: c.file, subtest: sub.name, expected: sub.expected });
      }
    }
  }

  let firstDivergence = null;
  if (!report || report.status === "failing" || res.code !== 0 || res.timedOut) {
    const failedCase = report?.cases?.find((c) => !c.pass);
    const failedSub = failedCase?.subtests?.find((s) => !s.pass);
    const staleFile = report?.stale?.[0];
    firstDivergence = {
      lane: "wpt-ui",
      operation: failedCase
        ? `${failedCase.file}${failedSub ? ` :: ${failedSub.name}` : ""}`
        : staleFile
          ? `stale expected failure: ${staleFile}`
          : "wpt-ui runner",
      engineVersion: runtimeVerification.engineVersion,
      reason:
        failedSub?.message ??
        failedCase?.error ??
        (staleFile ? "expected failure now passes (stale exception)" : (res.stderr || res.stdout || `exit ${res.code}`).trim().slice(0, 400)),
    };
  }

  return {
    lane: "wpt-ui",
    engine: effectiveEngine,
    subset,
    filter,
    status: report?.status === "blocked" ? "blocked" : res.code === 0 && !res.timedOut && report?.status === "passing" ? "passing" : "failing",
    revision: report?.revision ?? null,
    totalFiles: report?.total ?? 0,
    passedFiles: report?.passed ?? 0,
    failedFiles: report?.failed ?? 0,
    subtestsTotal: report?.subtestsTotal ?? 0,
    subtestsPassed: report?.subtestsPassed ?? 0,
    staleExpectedFailures: report?.stale ?? [],
    bySubset: report?.bySubset ?? null,
    knownExceptionCount: knownExceptions.length,
    durationMs: res.durationMs,
    reportFile,
    firstDivergence,
  };
}

/**
 * Lane 2c: WPT Canvas 2D subset (tests/wpt/canvas/run.mjs).
 */
export async function runWptCanvasLane({
  outDir,
  runtimeVerification,
  oxreactBin,
  runtimeBin,
  gpuAdapter,
  lavapipe,
  engine = "native",
  filter = null,
  timeoutMs = 300_000,
}) {
  const laneOut = path.join(outDir, "wpt-canvas");
  fs.mkdirSync(laneOut, { recursive: true });
  const reportFile = path.join(laneOut, `${engine}.json`);

  if (engine === "native" && !runtimeVerification.protocols?.testControl) {
    return {
      lane: "wpt-canvas",
      engine,
      filter,
      status: "blocked",
      reason: `${runtimeVerification.runtimeKind} runtime does not support --test-control NDJSON required by tests/wpt/canvas/run.mjs --engine native`,
      firstDivergence: {
        lane: "wpt-canvas",
        operation: "runtime-protocol-check",
        engineVersion: runtimeVerification.engineVersion,
        reason: "selected runtime does not expose --test-control protocol",
      },
    };
  }

  const args = [path.join(REPO_ROOT, "tests/wpt/canvas/run.mjs"), "--engine", engine, "--out", reportFile];
  if (filter) args.push("--filter", filter);
  const env = buildHarnessEnv({
    directRuntime: true,
    oxreactBin,
    runtimeBin,
    runtimeKind: runtimeVerification.runtimeKind,
    gpuAdapter,
    lavapipe,
    aotDir: path.join(laneOut, "aot-cache"),
  });
  const res = await runCommand(process.execPath, args, { env, timeoutMs });
  const report = fs.existsSync(reportFile) ? readJson(reportFile) : null;

  let firstDivergence = null;
  if (!report || report.status === "failing" || res.code !== 0 || res.timedOut) {
    const failedCase = report?.cases?.find((c) => !c.pass);
    const failedSub = failedCase?.subtests?.find((s) => !s.pass);
    firstDivergence = {
      lane: "wpt-canvas",
      operation: failedCase ? `${failedCase.file}${failedSub ? ` :: ${failedSub.name}` : ""}` : "wpt-canvas runner",
      engineVersion: runtimeVerification.engineVersion,
      reason: failedSub?.message ?? failedCase?.error ?? (res.stderr || res.stdout || `exit ${res.code}`).trim().slice(0, 400),
    };
  }

  return {
    lane: "wpt-canvas",
    engine,
    filter,
    status: report?.status === "blocked" ? "blocked" : res.code === 0 && !res.timedOut && (report?.failed ?? 1) === 0 ? "passing" : "failing",
    revision: report?.revision ?? null,
    totalFiles: report?.total ?? 0,
    passedFiles: report?.passed ?? 0,
    failedFiles: report?.failed ?? 0,
    subtestsTotal: report?.subtestsTotal ?? 0,
    subtestsPassed: report?.subtestsPassed ?? 0,
    durationMs: res.durationMs,
    reportFile,
    firstDivergence,
  };
}

/**
 * Lane 2d: WPT Scrollbars subset (tests/wpt/scrollbars/run.mjs).
 */
export async function runWptScrollbarsLane({
  outDir,
  runtimeVerification,
  oxreactBin,
  runtimeBin,
  gpuAdapter,
  lavapipe,
  engine = "native",
  filter = null,
  timeoutMs = 300_000,
}) {
  const laneOut = path.join(outDir, "wpt-scrollbars", engine);
  fs.mkdirSync(laneOut, { recursive: true });

  if (engine === "native" && !runtimeVerification.protocols?.testControl) {
    return {
      lane: "wpt-scrollbars",
      engine,
      filter,
      status: "blocked",
      reason: `${runtimeVerification.runtimeKind} runtime does not support --test-control NDJSON required by tests/wpt/scrollbars/run.mjs --engine native`,
      firstDivergence: {
        lane: "wpt-scrollbars",
        operation: "runtime-protocol-check",
        engineVersion: runtimeVerification.engineVersion,
        reason: "selected runtime does not expose --test-control protocol",
      },
    };
  }

  const args = [path.join(REPO_ROOT, "tests/wpt/scrollbars/run.mjs"), "--engine", engine, "--out", laneOut];
  if (filter) args.push("--filter", filter);
  const env = buildHarnessEnv({
    directRuntime: true,
    oxreactBin,
    runtimeBin,
    runtimeKind: runtimeVerification.runtimeKind,
    gpuAdapter,
    lavapipe,
    aotDir: path.join(laneOut, "aot-cache"),
  });
  const res = await runCommand(process.execPath, args, { env, timeoutMs });
  const summaryFile = path.join(laneOut, "summary.json");
  const report = fs.existsSync(summaryFile) ? readJson(summaryFile) : null;
  const unexpected = report?.unexpected ?? [];
  const ok = res.code === 0 && !res.timedOut && report !== null && unexpected.length === 0;

  return {
    lane: "wpt-scrollbars",
    engine,
    filter,
    status: ok ? "passing" : "failing",
    revision: report?.revision ?? null,
    subtestsTotal: report?.harness?.subtestsTotal ?? 0,
    subtestsPassed: report?.harness?.subtestsPassed ?? 0,
    pairsTotal: report?.pairs?.length ?? 0,
    pairsPassed: report?.pairs?.filter((p) => p.pass).length ?? 0,
    unexpected,
    durationMs: res.durationMs,
    reportFile: summaryFile,
    firstDivergence: ok
      ? null
      : {
          lane: "wpt-scrollbars",
          operation: unexpected[0] ?? "wpt-scrollbars runner",
          engineVersion: runtimeVerification.engineVersion,
          reason: unexpected[0]
            ? `unexpected scrollbar WPT failure: ${unexpected[0]}`
            : (res.stderr || res.stdout || `exit ${res.code}`).trim().slice(0, 400),
        },
  };
}

/**
 * Extracts the first divergent checkpoint or screenshot from a compareAppAcrossEngines result.
 */
export function extractAppFirstDivergence(appResult, engineVersion) {
  if (!appResult || appResult.pass) return null;
  if (appResult.error) {
    return {
      app: appResult.app,
      operation: "launch-or-script",
      engineVersion,
      reason: appResult.error,
    };
  }
  const failedCheckpoint = (appResult.checkpoints ?? []).find((c) => !c.pass);
  if (failedCheckpoint) {
    return {
      app: appResult.app,
      operation: `checkpoint:${failedCheckpoint.name}`,
      engineVersion,
      reason: failedCheckpoint.reason ?? "DOM checkpoint mismatch against Chromium",
    };
  }
  if (!appResult.screenshotsReportOnly) {
    const failedShot = (appResult.screenshots ?? []).find((s) => !s.pass);
    if (failedShot) {
      return {
        app: appResult.app,
        operation: `screenshot:${failedShot.name}`,
        engineVersion,
        reason:
          failedShot.reason ??
          `diffRatio=${failedShot.diffRatio}, maxDelta=${failedShot.maxDelta} exceeded tolerance`,
      };
    }
  }
  return {
    app: appResult.app,
    operation: "unknown",
    engineVersion,
    reason: "app comparison failed",
  };
}

/**
 * Runs apps/counter on the experimental compact runtime via its real `--headless --trace`
 * CLI and compares every DOM checkpoint and screenshot against pinned ChromiumDriver.
 */
async function runCompactCounterComparison({
  outDir,
  oxreactBin,
  runtimeBin,
  variant,
  runtimeVerification,
  gpuAdapter,
  lavapipe,
  timeoutMs,
}) {
  const appOut = path.join(outDir, "apps", "counter");
  const actualDir = path.join(appOut, "actual", "headless");
  const expectedDir = path.join(appOut, "expected", "headless");
  const diffDir = path.join(appOut, "diff", "headless");
  fs.mkdirSync(actualDir, { recursive: true });
  fs.mkdirSync(expectedDir, { recursive: true });

  const appDir = path.join(REPO_ROOT, "apps/counter");
  const builtBinary = path.join(appOut, "counter-compact");
  const buildArgs = [
    "build",
    "--no-installer",
    appDir,
    "--developer-hooks",
    "--runtime",
    "compact",
    ...(variant === "B" ? ["--compact-source"] : []),
    "--out",
    builtBinary,
  ];
  const env = buildHarnessEnv({
    oxreactBin,
    runtimeBin,
    runtimeKind: "compact",
    gpuAdapter,
    lavapipe,
    aotDir: path.join(appOut, "aot-cache"),
  });
  const buildRes = await runCommand(oxreactBin, buildArgs, { env, timeoutMs });
  if (buildRes.code !== 0 || buildRes.timedOut) {
    return {
      app: "counter",
      mode: "compact-headless",
      pass: false,
      error: `compact build failed (exit ${buildRes.code}): ${(buildRes.stderr || buildRes.stdout).trim().slice(0, 500)}`,
      checkpointsTotal: 5,
      checkpointsPassed: 0,
      screenshotsTotal: 2,
      screenshotsPassed: 0,
      screenshots: [],
    };
  }

  const exePath = launchable(builtBinary, "counter-compact").executable;
  const packMeta = inspectPackAotMetadata(exePath);
  const expectBytecode = variant !== "B";
  if (expectBytecode !== Boolean(packMeta.manifest)) {
    return {
      app: "counter",
      mode: "compact-headless",
      pass: false,
      error: expectBytecode
        ? `Variant ${variant} requires /__oxreact_aot/manifest.json in packed binary, but none was found`
        : "Variant B requires source-only compact pack, but /__oxreact_aot/manifest.json was present",
      packMeta,
      checkpointsTotal: 5,
      checkpointsPassed: 0,
      screenshotsTotal: 2,
      screenshotsPassed: 0,
      screenshots: [],
    };
  }

  const snapExpr = `(() => {
    const q = (s) => document.querySelector(s);
    return {
      count: q('[data-testid="count"]')?.textContent?.trim() ?? null,
      historyCount: document.querySelectorAll('[data-testid="history-item"]').length,
      history: Array.from(document.querySelectorAll('[data-testid="history-item"]'), (el) => el.textContent.trim()),
      step1Pressed: q('[data-testid="step-1"]')?.getAttribute("aria-pressed") ?? null,
      step5Pressed: q('[data-testid="step-5"]')?.getAttribute("aria-pressed") ?? null,
      step10Pressed: q('[data-testid="step-10"]')?.getAttribute("aria-pressed") ?? null,
    };
  })()`;
  const shotInitial = path.join(actualDir, "counter-initial.png");
  const shotAfterOps = path.join(actualDir, "counter-after-ops.png");

  const traceSteps = [
    { eval: snapExpr },
    { screenshot: shotInitial },
    { click: '[data-testid="inc"]' },
    { click: '[data-testid="inc"]' },
    { click: '[data-testid="inc"]' },
    { eval: snapExpr },
    { click: '[data-testid="dec"]' },
    { eval: snapExpr },
    { click: '[data-testid="step-5"]' },
    { click: '[data-testid="inc"]' },
    { click: '[data-testid="inc"]' },
    { eval: snapExpr },
    { screenshot: shotAfterOps },
    { eval: `(() => { const r = document.querySelector('[data-testid="count"]')?.getBoundingClientRect(); return r ? { width: r.width, height: r.height } : null; })()` },
    { click: '[data-testid="reset"]' },
    { eval: snapExpr },
  ];
  const traceFile = path.join(appOut, "counter-trace.json");
  writeJson(traceFile, traceSteps);

  const runRes = await runCommand(
    exePath,
    ["--headless", "--width", "800", "--height", "600", "--scale", "1", "--trace", traceFile],
    { env, timeoutMs },
  );
  if (runRes.code !== 0 || runRes.timedOut) {
    return {
      app: "counter",
      mode: "compact-headless",
      pass: false,
      error: `compact trace exited ${runRes.code}: ${(runRes.stderr || runRes.stdout).trim().slice(0, 500)}`,
      checkpointsTotal: 5,
      checkpointsPassed: 0,
      screenshotsTotal: 2,
      screenshotsPassed: 0,
      screenshots: [],
    };
  }
  const compactJson = JSON.parse(runRes.stdout.trim());
  if (compactJson.engine !== runtimeVerification.expectedEngine || compactJson.shutdown !== true) {
    return {
      app: "counter",
      mode: "compact-headless",
      pass: false,
      error: `compact trace identity/shutdown failed: engine=${compactJson.engine}, shutdown=${compactJson.shutdown}`,
      checkpointsTotal: 5,
      checkpointsPassed: 0,
      screenshotsTotal: 2,
      screenshotsPassed: 0,
      screenshots: [],
    };
  }

  const compactCheckpoints = [
    { name: "initial", state: compactJson.results[0] },
    { name: "after-inc-3", state: compactJson.results[5] },
    { name: "after-dec-1", state: compactJson.results[7] },
    { name: "after-step-5-inc-2", state: compactJson.results[11] },
    { name: "after-reset", state: compactJson.results[15] },
  ];
  const countRect = compactJson.results[13];
  const compactShots = { "counter-initial": shotInitial, "counter-after-ops": shotAfterOps };

  const chromiumDriver = await ChromiumDriver.launch({
    distDir: path.join(appDir, "dist"),
    width: 800,
    height: 600,
    dpr: 1,
    timeoutMs,
  });
  let chromiumResult;
  try {
    chromiumResult = await runCounterScript(chromiumDriver, { screenshotDir: expectedDir });
  } finally {
    await chromiumDriver.close();
  }

  const checkpointResults = [];
  let checkpointsPassed = 0;
  for (let i = 0; i < chromiumResult.checkpoints.length; i++) {
    const exp = chromiumResult.checkpoints[i];
    const act = compactCheckpoints[i];
    let exact = false;
    let reason = null;
    try {
      assert.equal(act.name, exp.name);
      assert.deepEqual(act.state, exp.state);
      exact = true;
      checkpointsPassed++;
    } catch (err) {
      reason = err.message;
    }
    checkpointResults.push({ name: exp.name, pass: exact, ...(reason ? { reason } : {}) });
  }
  const rectOk = Boolean(countRect && countRect.width > 0 && countRect.height > 0);
  if (!rectOk) {
    checkpointResults.push({
      name: "count-rect-nonzero",
      pass: false,
      reason: `Expected positive geometry rect, got ${JSON.stringify(countRect)}`,
    });
  }

  const screenshotResults = [];
  let screenshotsPassed = 0;
  for (const [name, expPath] of Object.entries(chromiumResult.screenshots)) {
    const actPath = compactShots[name];
    const cmp = comparePngBuffers(fs.readFileSync(expPath), fs.readFileSync(actPath), APP_SCREENSHOT_TOLERANCE);
    if (cmp.pass) {
      screenshotsPassed++;
    } else if (cmp.diffPng) {
      fs.mkdirSync(diffDir, { recursive: true });
      fs.writeFileSync(path.join(diffDir, `${name}.png`), cmp.diffPng);
    }
    screenshotResults.push({
      name,
      pass: cmp.pass,
      diffRatio: cmp.diffRatio,
      maxDelta: cmp.maxObservedDelta,
      diffPixels: cmp.diffPixels,
      meanChannelError: cmp.meanChannelError,
      reason: cmp.reason,
    });
  }

  return {
    app: "counter",
    mode: "compact-headless",
    viewport: { width: 800, height: 600, dpr: 1 },
    engine: compactJson.engine,
    descriptor: compactJson.descriptor,
    bytecodeManifest: compactJson.bytecodeManifest,
    binarySha256: sha256File(exePath),
    pass:
      checkpointsPassed === chromiumResult.checkpoints.length &&
      rectOk &&
      screenshotsPassed === screenshotResults.length,
    error: null,
    screenshotsReportOnly: null,
    checkpointsTotal: chromiumResult.checkpoints.length,
    checkpointsPassed,
    checkpointsExactMatch: checkpointsPassed === chromiumResult.checkpoints.length,
    checkpoints: checkpointResults,
    screenshotsTotal: screenshotResults.length,
    screenshotsPassed,
    screenshots: screenshotResults,
  };
}

/**
 * Runs a single app comparison in an isolated subprocess with hard timeout.
 */
async function runSingleAppIsolated({
  appName,
  outDir,
  oxreactBin,
  runtimeBin,
  variant,
  runtimeVerification,
  gpuAdapter,
  lavapipe,
  timeoutMs = 180_000,
}) {
  if (runtimeVerification.runtimeKind === "compact" && !runtimeVerification.protocols?.testControl) {
    if (appName === "counter" && runtimeVerification.protocols?.compactHeadless) {
      return runCompactCounterComparison({
        outDir,
        oxreactBin,
        runtimeBin,
        variant,
        runtimeVerification,
        gpuAdapter,
        lavapipe,
        timeoutMs,
      });
    }
    return {
      app: appName,
      mode: "compact-headless",
      status: "blocked",
      pass: false,
      blocked: true,
      screenshotsReportOnly: LIBRARY_APPS[appName]?.screenshotsReportOnly ?? null,
      error: `Compact runtime lacks --test-control protocol required to drive ${appName} interaction script (refusing silent V8 fallback)`,
      checkpointsTotal: 0,
      checkpointsPassed: 0,
      screenshotsTotal: 0,
      screenshotsPassed: 0,
      screenshots: [],
    };
  }

  const appOutDir = path.join(outDir, "apps", appName);
  const resultJsonPath = path.join(appOutDir, "result.json");
  fs.mkdirSync(appOutDir, { recursive: true });
  const env = buildHarnessEnv({
    oxreactBin,
    runtimeBin,
    runtimeKind: runtimeVerification.runtimeKind,
    gpuAdapter,
    lavapipe,
    aotDir: path.join(appOutDir, "aot-cache"),
  });
  const res = await runCommand(
    process.execPath,
    [
      THIS_FILE,
      "--worker",
      "compare-app",
      "--app",
      appName,
      "--oxreact-bin",
      oxreactBin,
      "--runtime",
      runtimeVerification.runtimeKind === "compact" ? "compact" : runtimeBin,
      ...(runtimeVerification.runtimeKind === "compact" && variant === "B" ? ["--compact-source"] : []),
      "--gpu-adapter",
      lavapipe ? "software" : gpuAdapter,
      "--artifacts",
      appOutDir,
      "--out",
      resultJsonPath,
    ],
    { env, timeoutMs },
  );
  if (fs.existsSync(resultJsonPath)) {
    const parsed = readJson(resultJsonPath);
    parsed.durationMs = res.durationMs;
    return parsed;
  }
  return {
    app: appName,
    mode: "headless",
    pass: false,
    error: res.timedOut
      ? `compare-app timed out after ${timeoutMs}ms`
      : (res.stderr || res.stdout || `worker exited ${res.code}`).trim().slice(0, 600),
    durationMs: res.durationMs,
    screenshotsReportOnly: LIBRARY_APPS[appName]?.screenshotsReportOnly ?? null,
    checkpointsTotal: 0,
    checkpointsPassed: 0,
    screenshotsTotal: 0,
    screenshotsPassed: 0,
    screenshots: [],
  };
}

/**
 * Generic runner for app groups: `react-apps`, `interactive-apps`, `library-apps`, `workbench`.
 */
export async function runAppsLane({
  laneName,
  apps,
  outDir,
  oxreactBin,
  runtimeBin,
  variant,
  runtimeVerification,
  gpuAdapter,
  lavapipe,
  timeoutMs = 180_000,
}) {
  const results = [];
  const exceptions = [];
  let firstDivergence = null;

  for (const appName of apps) {
    const res = await runSingleAppIsolated({
      appName,
      outDir,
      oxreactBin,
      runtimeBin,
      variant,
      runtimeVerification,
      gpuAdapter,
      lavapipe,
      timeoutMs,
    });
    results.push(res);
    if (res.screenshotsReportOnly) {
      exceptions.push({
        app: appName,
        kind: "screenshotsReportOnly",
        reason: res.screenshotsReportOnly,
        screenshotsPassed: res.screenshotsPassed,
        screenshotsTotal: res.screenshotsTotal,
      });
    }
    if (!res.pass && !firstDivergence) {
      firstDivergence = {
        lane: laneName,
        ...extractAppFirstDivergence(res, runtimeVerification.engineVersion),
      };
    }
  }

  const passed = results.filter((r) => r.pass).length;
  const blocked = results.filter((r) => r.blocked).length;
  const failed = results.filter((r) => !r.pass && !r.blocked).length;
  const status = failed > 0 ? "failing" : blocked > 0 ? "blocked" : "passing";

  const summary = {
    lane: laneName,
    status,
    tolerance: { ...APP_SCREENSHOT_TOLERANCE, domState: "exact" },
    total: results.length,
    passed,
    failed,
    blocked,
    exceptions,
    firstDivergence,
    apps: results,
  };
  writeJson(path.join(outDir, laneName, "summary.json"), summary);
  return summary;
}

/**
 * Frames lane:
 * 1. `apps/frame-preview` cross-engine Chromium comparison (isolated)
 * 2. `tests/reftests/cases/iframes` pixel reftest comparison (isolated copy of expected PNGs!)
 * 3. `tests/compat/src/frame-focus.test.mjs` and `frame-menu.test.mjs`
 * 4. Optional `wpt-ui` `iframes` subset
 */
export async function runFramesLane({
  outDir,
  oxreactBin,
  runtimeBin,
  variant,
  runtimeVerification,
  gpuAdapter,
  lavapipe,
  includeWptIframes = false,
  timeoutMs = 180_000,
}) {
  const laneOut = path.join(outDir, "frames");
  fs.mkdirSync(laneOut, { recursive: true });
  const env = buildHarnessEnv({
    oxreactBin,
    runtimeBin,
    runtimeKind: runtimeVerification.runtimeKind,
    gpuAdapter,
    lavapipe,
    aotDir: path.join(laneOut, "aot-cache"),
    directRuntime: true,
    extra: { OXREACT_GPU_TESTS: "1" },
  });

  // 1. frame-preview app
  const framePreview = await runSingleAppIsolated({
    appName: "frame-preview",
    outDir: laneOut,
    oxreactBin,
    runtimeBin,
    variant,
    runtimeVerification,
    gpuAdapter,
    lavapipe,
    timeoutMs,
  });

  // 2. iframes reftest suite (strictly isolated resultsRoot!)
  let iframesReftest;
  if (runtimeVerification.runtimeKind === "compact" && !runtimeVerification.protocols?.compactHeadless) {
    iframesReftest = { status: "blocked", pass: false, blocked: true, reason: "compact runtime unavailable" };
  } else {
    const reftestResultsRoot = path.join(laneOut, "reftests-results");
    const reftestOutJson = path.join(laneOut, "iframes-reftest.json");
    const reftestArgs = [
      THIS_FILE,
      "--worker",
      "reftest-compare",
      "--suite",
      "iframes",
      "--oxreact-bin",
      oxreactBin,
      "--runtime",
      runtimeBin,
      ...(runtimeVerification.runtimeKind === "compact"
        ? []
        : ["--gpu-adapter", lavapipe ? "software" : gpuAdapter]),
      "--results-root",
      reftestResultsRoot,
      "--out",
      reftestOutJson,
    ];
    const r = await runCommand(process.execPath, reftestArgs, { env, timeoutMs });
    if (fs.existsSync(reftestOutJson)) {
      const s = readJson(reftestOutJson);
      iframesReftest = {
        ...s,
        pass: r.code === 0 && !r.timedOut && s.failed === 0 && s.renderErrors === 0,
        durationMs: r.durationMs,
      };
    } else {
      iframesReftest = {
        suite: "iframes",
        pass: false,
        error: (r.stderr || r.stdout || `exit ${r.code}`).trim().slice(0, 500),
        durationMs: r.durationMs,
      };
    }
  }

  // 3. frame-focus & frame-menu native tests
  const compatTests = [];
  for (const file of ["frame-focus.test.mjs", "frame-menu.test.mjs"]) {
    if (!runtimeVerification.protocols?.testControl) {
      compatTests.push({
        file,
        status: "blocked",
        pass: false,
        blocked: true,
        reason: `${runtimeVerification.runtimeKind} runtime does not support --test-control`,
      });
      continue;
    }
    const r = await runCommand(
      process.execPath,
      ["--test", path.join(REPO_ROOT, "tests/compat/src", file)],
      { env, timeoutMs: Math.min(timeoutMs, 90_000) },
    );
    compatTests.push({
      file,
      status: r.code === 0 && !r.timedOut ? "passing" : "failing",
      pass: r.code === 0 && !r.timedOut,
      exitCode: r.code,
      timedOut: r.timedOut,
      durationMs: r.durationMs,
      error: r.code === 0 ? null : (r.stderr || r.stdout).trim().slice(0, 500),
    });
  }

  // 4. Optional WPT UI iframes subset
  let wptIframes = null;
  if (includeWptIframes) {
    wptIframes = await runWptUiLane({
      outDir: laneOut,
      runtimeVerification,
      oxreactBin,
      runtimeBin,
      gpuAdapter,
      lavapipe,
      engine: "native",
      subset: "iframes",
      timeoutMs,
    });
  }

  const checks = [
    { name: "frame-preview", pass: framePreview.pass, blocked: Boolean(framePreview.blocked) },
    { name: "reftests/iframes", pass: Boolean(iframesReftest.pass), blocked: Boolean(iframesReftest.blocked) },
    ...compatTests.map((t) => ({ name: t.file, pass: t.pass, blocked: Boolean(t.blocked) })),
    ...(wptIframes
      ? [{ name: "wpt-ui/iframes", pass: wptIframes.status === "passing", blocked: wptIframes.status === "blocked" }]
      : []),
  ];

  const anyFailing = checks.some((c) => !c.pass && !c.blocked);
  const anyBlocked = checks.some((c) => c.blocked);

  // Prefer an actual failure over a blocked check when reporting firstDivergence.
  let firstDivergence = null;
  if (!framePreview.pass && !framePreview.blocked) {
    firstDivergence = { lane: "frames", ...extractAppFirstDivergence(framePreview, runtimeVerification.engineVersion) };
  } else if (!iframesReftest.pass && !iframesReftest.blocked) {
    const badCase = (iframesReftest.cases ?? []).find((c) => !c.pass);
    firstDivergence = {
      lane: "frames",
      operation: badCase ? `reftests/iframes/${badCase.id}` : "reftests/iframes",
      engineVersion: runtimeVerification.engineVersion,
      reason: badCase?.reason ?? iframesReftest.error ?? "iframe reftest mismatch",
    };
  } else {
    const failedTest = compatTests.find((t) => !t.pass && !t.blocked);
    if (failedTest) {
      firstDivergence = {
        lane: "frames",
        operation: failedTest.file,
        engineVersion: runtimeVerification.engineVersion,
        reason: failedTest.reason ?? failedTest.error ?? "frame test failed",
      };
    } else if (wptIframes && wptIframes.status === "failing") {
      firstDivergence = wptIframes.firstDivergence;
    } else if (framePreview.blocked) {
      firstDivergence = { lane: "frames", ...extractAppFirstDivergence(framePreview, runtimeVerification.engineVersion) };
    } else if (iframesReftest.blocked) {
      firstDivergence = {
        lane: "frames",
        operation: "reftests/iframes",
        engineVersion: runtimeVerification.engineVersion,
        reason: iframesReftest.reason ?? "iframe reftest blocked",
      };
    } else {
      const blockedTest = compatTests.find((t) => t.blocked);
      if (blockedTest) {
        firstDivergence = {
          lane: "frames",
          operation: blockedTest.file,
          engineVersion: runtimeVerification.engineVersion,
          reason: blockedTest.reason ?? "frame test blocked",
        };
      } else if (wptIframes && wptIframes.status !== "passing") {
        firstDivergence = wptIframes.firstDivergence;
      }
    }
  }

  const summary = {
    lane: "frames",
    status: anyFailing ? "failing" : anyBlocked ? "blocked" : "passing",
    framePreview,
    iframesReftest,
    compatTests,
    wptIframes,
    firstDivergence,
  };
  writeJson(path.join(laneOut, "summary.json"), summary);
  return summary;
}

/**
 * Excalidraw v0.18.1 lane (100% isolated under `outDir/excalidraw`):
 * 1. Verifies unmodified vendor/excalidraw submodule at v0.18.1 commit
 * 2. Packs Excalidraw with selected runtime into `outDir/excalidraw/build/` and checks
 *    size ceiling (<= 150 MiB), CRC validity, and pack integrity
 * 3. Runs 20/20 E2E flow comparison (Chromium vs selected native binary) when enabled
 * 4. Runs 10/10 canonical scene comparisons against read-only committed baselines at 0.5% tolerance
 * NEVER writes to `tests/results/excalidraw/**` or `dist/excalidraw`.
 */
export async function runExcalidrawLane({
  outDir,
  oxreactBin,
  runtimeBin,
  variant,
  runtimeVerification,
  gpuAdapter,
  lavapipe,
  runE2e = true,
  runScenes = true,
  timeoutMs = 600_000,
}) {
  const laneOut = path.join(outDir, "excalidraw");
  const buildOut = path.join(laneOut, "build");
  fs.mkdirSync(buildOut, { recursive: true });

  // 1. Submodule cleanliness & pinned tag commit
  const submodule = {
    expectedCommit: EXCALIDRAW_V0181_COMMIT,
    commit: null,
    clean: false,
    matchesTag: false,
  };
  try {
    const rev = await runCommand("git", ["-C", EXCALIDRAW_DIR, "rev-parse", "HEAD"], { timeoutMs: 15_000 });
    submodule.commit = rev.code === 0 ? rev.stdout.trim() : null;
    submodule.matchesTag = submodule.commit === EXCALIDRAW_V0181_COMMIT;
    submodule.clean = submoduleStatus() === "";
  } catch (err) {
    submodule.error = err.message;
  }

  if (!fs.existsSync(path.join(EXCALIDRAW_BUILD_DIR, "index.html"))) {
    return {
      lane: "excalidraw",
      status: "blocked",
      submodule,
      reason: `Missing ${path.relative(REPO_ROOT, EXCALIDRAW_BUILD_DIR)}/index.html; build Excalidraw web assets first`,
      firstDivergence: {
        lane: "excalidraw",
        operation: "excalidraw-web-build",
        engineVersion: runtimeVerification.engineVersion,
        reason: "vendor/excalidraw/excalidraw-app/build/index.html is missing",
      },
    };
  }

  // 2. Pack Excalidraw with the selected runtime into isolated buildOut
  const packedName = `excalidraw-${runtimeVerification.runtimeKind}`;
  const packedTarget = path.join(buildOut, packedName);
  const configPath = path.join(REPO_ROOT, "apps/excalidraw/oxreact.config.ts");
  const aotDir = path.join(laneOut, "aot-cache");
  const env = buildHarnessEnv({
    oxreactBin,
    runtimeBin,
    runtimeKind: runtimeVerification.runtimeKind,
    gpuAdapter,
    lavapipe,
    aotDir,
  });

  const buildArgs = [
    "build",
    "--no-installer",
    path.join(EXCALIDRAW_DIR, "excalidraw-app"),
    "--skip-app-build",
    "--dist",
    EXCALIDRAW_BUILD_DIR,
    "--developer-hooks",
    "--runtime",
    runtimeVerification.runtimeKind === "compact" ? "compact" : runtimeBin,
    ...(runtimeVerification.runtimeKind === "compact" && variant === "B" ? ["--compact-source"] : []),
    "--out",
    packedTarget,
  ];
  if (fs.existsSync(configPath)) buildArgs.push("--config", configPath);

  const packRes = await runCommand(oxreactBin, buildArgs, { env, timeoutMs: Math.min(timeoutMs, 300_000) });
  try {
    submodule.statusAfterBuild = submoduleStatus();
    submodule.cleanAfterBuild = submodule.statusAfterBuild === "";
    submodule.clean = submodule.clean && submodule.cleanAfterBuild;
  } catch (err) {
    submodule.cleanAfterBuild = false;
    submodule.clean = false;
    submodule.afterBuildError = err.message;
  }
  let packaging = {
    pass: false,
    aotDir,
    sizeLimitBytes: MAX_BINARY_BYTES,
    requiredEnv: EXCALIDRAW_D2_ENV,
    exitCode: packRes.code,
    durationMs: packRes.durationMs,
  };
  let executablePath = null;
  if (packRes.code === 0 && !packRes.timedOut) {
    const launched = launchable(packedTarget, packedName);
    executablePath = launched.executable;
    const inspectRes = await runCommand(oxreactBin, ["inspect", "--dump-pack", executablePath, "--json"], {
      timeoutMs: 60_000,
    });
    const inspectJson = inspectRes.code === 0 ? JSON.parse(inspectRes.stdout) : null;
    const withinLimit = launched.bytes <= MAX_BINARY_BYTES;
    const crcValid = inspectJson?.trailer ? Boolean(inspectJson.trailer.crc_valid) : true;
    packaging = {
      ...packaging,
      pass: withinLimit && crcValid && inspectRes.code === 0,
      binaryPath: executablePath,
      binarySha256: sha256File(executablePath),
      bytes: launched.bytes,
      sizeMiB: Number((launched.bytes / 1024 / 1024).toFixed(2)),
      withinLimit,
      crcValid,
      packEntries: inspectJson?.pack?.entry_count ?? null,
      packBytes: inspectJson?.pack?.total_bytes ?? null,
    };
  } else {
    packaging.error = (packRes.stderr || packRes.stdout || `exit ${packRes.code}`).trim().slice(0, 600);
  }

  let e2e = { status: "not-requested" };
  let scenes = { status: "not-requested" };

  if (packaging.pass && executablePath) {
    if (!runtimeVerification.protocols?.testControl) {
      if (runE2e) {
        e2e = {
          status: "blocked",
          reason: `${runtimeVerification.runtimeKind} runtime does not support --test-control NDJSON protocol required for Excalidraw 20-step E2E flow (refusing V8 fallback)`,
        };
      }
      if (runScenes) {
        scenes = {
          status: "blocked",
          reason: `${runtimeVerification.runtimeKind} runtime does not support --test-control NDJSON protocol required for Excalidraw 10 canonical scenes (refusing V8 fallback)`,
        };
      }
    } else {
      if (runE2e) {
        const e2eOut = path.join(laneOut, "e2e");
        const e2eJson = path.join(e2eOut, "e2e.json");
        fs.mkdirSync(e2eOut, { recursive: true });
        const r = await runCommand(
          process.execPath,
          [
            THIS_FILE,
            "--worker",
            "excalidraw-e2e",
            "--binary",
            executablePath,
            "--gpu-adapter",
            lavapipe ? "software" : gpuAdapter,
            "--artifacts",
            e2eOut,
            "--out",
            e2eJson,
          ],
          { env, timeoutMs },
        );
        e2e = fs.existsSync(e2eJson)
          ? { ...readJson(e2eJson), durationMs: r.durationMs }
          : {
              status: "failing",
              error: (r.stderr || r.stdout || `exit ${r.code}`).trim().slice(0, 600),
              durationMs: r.durationMs,
            };
      }

      if (runScenes) {
        const scenesOut = path.join(laneOut, "scenes");
        const scenesJson = path.join(scenesOut, "summary.json");
        fs.mkdirSync(scenesOut, { recursive: true });
        const r = await runCommand(
          process.execPath,
          [
            THIS_FILE,
            "--worker",
            "excalidraw-scenes",
            "--binary",
            executablePath,
            "--gpu-adapter",
            lavapipe ? "software" : gpuAdapter,
            "--artifacts",
            scenesOut,
            "--out",
            scenesJson,
          ],
          { env, timeoutMs },
        );
        scenes = fs.existsSync(scenesJson)
          ? { ...readJson(scenesJson), durationMs: r.durationMs }
          : {
              status: "failing",
              error: (r.stderr || r.stdout || `exit ${r.code}`).trim().slice(0, 600),
              durationMs: r.durationMs,
            };
      }
    }
  }

  let firstDivergence = null;
  if (!submodule.clean || !submodule.matchesTag) {
    firstDivergence = {
      lane: "excalidraw",
      operation: "submodule-integrity",
      engineVersion: runtimeVerification.engineVersion,
      reason: `vendor/excalidraw clean=${submodule.clean}, matchesTag=${submodule.matchesTag} (commit=${submodule.commit})`,
    };
  } else if (!packaging.pass) {
    firstDivergence = {
      lane: "excalidraw",
      operation: "excalidraw-packaging",
      engineVersion: runtimeVerification.engineVersion,
      reason: packaging.error ?? `packaging check failed (bytes=${packaging.bytes}, crcValid=${packaging.crcValid})`,
    };
  } else if (e2e.status === "failing") {
    const failedStep = (e2e.engines?.native?.steps ?? []).find((s) => s.status !== "pass");
    const firstMismatch = e2e.domComparison?.mismatches?.[0];
    firstDivergence = {
      lane: "excalidraw",
      operation: failedStep
        ? `e2e/step:${failedStep.id}`
        : firstMismatch
          ? `e2e/dom:${firstMismatch.id}`
          : "excalidraw-e2e",
      engineVersion: runtimeVerification.engineVersion,
      reason:
        failedStep?.error ??
        (firstMismatch ? JSON.stringify(firstMismatch.diffs ?? firstMismatch).slice(0, 400) : null) ??
        e2e.engines?.native?.launchError ??
        e2e.error ??
        "Excalidraw E2E failed",
    };
  } else if (scenes.status === "failing") {
    const failedScene = (scenes.scenes ?? []).find((s) => !s.pass);
    firstDivergence = {
      lane: "excalidraw",
      operation: failedScene ? `scene:${failedScene.id}` : "excalidraw-scenes",
      engineVersion: runtimeVerification.engineVersion,
      reason:
        failedScene?.error ??
        failedScene?.reason ??
        (failedScene ? `diffRatio=${failedScene.diffRatio}, maxDelta=${failedScene.maxDelta}` : scenes.error ?? "Excalidraw scenes failed"),
    };
  } else if (e2e.status === "blocked" || scenes.status === "blocked") {
    firstDivergence = {
      lane: "excalidraw",
      operation: e2e.status === "blocked" ? "excalidraw-e2e" : "excalidraw-scenes",
      engineVersion: runtimeVerification.engineVersion,
      reason: e2e.reason ?? scenes.reason,
    };
  }

  const anyFailing =
    !submodule.clean ||
    !submodule.matchesTag ||
    !packaging.pass ||
    e2e.status === "failing" ||
    scenes.status === "failing";
  const anyBlocked = e2e.status === "blocked" || scenes.status === "blocked";

  const summary = {
    lane: "excalidraw",
    status: anyFailing ? "failing" : anyBlocked ? "blocked" : "passing",
    tolerance: { ...EXCALIDRAW_SCREENSHOT_TOLERANCE },
    submodule,
    packaging,
    e2e,
    scenes,
    firstDivergence,
  };
  writeJson(path.join(laneOut, "summary.json"), summary);
  return summary;
}

// --- Isolated worker entry points (invoked as child processes for hard timeouts & clean env) ---

function parseWorkerFlags(argv) {
  const map = {};
  for (let i = 0; i < argv.length; i++) {
    if (argv[i].startsWith("--")) {
      const key = argv[i].slice(2);
      const next = argv[i + 1];
      if (next !== undefined && !next.startsWith("--")) {
        map[key] = next;
        i++;
      } else {
        map[key] = true;
      }
    }
  }
  return map;
}

async function runWorkerMain(argv) {
  const opts = parseWorkerFlags(argv);
  const mode = opts.worker;
  if (mode === "compare-app") {
    const res = await compareAppAcrossEngines({
      appName: opts.app,
      oxreactBin: opts["oxreact-bin"],
      runtimeBin: opts.runtime,
      compactSource: Boolean(opts["compact-source"]),
      buildOutDir: path.join(opts.artifacts, "build"),
      gpuAdapter: opts["gpu-adapter"] || "auto",
      headless: true,
      outDir: opts.artifacts,
    });
    writeJson(opts.out, res);
    if (!res.pass) process.exitCode = 1;
    return;
  }
  if (mode === "reftest-compare") {
    const suite = opts.suite;
    const resultsRoot = path.resolve(opts["results-root"]);
    const committedExpected = path.join(REPO_ROOT, "tests/results", suite, "expected");
    const isolatedExpected = path.join(resultsRoot, suite, "expected");
    if (fs.existsSync(committedExpected)) {
      fs.mkdirSync(isolatedExpected, { recursive: true });
      fs.cpSync(committedExpected, isolatedExpected, { recursive: true });
    }
    const summary = await runReftests({
      casesRoot: path.join(REPO_ROOT, "tests/reftests/cases"),
      resultsRoot,
      suite,
      mode: "compare",
      oxreactBin: opts["oxreact-bin"],
      runtime: opts.runtime,
      gpuAdapter: opts["gpu-adapter"] ?? null,
    });
    writeJson(opts.out, summary);
    if (summary.failed > 0 || summary.renderErrors > 0) process.exitCode = 1;
    return;
  }
  if (mode === "excalidraw-e2e") {
    const artifactsDir = path.resolve(opts.artifacts);
    fs.mkdirSync(artifactsDir, { recursive: true });
    const clipboardPng = path.join(artifactsDir, "clipboard.png");
    fs.writeFileSync(clipboardPng, Buffer.from(tinyPngBase64(), "base64"));

    const makeCtx = (prefix) => {
      const p = {
        fs,
        clipboardPng,
        savedFile: path.join(artifactsDir, `${prefix}-scene.excalidraw`),
        exportedPng: path.join(artifactsDir, `${prefix}-export.png`),
        exportedSvg: path.join(artifactsDir, `${prefix}-export.svg`),
      };
      for (const key of ["savedFile", "exportedPng", "exportedSvg"]) fs.rmSync(p[key], { force: true });
      return p;
    };

    const report = {
      viewport: { width: 1280, height: 800 },
      gpuAdapter: opts["gpu-adapter"] || "auto",
      engines: {},
    };

    let cDriver = null;
    try {
      cDriver = await ChromiumExcalidraw.launch({ buildDir: EXCALIDRAW_BUILD_DIR });
      report.engines.chromium = await runFlow(cDriver, { engine: "chromium", ctx: makeCtx("chromium") });
    } catch (error) {
      report.engines.chromium = { engine: "chromium", launchError: error.message, passed: 0, failed: 1, blocked: 0, total: 0, steps: [] };
    } finally {
      await cDriver?.close().catch(() => undefined);
    }

    let nDriver = null;
    try {
      nDriver = await NativeExcalidraw.launch({
        binaryPath: opts.binary,
        workDir: artifactsDir,
        headless: true,
        gpuAdapter: opts["gpu-adapter"] || "auto",
      });
      report.engines.native = await runFlow(nDriver, { engine: "native", ctx: makeCtx("native") });
    } catch (error) {
      report.engines.native = { engine: "native", launchError: error.message, passed: 0, failed: 1, blocked: 0, total: 0, steps: [] };
    } finally {
      await nDriver?.close().catch(() => undefined);
    }

    const cIds = report.engines.chromium.steps.map((s) => s.id);
    const nIds = report.engines.native.steps.map((s) => s.id);
    report.sameFlow = JSON.stringify(cIds) === JSON.stringify(nIds);
    report.domComparison = compareCheckpoints(report.engines.chromium.steps, report.engines.native.steps, {
      checkCanvasSize: true,
    });
    report.chromiumStatus =
      report.engines.chromium.failed === 0 &&
      report.engines.chromium.blocked === 0 &&
      report.engines.chromium.total > 0 &&
      !report.engines.chromium.launchError
        ? "passing"
        : "failing";
    report.nativeStatus =
      report.engines.native.failed === 0 &&
      report.engines.native.blocked === 0 &&
      report.engines.native.total > 0 &&
      !report.engines.native.launchError &&
      report.sameFlow &&
      report.domComparison.passed
        ? "passing"
        : "failing";
    report.status = report.chromiumStatus === "passing" && report.nativeStatus === "passing" ? "passing" : "failing";
    writeJson(opts.out, report);
    if (report.status !== "passing") process.exitCode = 1;
    return;
  }
  if (mode === "excalidraw-scenes") {
    const summary = await renderNativeScenes({
      binaryPath: opts.binary,
      gpuAdapter: opts["gpu-adapter"] || "auto",
      outputDir: path.resolve(opts.artifacts),
    });
    writeJson(opts.out, summary);
    if (summary.status !== "passing") process.exitCode = 1;
    return;
  }
  throw new Error(`Unknown matrix worker mode: ${mode}`);
}

const isMain = process.argv[1] && path.resolve(process.argv[1]) === THIS_FILE;
if (isMain) {
  runWorkerMain(process.argv.slice(2)).catch((error) => {
    console.error(error?.stack ?? String(error));
    process.exitCode = 1;
  });
}
