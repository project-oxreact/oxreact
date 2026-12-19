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
import { WPT_REVISION } from "../../tests/wpt/lanes.mjs";
import {
  SUBSETS as WPT_UI_SUBSETS,
  casesFor as wptUiCasesFor,
  loadCases as loadWptUiCases,
  loadExpected as loadWptUiExpected,
  runUiWpt,
} from "../../tests/wpt/ui/run.mjs";
import { inspectPackAotMetadata, sha256File } from "./matrix-pack.mjs";
import {
  COMPACT_ABI_MARKER_PREFIX,
  COMPACT_DEV_MARKER,
  COMPACT_SEALED_MARKER,
  REPO_ROOT,
  V8_BINARY_MARKERS,
  buildHarnessEnv,
  runCommand,
  scanBinaryMarkers,
} from "./matrix-runtime.mjs";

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
  runtimeAll = false,
  timeoutMs = 300_000,
}) {
  const laneOut = path.join(outDir, "react-inventory");
  fs.mkdirSync(laneOut, { recursive: true });
  const expectedAllVersions = Object.keys(REACT_VERSIONS);
  const partialSelection =
    reactVersions.length < expectedAllVersions.length ||
    expectedAllVersions.some((v) => !reactVersions.includes(v));

  if (reactVersions.length === 0) {
    const zeroSummary = {
      lane: "react-inventory",
      status: "failing",
      partialSelection: true,
      zeroCaseFailure: true,
      versionsRequested: [],
      inventoryTotals: { versions: 0, passingCases: 0, excludedCases: 0, totalCases: 0 },
      exceptions: [],
      firstDivergence: {
        lane: "react-inventory",
        operation: "zero-case-guard",
        engineVersion: runtimeVerification.engineVersion,
        reason: "No React versions selected for react-inventory lane",
      },
      versions: [],
    };
    writeJson(path.join(laneOut, "summary.json"), zeroSummary);
    return zeroSummary;
  }

  const results = [];
  const exceptions = [];
  let firstDivergence = null;
  const v8ArchivePath = path.join(REPO_ROOT, "target/debug/gn_out/obj/librusty_v8.a");
  const hasLocalV8Archive = fs.existsSync(v8ArchivePath);

  for (const version of reactVersions) {
    const inv = summarizeReactInventoryFile(version);
    const rawInventory = readInventory(version);
    const runtimeResultsFile = path.join(
      REPO_ROOT,
      "tests/react-dom/runtime",
      REACT_VERSIONS[version].inventory.replace(/^cases/, "results"),
    );
    const runtimeExpectedDoc = fs.existsSync(runtimeResultsFile) ? readJson(runtimeResultsFile) : null;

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
          { timeoutMs, label: `React ${version} Jest` },
        );
        let jestSummary = null;
        let firstFail = null;
        const missingPassingCases = [];
        const duplicatePassingCases = [];
        const unexpectedPassingCases = [];
        let reportParseError = null;

        if (fs.existsSync(reportFile)) {
          try {
            const json = readJson(reportFile);
            jestSummary = {
              numTotalTests: json.numTotalTests ?? 0,
              numPassedTests: json.numPassedTests ?? 0,
              numFailedTests: json.numFailedTests ?? 0,
              numPendingTests: json.numPendingTests ?? 0,
              numTodoTests: json.numTodoTests ?? 0,
            };
            const suiteMap = new Map();
            for (const suite of json.testResults ?? []) {
              const base = path.basename(suite.name);
              suiteMap.set(base, suite);
              for (const assertion of suite.assertionResults ?? []) {
                if (assertion.status === "failed" && !firstFail) {
                  firstFail = {
                    suite: base,
                    test: assertion.fullName,
                    message: (assertion.failureMessages?.[0] ?? "failed").split("\n").slice(0, 6).join("\n"),
                  };
                }
              }
            }
            for (const [suiteFile, suiteInfo] of Object.entries(rawInventory.suites)) {
              const suite = suiteMap.get(suiteFile);
              const expectedCounts = new Map();
              for (const name of suiteInfo.passing) {
                expectedCounts.set(name, (expectedCounts.get(name) ?? 0) + 1);
              }
              const actualCounts = new Map();
              for (const a of suite?.assertionResults ?? []) {
                if (a.status === "passed") {
                  actualCounts.set(a.fullName, (actualCounts.get(a.fullName) ?? 0) + 1);
                }
              }
              for (const [name, expCount] of expectedCounts.entries()) {
                const actCount = actualCounts.get(name) ?? 0;
                if (actCount < expCount) {
                  for (let k = 0; k < expCount - actCount; k++) {
                    missingPassingCases.push(`${suiteFile}::${name}`);
                  }
                } else if (actCount > expCount) {
                  for (let k = 0; k < actCount - expCount; k++) {
                    duplicatePassingCases.push(`${suiteFile}::${name}`);
                  }
                }
              }
              for (const [name, actCount] of actualCounts.entries()) {
                if (!expectedCounts.has(name)) {
                  for (let k = 0; k < actCount; k++) {
                    unexpectedPassingCases.push(`${suiteFile}::${name}`);
                  }
                }
              }
            }
          } catch (err) {
            reportParseError = `Invalid Jest JSON report: ${err.message}`;
          }
        } else {
          reportParseError = `Jest JSON report was not written at ${reportFile}`;
        }

        const exactInventoryMatch =
          !reportParseError &&
          jestSummary !== null &&
          inv.passing > 0 &&
          jestSummary.numPassedTests === inv.passing &&
          jestSummary.numFailedTests === 0 &&
          missingPassingCases.length === 0 &&
          duplicatePassingCases.length === 0 &&
          unexpectedPassingCases.length === 0;

        const ok = runRes.code === 0 && !runRes.timedOut && exactInventoryMatch;
        nodeLane = {
          status: ok ? "passing" : "failing",
          executed: true,
          exitCode: runRes.code,
          timedOut: runRes.timedOut,
          durationMs: runRes.durationMs,
          reportFile,
          jestSummary,
          exactInventoryMatch,
          missingPassingCases: missingPassingCases.slice(0, 20),
          missingPassingCount: missingPassingCases.length,
          duplicatePassingCount: duplicatePassingCases.length,
          unexpectedPassingCount: unexpectedPassingCases.length,
          reportParseError,
          firstFailure: firstFail,
        };
        if (!ok && !firstDivergence) {
          const mismatchReason = reportParseError
            ? reportParseError
            : missingPassingCases.length > 0
              ? `Missing/skipped expected passing case: ${missingPassingCases[0]} (${missingPassingCases.length} missing)`
              : duplicatePassingCases.length > 0
                ? `Duplicate passing case: ${duplicatePassingCases[0]}`
                : unexpectedPassingCases.length > 0
                  ? `Unexpected passing case outside inventory: ${unexpectedPassingCases[0]}`
                  : firstFail?.message ?? (runRes.stderr || runRes.stdout || `exit ${runRes.code}`).trim().slice(0, 400);
          firstDivergence = {
            lane: "react-inventory",
            operation: firstFail
              ? `React ${version} / ${firstFail.suite} :: ${firstFail.test}`
              : missingPassingCases[0]
                ? `React ${version} / ${missingPassingCases[0]}`
                : `React ${version} node lane`,
            engineVersion: runtimeVerification.engineVersion,
            reason: mismatchReason,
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
        const runtimeArgs = [
          path.join(REPO_ROOT, "tests/react-dom/runtime/run.mjs"),
          "--react",
          version,
          ...(compact ? ["--compact"] : []),
          ...(runtimeAll ? ["--all"] : []),
        ];
        const runtimeEnv = {
          ...process.env,
          CARGO_BUILD_JOBS: "2",
          ...(hasLocalV8Archive && !process.env.RUSTY_V8_ARCHIVE ? { RUSTY_V8_ARCHIVE: v8ArchivePath } : {}),
        };
        const runRes = await runCommand(process.execPath, runtimeArgs, {
          timeoutMs, label: `React ${version} runtime`,
          env: runtimeEnv,
        });

        const upstreamReportPath = path.join(
          REPO_ROOT,
          compact ? "target/aot/react-dom-runtime" : "target/react-dom-runtime",
          version,
          "report.json",
        );
        const copiedReportPath = path.join(laneOut, `runtime-${version}.json`);
        let rtReport = null;
        let rtValidationError = null;
        const regressionsVsReference = [];
        const unexpectedPasses = [];
        const missingCases = [];
        const duplicateCases = [];
        let firstRtFail = null;

        if (fs.existsSync(upstreamReportPath)) {
          try {
            fs.copyFileSync(upstreamReportPath, copiedReportPath);
            rtReport = readJson(copiedReportPath);
          } catch (err) {
            rtValidationError = `Failed reading runtime report (${upstreamReportPath}): ${err.message}`;
          }
        } else {
          const tail = (runRes.stderr || runRes.stdout || "").trim().slice(-500);
          rtValidationError = `Runtime lane report not found at ${path.relative(REPO_ROOT, upstreamReportPath)}${tail ? ` (exit ${runRes.code}: ${tail})` : ""}`;
        }

        if (rtReport) {
          if (compact && rtReport.engine?.engine !== "quickjs-ng") {
            rtValidationError = `Compact runtime lane missing quickjs-ng engine identity (got ${JSON.stringify(rtReport.engine?.engine ?? null)})`;
          }
          const cases = Array.isArray(rtReport.cases) ? rtReport.cases : [];
          const expectedTotal = runtimeAll ? inv.total : (runtimeExpectedDoc?.cases?.length ?? inv.excluded);
          if (cases.length === 0 || (rtReport.summary?.total ?? 0) === 0) {
            rtValidationError ??= "Zero-case false-success guard: runtime lane executed 0 cases";
          }
          const seen = new Map();
          for (const c of cases) {
            const key = `${c.suite}\0${c.name}`;
            if (seen.has(key)) duplicateCases.push(`${c.suite}::${c.name}`);
            seen.set(key, c);
            if (c.status !== "pass" && c.status !== "fail") {
              rtValidationError ??= `Unexpected case status ${JSON.stringify(c.status)} for ${c.suite}::${c.name}`;
            }
            if (c.status === "fail" && !firstRtFail) {
              firstRtFail = { suite: c.suite, name: c.name, reason: c.reason ?? "failed" };
            }
          }
          if (!runtimeAll && runtimeExpectedDoc?.cases) {
            for (const exp of runtimeExpectedDoc.cases) {
              const key = `${exp.suite}\0${exp.name}`;
              const act = seen.get(key);
              if (!act) {
                missingCases.push(`${exp.suite}::${exp.name}`);
              } else if (exp.status === "pass" && act.status !== "pass") {
                regressionsVsReference.push({
                  suite: exp.suite,
                  name: exp.name,
                  expected: exp.status,
                  actual: act.status,
                  reason: act.reason ?? null,
                });
              } else if (exp.status !== "pass" && act.status === "pass") {
                unexpectedPasses.push({
                  suite: exp.suite,
                  name: exp.name,
                  expected: exp.status,
                  actual: act.status,
                });
              }
            }
          }
          if (cases.length !== expectedTotal) {
            rtValidationError ??= `Case count mismatch: executed ${cases.length}, expected ${expectedTotal}`;
          }
          if (duplicateCases.length > 0) {
            rtValidationError ??= `Duplicate runtime cases detected: ${duplicateCases[0]} (${duplicateCases.length})`;
          }
          if (missingCases.length > 0) {
            rtValidationError ??= `Missing/skipped runtime cases detected: ${missingCases[0]} (${missingCases.length})`;
          }
        }

        const ok =
          runRes.code === 0 &&
          !runRes.timedOut &&
          rtReport !== null &&
          !rtValidationError &&
          regressionsVsReference.length === 0 &&
          missingCases.length === 0 &&
          duplicateCases.length === 0;

        runtimeLane = {
          engine: compact ? (rtReport?.engine?.engine ?? "quickjs-ng") : "v8",
          engineDetail: rtReport?.engine ?? null,
          execution: runtimeAll ? "document-source-all" : "document-source",
          status: ok ? "passing" : "failing",
          executed: true,
          exitCode: runRes.code,
          timedOut: runRes.timedOut,
          durationMs: runRes.durationMs,
          reportFile: fs.existsSync(copiedReportPath) ? copiedReportPath : null,
          summary: rtReport?.summary ?? null,
          regressionsVsReference,
          unexpectedPasses,
          missingCases: missingCases.slice(0, 20),
          missingCaseCount: missingCases.length,
          duplicateCaseCount: duplicateCases.length,
          validationError: rtValidationError,
          firstFailure: regressionsVsReference[0] ?? firstRtFail,
        };
        if (!ok && !firstDivergence) {
          const firstReg = regressionsVsReference[0];
          firstDivergence = {
            lane: "react-inventory",
            operation: firstReg
              ? `React ${version} runtime / ${firstReg.suite} :: ${firstReg.name}`
              : `React ${version} runtime lane`,
            engineVersion: runtimeVerification.engineVersion,
            reason:
              rtValidationError ??
              firstReg?.reason ??
              (runRes.stderr || runRes.stdout || `exit ${runRes.code}`).trim().slice(0, 400),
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
    partialSelection,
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
 * Guards against zero-case false success, missing files, and duplicate file entries.
 */
export async function runWptDomLane({ outDir, runtimeVerification, filter = null, timeoutMs = 120_000 }) {
  const laneOut = path.join(outDir, "wpt-dom");
  fs.mkdirSync(laneOut, { recursive: true });
  const reportFile = path.join(laneOut, "report.json");
  const allDomCases = readJson(path.join(REPO_ROOT, "tests/wpt/cases.json"));
  const expectedFiles = filter ? allDomCases.filter((f) => f.includes(filter)) : allDomCases;
  const partialFilter = Boolean(filter);

  if (expectedFiles.length === 0) {
    return {
      lane: "wpt-dom",
      status: "failing",
      revision: WPT_REVISION,
      filter,
      partialFilter,
      zeroCaseFailure: true,
      expectedFiles: 0,
      totalFiles: 0,
      totalSubtests: 0,
      passed: 0,
      failed: 0,
      passRate: 0,
      requiredPassRate: 0.95,
      missingFiles: [],
      duplicateFiles: [],
      expectedFailureCount: 0,
      unexpectedFailureCount: 0,
      exceptions: [],
      durationMs: 0,
      reportFile,
      firstDivergence: {
        lane: "wpt-dom",
        operation: "zero-case-guard",
        engineVersion: runtimeVerification.engineVersion,
        reason: `WPT DOM filter ${JSON.stringify(filter)} matched 0 cases (refusing false pass)`,
      },
    };
  }

  const args = [
    "--experimental-vm-modules",
    path.join(REPO_ROOT, "tests/wpt/run.mjs"),
    "--out",
    reportFile,
  ];
  if (filter) args.push("--filter", filter);

  const res = await runCommand(process.execPath, args, { timeoutMs, label: "DOM" });
  let report = null;
  if (fs.existsSync(reportFile)) report = readJson(reportFile);

  const seenFiles = new Set();
  const duplicateFiles = [];
  for (const entry of report?.files ?? []) {
    if (seenFiles.has(entry.file)) duplicateFiles.push(entry.file);
    seenFiles.add(entry.file);
  }
  const missingFiles = Array.isArray(report?.files)
    ? expectedFiles.filter((f) => !seenFiles.has(f))
    : [];
  const zeroCaseFailure =
    !report || (report.totalFiles ?? 0) === 0 || (report.totalSubtests ?? 0) === 0;
  const unexpectedFailures = (report?.failures ?? []).filter((f) => !f.missingFeature);
  const expectedFailures = (report?.failures ?? []).filter((f) => Boolean(f.missingFeature));
  const passRate = report?.passRate ?? 0;
  const requiredPassRate = 0.95;
  const ok =
    res.code === 0 &&
    !res.timedOut &&
    !zeroCaseFailure &&
    missingFiles.length === 0 &&
    duplicateFiles.length === 0 &&
    report.totalFiles === expectedFiles.length &&
    unexpectedFailures.length === 0 &&
    passRate >= requiredPassRate;

  let firstDivergence = null;
  if (!ok) {
    const first = unexpectedFailures[0] ?? report?.failures?.[0];
    let operation = first ? `${first.file} :: ${first.subtest}` : "wpt-dom runner";
    let reason = first?.message ?? (res.stderr || res.stdout || `exit ${res.code}`).trim().slice(0, 400);
    if (zeroCaseFailure) {
      operation = "zero-case-guard";
      reason = `WPT DOM executed ${report?.totalFiles ?? 0} files / ${report?.totalSubtests ?? 0} subtests (expected ${expectedFiles.length} files)`;
    } else if (missingFiles.length > 0) {
      operation = `missing-file:${missingFiles[0]}`;
      reason = `WPT DOM skipped ${missingFiles.length} expected file(s), first: ${missingFiles[0]}`;
    } else if (duplicateFiles.length > 0) {
      operation = `duplicate-file:${duplicateFiles[0]}`;
      reason = `WPT DOM reported duplicate file entry: ${duplicateFiles[0]}`;
    }
    firstDivergence = {
      lane: "wpt-dom",
      operation,
      engineVersion: runtimeVerification.engineVersion,
      reason,
    };
  }

  return {
    lane: "wpt-dom",
    status: ok ? "passing" : "failing",
    revision: report?.revision ?? WPT_REVISION,
    filter,
    partialFilter,
    zeroCaseFailure,
    expectedFiles: expectedFiles.length,
    totalFiles: report?.totalFiles ?? 0,
    totalSubtests: report?.totalSubtests ?? 0,
    passed: report?.passed ?? 0,
    failed: report?.failed ?? 0,
    passRate,
    requiredPassRate,
    missingFiles: missingFiles.slice(0, 20),
    missingFileCount: missingFiles.length,
    duplicateFiles: duplicateFiles.slice(0, 20),
    duplicateFileCount: duplicateFiles.length,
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
 * Deterministically plans disjoint WPT UI execution shards per subset.
 * Preserves exact case IDs including `?query` parameters so every case runs
 * exactly once and large subsets never hit monolithic process timeouts.
 */
export function planWptUiShards(
  inventory,
  engine,
  { subset = null, subsets = null, filter = null, shardSize = 35 } = {},
) {
  const effectiveShardSize = Math.max(1, Math.floor(Number(shardSize) || 35));
  let selectedSubsets;
  if (subset) {
    if (!WPT_UI_SUBSETS.includes(subset)) {
      throw new Error(`Unknown WPT UI subset ${JSON.stringify(subset)}; expected one of: ${WPT_UI_SUBSETS.join(", ")}`);
    }
    selectedSubsets = [subset];
  } else if (Array.isArray(subsets) && subsets.length > 0) {
    for (const s of subsets) {
      if (!WPT_UI_SUBSETS.includes(s)) {
        throw new Error(`Unknown WPT UI subset ${JSON.stringify(s)}; expected one of: ${WPT_UI_SUBSETS.join(", ")}`);
      }
    }
    const wanted = new Set(subsets);
    selectedSubsets = WPT_UI_SUBSETS.filter((s) => wanted.has(s));
  } else {
    selectedSubsets = [...WPT_UI_SUBSETS];
  }

  const shards = [];
  const expectedIds = [];
  const seenExpected = new Set();
  const duplicatePlannedIds = [];

  for (const name of selectedSubsets) {
    const ids = wptUiCasesFor(inventory, engine, { subset: name, filter });
    for (const id of ids) {
      if (seenExpected.has(id)) duplicatePlannedIds.push(id);
      seenExpected.add(id);
      expectedIds.push(id);
    }
    if (ids.length === 0) continue;
    const shardCount = Math.ceil(ids.length / effectiveShardSize);
    for (let idx = 0; idx < shardCount; idx++) {
      const chunk = ids.slice(idx * effectiveShardSize, (idx + 1) * effectiveShardSize);
      shards.push({
        id: `${name}-shard-${idx + 1}-of-${shardCount}`,
        subset: name,
        shardIndex: idx,
        shardCount,
        cases: chunk,
      });
    }
  }

  return {
    engine,
    subsetNames: selectedSubsets,
    shardSize: effectiveShardSize,
    expectedIds,
    duplicatePlannedIds,
    shards,
  };
}

/**
 * Strictly merges WPT UI shard reports by exact unique case ID (including `?query`).
 * Fails closed on zero cases, missing/skipped cases, duplicate cases, unexpected cases,
 * timed-out or errored shards, failing cases, or stale expected failures.
 */
export function mergeWptUiShards({
  engine,
  expectedIds,
  shardReports,
  inventory = null,
  subsetNames = WPT_UI_SUBSETS,
  engineVersion = null,
}) {
  const expectedSet = new Set(expectedIds);
  const seenById = new Map();
  const duplicateCaseIds = [];
  const unexpectedCaseIds = [];
  const timedOutShards = [];
  const erroredShards = [];
  const staleSet = new Set();
  let blockedReason = null;
  let revision = WPT_REVISION;

  const shardSummaries = [];
  for (const entry of shardReports) {
    const shard = entry.shard;
    const rep = entry.report ?? null;
    if (rep?.revision) revision = rep.revision;
    if (entry.timedOut) timedOutShards.push(shard.id);
    if (rep?.status === "blocked" && !blockedReason) {
      blockedReason = rep.reason ?? `Shard ${shard.id} blocked`;
    }
    const badExit = entry.exitCode !== undefined && entry.exitCode !== 0;
    if (!rep || badExit) {
      erroredShards.push({
        shard: shard.id,
        subset: shard.subset,
        timedOut: Boolean(entry.timedOut),
        exitCode: entry.exitCode ?? null,
        error: entry.error ?? "missing shard report",
      });
    }
    if (rep) {
      for (const c of rep.cases ?? []) {
        if (seenById.has(c.file)) {
          duplicateCaseIds.push(c.file);
        } else {
          seenById.set(c.file, c);
        }
        if (!expectedSet.has(c.file)) {
          unexpectedCaseIds.push(c.file);
        }
      }
      for (const st of rep.stale ?? []) {
        staleSet.add(st);
      }
    }
    shardSummaries.push({
      id: shard.id,
      subset: shard.subset,
      plannedCases: shard.cases.length,
      executedCases: rep?.cases?.length ?? 0,
      passedCases: rep?.passed ?? 0,
      failedCases: rep?.failed ?? (rep ? 0 : shard.cases.length),
      subtestsTotal: rep?.subtestsTotal ?? 0,
      subtestsPassed: rep?.subtestsPassed ?? 0,
      status: entry.timedOut
        ? "timeout"
        : !rep || badExit
          ? "error"
          : rep.status ?? (rep.failed > 0 || (rep.stale?.length ?? 0) > 0 ? "failing" : "passing"),
      timedOut: Boolean(entry.timedOut),
      exitCode: entry.exitCode ?? null,
      durationMs: entry.durationMs ?? 0,
      reportFile: entry.reportFile ?? null,
    });
  }

  const orderedCases = [];
  const missingCaseIds = [];
  for (const id of expectedIds) {
    if (seenById.has(id)) {
      orderedCases.push(seenById.get(id));
    } else {
      missingCaseIds.push(id);
    }
  }
  for (const [id, c] of seenById.entries()) {
    if (!expectedSet.has(id)) orderedCases.push(c);
  }

  const stale = [...staleSet].sort();
  const passed = orderedCases.filter((c) => c.pass).length;
  const failed = orderedCases.filter((c) => !c.pass).length;
  const subtestsTotal = orderedCases.reduce((s, c) => s + (c.subtestsTotal ?? 0), 0);
  const subtestsPassed = orderedCases.reduce((s, c) => s + (c.subtestsPassed ?? 0), 0);
  const zeroCaseFailure = expectedIds.length === 0 || orderedCases.length === 0 || subtestsTotal === 0;

  const subsetCaseSets = new Map();
  for (const name of WPT_UI_SUBSETS) {
    if (inventory) {
      subsetCaseSets.set(name, new Set(wptUiCasesFor(inventory, engine, { subset: name })));
    } else {
      const fromShards = shardReports
        .filter((e) => e.shard.subset === name)
        .flatMap((e) => e.shard.cases);
      subsetCaseSets.set(name, new Set(fromShards));
    }
  }
  const bySubset = Object.fromEntries(
    WPT_UI_SUBSETS.map((name) => {
      const subsetSet = subsetCaseSets.get(name) ?? new Set();
      const expectedInSubset = expectedIds.filter((id) => subsetSet.has(id)).length;
      const mine = orderedCases.filter((c) => subsetSet.has(c.file));
      return [
        name,
        {
          expectedFiles: expectedInSubset,
          files: mine.length,
          passed: mine.filter((c) => c.pass).length,
          failed: mine.filter((c) => !c.pass).length,
          missing: Math.max(0, expectedInSubset - mine.length),
          subtestsTotal: mine.reduce((s, c) => s + (c.subtestsTotal ?? 0), 0),
          subtestsPassed: mine.reduce((s, c) => s + (c.subtestsPassed ?? 0), 0),
        },
      ];
    }),
  );

  const hasFailures =
    zeroCaseFailure ||
    failed > 0 ||
    stale.length > 0 ||
    missingCaseIds.length > 0 ||
    duplicateCaseIds.length > 0 ||
    unexpectedCaseIds.length > 0 ||
    timedOutShards.length > 0 ||
    erroredShards.length > 0;

  const status = blockedReason && !hasFailures ? "blocked" : hasFailures ? "failing" : "passing";

  let firstDivergence = null;
  if (status !== "passing") {
    if (blockedReason && !hasFailures) {
      firstDivergence = {
        lane: "wpt-ui",
        operation: "wpt-ui-blocked",
        engineVersion,
        reason: blockedReason,
      };
    } else if (timedOutShards.length > 0) {
      firstDivergence = {
        lane: "wpt-ui",
        operation: `shard-timeout:${timedOutShards[0]}`,
        engineVersion,
        reason: `WPT UI shard timed out: ${timedOutShards.join(", ")}`,
      };
    } else if (zeroCaseFailure) {
      firstDivergence = {
        lane: "wpt-ui",
        operation: "zero-case-guard",
        engineVersion,
        reason: `WPT UI (${engine}) executed ${orderedCases.length}/${expectedIds.length} files and ${subtestsTotal} subtests (refusing false pass)`,
      };
    } else if (duplicateCaseIds.length > 0) {
      firstDivergence = {
        lane: "wpt-ui",
        operation: `duplicate-case:${duplicateCaseIds[0]}`,
        engineVersion,
        reason: `Duplicate WPT UI case ID encountered across shards: ${duplicateCaseIds[0]}`,
      };
    } else if (missingCaseIds.length > 0) {
      firstDivergence = {
        lane: "wpt-ui",
        operation: `missing-case:${missingCaseIds[0]}`,
        engineVersion,
        reason: `Missing/skipped ${missingCaseIds.length} WPT UI case(s), first: ${missingCaseIds[0]}`,
      };
    } else if (unexpectedCaseIds.length > 0) {
      firstDivergence = {
        lane: "wpt-ui",
        operation: `unexpected-case:${unexpectedCaseIds[0]}`,
        engineVersion,
        reason: `Unexpected WPT UI case ID outside shard plan: ${unexpectedCaseIds[0]}`,
      };
    } else {
      const failedCase = orderedCases.find((c) => !c.pass);
      const failedSub = failedCase?.subtests?.find((s) => !s.pass);
      const staleFile = stale[0];
      const errShard = erroredShards[0];
      firstDivergence = {
        lane: "wpt-ui",
        operation: failedCase
          ? `${failedCase.file}${failedSub ? ` :: ${failedSub.name}` : ""}`
          : staleFile
            ? `stale expected failure: ${staleFile}`
            : errShard
              ? `shard-error:${errShard.shard}`
              : "wpt-ui runner",
        engineVersion,
        reason:
          (failedSub?.message && failedSub.message.trim()) ||
          (failedSub?.status ? `subtest status=${failedSub.status}` : null) ||
          (failedCase?.error && failedCase.error.trim()) ||
          (staleFile
            ? "expected failure now passes (stale exception)"
            : errShard?.error ?? "WPT UI failed"),
      };
    }
  }

  return {
    engine,
    revision,
    status,
    reason: blockedReason,
    subsetNames,
    expectedFiles: expectedIds.length,
    total: orderedCases.length,
    passed,
    failed,
    subtestsTotal,
    subtestsPassed,
    zeroCaseFailure,
    missingCaseIds,
    duplicateCaseIds,
    unexpectedCaseIds,
    timedOutShards,
    erroredShards,
    stale,
    bySubset,
    shards: shardSummaries,
    cases: orderedCases,
    firstDivergence,
  };
}

/**
 * Lane 2b: WPT UI/Pointer/Observers/Iframes/Editing/Popover (tests/wpt/ui/run.mjs).
 * Executes deterministic per-subset shards in isolated subprocesses with independent
 * timeouts and strictly merges by unique case ID (including `?query`).
 */
// Each worker owns a separate process and output directory. Keep results in
// inventory order so first-divergence diagnostics never depend on scheduling.
export async function runUiShards(shards, jobs, run) {
  if (!Number.isInteger(jobs) || jobs < 1 || jobs > 16) throw new Error("invalid UI worker count");
  const results = new Array(shards.length);
  let next = 0;
  async function worker() {
    while (next < shards.length) {
      const index = next++;
      results[index] = await run(shards[index]);
    }
  }
  // Drain sibling workers on cancellation before finalizing the partial report.
  const completed = await Promise.allSettled(Array.from({ length: Math.min(jobs, shards.length) }, worker));
  const failure = completed.find((result) => result.status === "rejected");
  if (failure) throw failure.reason;
  return results;
}

export async function runWptUiLane({
  outDir,
  runtimeVerification,
  oxreactBin,
  runtimeBin,
  gpuAdapter,
  lavapipe,
  engine = null,
  subset = null,
  subsets = null,
  filter = null,
  shardSize = 35,
  jobs = 1,
  includeNode = null,
  timeoutMs = 300_000,
}) {
  const effectiveEngine = engine ?? "native";
  const laneOut = path.join(outDir, "wpt-ui");
  fs.mkdirSync(laneOut, { recursive: true });
  const reportFile = path.join(laneOut, `${effectiveEngine}${subset ? `-${subset}` : ""}.json`);
  const inventory = loadWptUiCases();
  const partialFilter = Boolean(
    filter ||
      subset ||
      (Array.isArray(subsets) && subsets.length > 0 && subsets.length < WPT_UI_SUBSETS.length),
  );

  if (effectiveEngine === "native" && !runtimeVerification.protocols?.testControl) {
    return {
      lane: "wpt-ui",
      engine: effectiveEngine,
      subset,
      subsets,
      filter,
      partialFilter,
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

  const plan = planWptUiShards(inventory, effectiveEngine, { subset, subsets, filter, shardSize });
  if (plan.expectedIds.length === 0) {
    return {
      lane: "wpt-ui",
      engine: effectiveEngine,
      subset,
      subsets: plan.subsetNames,
      filter,
      partialFilter,
      zeroCaseFailure: true,
      status: "failing",
      revision: WPT_REVISION,
      expectedFiles: 0,
      totalFiles: 0,
      passedFiles: 0,
      failedFiles: 0,
      subtestsTotal: 0,
      subtestsPassed: 0,
      staleExpectedFailures: [],
      missingCaseIds: [],
      duplicateCaseIds: [],
      timedOutShards: [],
      shards: [],
      bySubset: null,
      knownExceptionCount: 0,
      durationMs: 0,
      reportFile,
      firstDivergence: {
        lane: "wpt-ui",
        operation: "zero-case-guard",
        engineVersion: runtimeVerification.engineVersion,
        reason: `WPT UI (${effectiveEngine}) matched 0 cases for subset=${subset ?? "all"} filter=${filter ?? "none"}`,
      },
    };
  }

  const started = performance.now();
  const shardsDir = path.join(laneOut, "shards", effectiveEngine);
  fs.mkdirSync(shardsDir, { recursive: true });
  const shardReports = await runUiShards(plan.shards, jobs, async (shard) => {
    const casesFile = path.join(shardsDir, `${shard.id}.cases.json`);
    const shardOut = path.join(shardsDir, `${shard.id}.report.json`);
    fs.rmSync(shardOut, { force: true });
    writeJson(casesFile, shard.cases);
    const workerArgs = [];
    if (effectiveEngine === "node") workerArgs.push("--experimental-vm-modules");
    workerArgs.push(
      THIS_FILE,
      "--worker",
      "wpt-ui-shard",
      "--engine",
      effectiveEngine,
      "--runtime-kind",
      runtimeVerification.runtimeKind,
      "--subset",
      shard.subset,
      "--cases-file",
      casesFile,
      "--oxreact-bin",
      oxreactBin,
      "--runtime",
      runtimeBin,
      "--gpu-adapter",
      lavapipe ? "software" : gpuAdapter,
      "--out",
      shardOut,
    );
    const env = buildHarnessEnv({
      directRuntime: true,
      oxreactBin,
      runtimeBin,
      runtimeKind: runtimeVerification.runtimeKind,
      controlTransport: runtimeVerification.controlTransport,
      gpuAdapter,
      lavapipe,
      aotDir: path.join(laneOut, "aot-cache", shard.id),
    });
    const res = await runCommand(process.execPath, workerArgs, {
      env, timeoutMs, label: `${effectiveEngine}/${shard.id} (${shard.cases.length} files)`,
      // Independent of shard size: allow the harness's 30s case timeout,
      // pack command and shutdown, but bound a stuck worker with no results.
      idleMs: 120_000,
    });
    let rep = null;
    let parseErr = null;
    if (fs.existsSync(shardOut)) {
      try {
        rep = readJson(shardOut);
      } catch (err) {
        parseErr = `Invalid shard report JSON: ${err.message}`;
      }
    }
    return {
      shard,
      report: rep,
      reportFile: fs.existsSync(shardOut) ? shardOut : null,
      timedOut: res.timedOut,
      exitCode: res.code,
      durationMs: res.durationMs,
      error: parseErr ?? res.error ?? (res.stderr || res.stdout).trim().slice(-400),
    };
  });

  const merged = mergeWptUiShards({
    engine: effectiveEngine,
    expectedIds: plan.expectedIds,
    shardReports,
    inventory,
    subsetNames: plan.subsetNames,
    engineVersion: runtimeVerification.engineVersion,
  });
  writeJson(reportFile, merged);

  const knownExceptions = [];
  for (const c of merged.cases ?? []) {
    for (const sub of c.subtests ?? []) {
      if (sub.expected && sub.status !== "PASS") {
        knownExceptions.push({ file: c.file, subtest: sub.name, expected: sub.expected });
      }
    }
  }

  // Also run the fast Node WPT UI lane alongside full native runs so all 18 Node UI cases are covered.
  const shouldRunNodeLane =
    effectiveEngine === "native" && (includeNode !== null ? Boolean(includeNode) : !partialFilter);
  let nodeLane = null;
  if (shouldRunNodeLane) {
    const nodePlan = planWptUiShards(inventory, "node", { subset, subsets, filter, shardSize: 50 });
    if (nodePlan.expectedIds.length > 0) {
      const nodeReportFile = path.join(laneOut, "node.json");
      const nodeCasesFile = path.join(laneOut, "node-cases.json");
      const nodeShardReports = [];
      for (const shard of nodePlan.shards) {
        const cFile = path.join(laneOut, "shards", "node", `${shard.id}.cases.json`);
        const rFile = path.join(laneOut, "shards", "node", `${shard.id}.report.json`);
        fs.rmSync(rFile, { force: true });
        writeJson(cFile, shard.cases);
        const res = await runCommand(
          process.execPath,
          [
            "--experimental-vm-modules",
            THIS_FILE,
            "--worker",
            "wpt-ui-shard",
            "--engine",
            "node",
            "--subset",
            shard.subset,
            "--cases-file",
            cFile,
            "--oxreact-bin",
            oxreactBin,
            "--runtime",
            runtimeBin,
            "--out",
            rFile,
          ],
          { timeoutMs: Math.min(timeoutMs, 120_000), label: `node/${shard.id}` },
        );
        nodeShardReports.push({
          shard,
          report: fs.existsSync(rFile) ? readJson(rFile) : null,
          reportFile: fs.existsSync(rFile) ? rFile : null,
          timedOut: res.timedOut,
          exitCode: res.code,
          durationMs: res.durationMs,
          error: res.timedOut ? "node wpt-ui shard timed out" : (res.stderr || res.stdout || null)?.trim().slice(0, 400),
        });
      }
      writeJson(nodeCasesFile, nodePlan.expectedIds);
      const nodeMerged = mergeWptUiShards({
        engine: "node",
        expectedIds: nodePlan.expectedIds,
        shardReports: nodeShardReports,
        inventory,
        subsetNames: nodePlan.subsetNames,
        engineVersion: runtimeVerification.engineVersion,
      });
      writeJson(nodeReportFile, nodeMerged);
      nodeLane = {
        status: nodeMerged.status,
        shards: nodeMerged.shards,
        erroredShards: nodeMerged.erroredShards,
        expectedFiles: nodeMerged.expectedFiles,
        totalFiles: nodeMerged.total,
        passedFiles: nodeMerged.passed,
        failedFiles: nodeMerged.failed,
        subtestsTotal: nodeMerged.subtestsTotal,
        subtestsPassed: nodeMerged.subtestsPassed,
        missingCaseIds: nodeMerged.missingCaseIds,
        duplicateCaseIds: nodeMerged.duplicateCaseIds,
        reportFile: nodeReportFile,
        firstDivergence: nodeMerged.firstDivergence,
      };
    }
  }

  let finalStatus = merged.status;
  let finalFirstDivergence = merged.firstDivergence;
  if (nodeLane && nodeLane.status !== "passing") {
    if (finalStatus === "passing") finalStatus = nodeLane.status;
    if (!finalFirstDivergence) finalFirstDivergence = nodeLane.firstDivergence;
  }

  return {
    lane: "wpt-ui",
    engine: effectiveEngine,
    subset,
    subsets: plan.subsetNames,
    filter,
    partialFilter,
    sharded: true,
    shardSize: plan.shardSize,
    status: finalStatus,
    revision: merged.revision,
    expectedFiles: merged.expectedFiles,
    totalFiles: merged.total,
    passedFiles: merged.passed,
    failedFiles: merged.failed,
    subtestsTotal: merged.subtestsTotal,
    subtestsPassed: merged.subtestsPassed,
    zeroCaseFailure: merged.zeroCaseFailure,
    missingCaseIds: merged.missingCaseIds.slice(0, 30),
    missingCaseCount: merged.missingCaseIds.length,
    duplicateCaseIds: merged.duplicateCaseIds.slice(0, 30),
    duplicateCaseCount: merged.duplicateCaseIds.length,
    timedOutShards: merged.timedOutShards,
    erroredShards: merged.erroredShards,
    staleExpectedFailures: merged.stale,
    bySubset: merged.bySubset,
    shards: merged.shards,
    nodeLane,
    knownExceptionCount: knownExceptions.length,
    durationMs: Number((performance.now() - started).toFixed(2)),
    reportFile,
    firstDivergence: finalFirstDivergence,
  };
}

/**
 * Lane 2c: WPT Canvas 2D subset (tests/wpt/canvas/run.mjs).
 * Guards against zero-case false success, missing files, and duplicate entries.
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
  const allCanvasCases = readJson(path.join(REPO_ROOT, "tests/wpt/canvas/cases.json"));
  const expectedFiles = filter ? allCanvasCases.filter((f) => f.includes(filter)) : allCanvasCases;
  const partialFilter = Boolean(filter);

  if (engine === "native" && !runtimeVerification.protocols?.testControl) {
    return {
      lane: "wpt-canvas",
      engine,
      filter,
      partialFilter,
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

  if (expectedFiles.length === 0) {
    return {
      lane: "wpt-canvas",
      engine,
      filter,
      partialFilter,
      zeroCaseFailure: true,
      status: "failing",
      revision: WPT_REVISION,
      expectedFiles: 0,
      totalFiles: 0,
      passedFiles: 0,
      failedFiles: 0,
      subtestsTotal: 0,
      subtestsPassed: 0,
      missingFiles: [],
      duplicateFiles: [],
      durationMs: 0,
      reportFile,
      firstDivergence: {
        lane: "wpt-canvas",
        operation: "zero-case-guard",
        engineVersion: runtimeVerification.engineVersion,
        reason: `WPT Canvas filter ${JSON.stringify(filter)} matched 0 cases (refusing false pass)`,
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
    controlTransport: runtimeVerification.controlTransport,
    gpuAdapter,
    lavapipe,
    aotDir: path.join(laneOut, "aot-cache"),
  });
  const res = await runCommand(process.execPath, args, { env, timeoutMs, label: "canvas" });
  const report = fs.existsSync(reportFile) ? readJson(reportFile) : null;

  const seenFiles = new Set();
  const duplicateFiles = [];
  for (const c of report?.cases ?? []) {
    if (seenFiles.has(c.file)) duplicateFiles.push(c.file);
    seenFiles.add(c.file);
  }
  const missingFiles = report?.cases ? expectedFiles.filter((f) => !seenFiles.has(f)) : [];
  const zeroCaseFailure =
    !report || (report.total ?? 0) === 0 || (report.subtestsTotal ?? 0) === 0;
  const stale = report?.stale ?? [];
  const ok =
    res.code === 0 &&
    !res.timedOut &&
    !zeroCaseFailure &&
    missingFiles.length === 0 &&
    duplicateFiles.length === 0 &&
    stale.length === 0 &&
    (report?.failed ?? 1) === 0 &&
    report.total === expectedFiles.length;

  let firstDivergence = null;
  if (!ok && report?.status !== "blocked") {
    const failedCase = report?.cases?.find((c) => !c.pass);
    const failedSub = failedCase?.subtests?.find((s) => !s.pass);
    let operation = failedCase ? `${failedCase.file}${failedSub ? ` :: ${failedSub.name}` : ""}` : "wpt-canvas runner";
    let reason = failedSub?.message ?? failedCase?.error ?? (res.stderr || res.stdout || `exit ${res.code}`).trim().slice(0, 400);
    if (zeroCaseFailure) {
      operation = "zero-case-guard";
      reason = `WPT Canvas executed ${report?.total ?? 0} files / ${report?.subtestsTotal ?? 0} subtests (expected ${expectedFiles.length} files)`;
    } else if (missingFiles.length > 0) {
      operation = `missing-file:${missingFiles[0]}`;
      reason = `WPT Canvas skipped ${missingFiles.length} expected file(s), first: ${missingFiles[0]}`;
    } else if (duplicateFiles.length > 0) {
      operation = `duplicate-file:${duplicateFiles[0]}`;
      reason = `WPT Canvas reported duplicate file: ${duplicateFiles[0]}`;
    } else if (stale.length > 0) {
      operation = `stale:${stale[0]}`;
      reason = `WPT Canvas stale expected failure now passes: ${stale[0]}`;
    }
    firstDivergence = {
      lane: "wpt-canvas",
      operation,
      engineVersion: runtimeVerification.engineVersion,
      reason,
    };
  }

  return {
    lane: "wpt-canvas",
    engine,
    filter,
    partialFilter,
    zeroCaseFailure,
    status: report?.status === "blocked" ? "blocked" : ok ? "passing" : "failing",
    revision: report?.revision ?? WPT_REVISION,
    expectedFiles: expectedFiles.length,
    totalFiles: report?.total ?? 0,
    passedFiles: report?.passed ?? 0,
    failedFiles: report?.failed ?? 0,
    subtestsTotal: report?.subtestsTotal ?? 0,
    subtestsPassed: report?.subtestsPassed ?? 0,
    missingFiles: missingFiles.slice(0, 20),
    missingFileCount: missingFiles.length,
    duplicateFiles: duplicateFiles.slice(0, 20),
    duplicateFileCount: duplicateFiles.length,
    staleExpectedFailures: stale,
    durationMs: res.durationMs,
    reportFile,
    firstDivergence,
  };
}

/**
 * Lane 2d: WPT Scrollbars subset (tests/wpt/scrollbars/run.mjs).
 * Guards against zero-case false success, missing harness/pair cases, and duplicates.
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
  const scrollbarCases = readJson(path.join(REPO_ROOT, "tests/wpt/scrollbars/cases.json"));
  const expectedHarness = filter
    ? scrollbarCases.harness.filter((f) => f.includes(filter))
    : scrollbarCases.harness;
  const expectedPairs = filter
    ? Object.keys(scrollbarCases.pairs).filter((f) => f.includes(filter))
    : Object.keys(scrollbarCases.pairs);
  const partialFilter = Boolean(filter);

  if (engine === "native" && !runtimeVerification.protocols?.testControl) {
    return {
      lane: "wpt-scrollbars",
      engine,
      filter,
      partialFilter,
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

  if (expectedHarness.length === 0 && expectedPairs.length === 0) {
    return {
      lane: "wpt-scrollbars",
      engine,
      filter,
      partialFilter,
      zeroCaseFailure: true,
      status: "failing",
      revision: WPT_REVISION,
      expectedHarnessFiles: 0,
      expectedPairs: 0,
      subtestsTotal: 0,
      subtestsPassed: 0,
      pairsTotal: 0,
      pairsPassed: 0,
      unexpected: [],
      durationMs: 0,
      reportFile: path.join(laneOut, "summary.json"),
      firstDivergence: {
        lane: "wpt-scrollbars",
        operation: "zero-case-guard",
        engineVersion: runtimeVerification.engineVersion,
        reason: `WPT Scrollbars filter ${JSON.stringify(filter)} matched 0 harness files and 0 pairs`,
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
    controlTransport: runtimeVerification.controlTransport,
    gpuAdapter,
    lavapipe,
    aotDir: path.join(laneOut, "aot-cache"),
  });
  const res = await runCommand(process.execPath, args, { env, timeoutMs, label: "scrollbars" });
  const summaryFile = path.join(laneOut, "summary.json");
  const report = fs.existsSync(summaryFile) ? readJson(summaryFile) : null;
  const unexpected = report?.unexpected ?? [];

  const seenHarness = new Set();
  const duplicateHarness = [];
  for (const c of report?.harness?.cases ?? []) {
    if (seenHarness.has(c.file)) duplicateHarness.push(c.file);
    seenHarness.add(c.file);
  }
  const missingHarness = report ? expectedHarness.filter((f) => !seenHarness.has(f)) : [];

  const seenPairs = new Set();
  const duplicatePairs = [];
  for (const p of report?.pairs ?? []) {
    if (seenPairs.has(p.file)) duplicatePairs.push(p.file);
    seenPairs.add(p.file);
  }
  const missingPairs = report ? expectedPairs.filter((f) => !seenPairs.has(f)) : [];

  const zeroCaseFailure =
    !report ||
    (expectedHarness.length > 0 && (report.harness?.subtestsTotal ?? 0) === 0) ||
    (expectedPairs.length > 0 && (report.pairs?.length ?? 0) === 0);

  const ok =
    res.code === 0 &&
    !res.timedOut &&
    !zeroCaseFailure &&
    missingHarness.length === 0 &&
    missingPairs.length === 0 &&
    duplicateHarness.length === 0 &&
    duplicatePairs.length === 0 &&
    unexpected.length === 0;

  let firstDivergence = null;
  if (!ok) {
    let operation = unexpected[0] ?? "wpt-scrollbars runner";
    let reason = unexpected[0]
      ? `unexpected scrollbar WPT failure: ${unexpected[0]}`
      : (res.stderr || res.stdout || `exit ${res.code}`).trim().slice(0, 400);
    if (zeroCaseFailure) {
      operation = "zero-case-guard";
      reason = "WPT Scrollbars executed 0 subtests or 0 expected reference pairs";
    } else if (missingHarness.length > 0) {
      operation = `missing-harness:${missingHarness[0]}`;
      reason = `WPT Scrollbars skipped ${missingHarness.length} harness file(s), first: ${missingHarness[0]}`;
    } else if (missingPairs.length > 0) {
      operation = `missing-pair:${missingPairs[0]}`;
      reason = `WPT Scrollbars skipped ${missingPairs.length} reference pair(s), first: ${missingPairs[0]}`;
    } else if (duplicateHarness.length > 0 || duplicatePairs.length > 0) {
      operation = `duplicate:${duplicateHarness[0] ?? duplicatePairs[0]}`;
      reason = `WPT Scrollbars reported duplicate case entry`;
    }
    firstDivergence = {
      lane: "wpt-scrollbars",
      operation,
      engineVersion: runtimeVerification.engineVersion,
      reason,
    };
  }

  return {
    lane: "wpt-scrollbars",
    engine,
    filter,
    partialFilter,
    zeroCaseFailure,
    status: ok ? "passing" : "failing",
    revision: report?.revision ?? WPT_REVISION,
    expectedHarnessFiles: expectedHarness.length,
    harnessFiles: report?.harness?.cases?.length ?? 0,
    subtestsTotal: report?.harness?.subtestsTotal ?? 0,
    subtestsPassed: report?.harness?.subtestsPassed ?? 0,
    expectedPairs: expectedPairs.length,
    pairsTotal: report?.pairs?.length ?? 0,
    pairsPassed: report?.pairs?.filter((p) => p.pass).length ?? 0,
    missingHarnessCount: missingHarness.length,
    missingPairCount: missingPairs.length,
    duplicateCount: duplicateHarness.length + duplicatePairs.length,
    unexpected,
    durationMs: res.durationMs,
    reportFile: summaryFile,
    firstDivergence,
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
  fs.rmSync(resultJsonPath, { force: true });
  const env = buildHarnessEnv({
    oxreactBin,
    runtimeBin,
    runtimeKind: runtimeVerification.runtimeKind,
    controlTransport: runtimeVerification.controlTransport,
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
    { env, timeoutMs, label: appName },
  );
  if (!res.error && fs.existsSync(resultJsonPath)) {
    const parsed = readJson(resultJsonPath);
    if (parsed.pass && res.code !== 0) {
      parsed.pass = false;
      parsed.error = `comparison worker exited ${res.signal ?? res.code}`;
    }
    parsed.durationMs = res.durationMs;
    return parsed;
  }
  return {
    app: appName,
    mode: "headless",
    pass: false,
    error: res.timedOut
      ? `compare-app timed out after ${timeoutMs}ms`
      : (res.error || res.stderr || res.stdout || `worker exited ${res.code}`).trim().slice(-600),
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
  expectedApps = null,
  outDir,
  oxreactBin,
  runtimeBin,
  variant,
  runtimeVerification,
  gpuAdapter,
  lavapipe,
  timeoutMs = 180_000,
}) {
  const partialSelection = Boolean(
    Array.isArray(expectedApps) &&
      (apps.length < expectedApps.length || expectedApps.some((a) => !apps.includes(a))),
  );
  if (apps.length === 0) {
    const emptySummary = {
      lane: laneName,
      status: "failing",
      partialSelection: true,
      zeroCaseFailure: true,
      tolerance: { ...APP_SCREENSHOT_TOLERANCE, domState: "exact" },
      total: 0,
      passed: 0,
      failed: 0,
      blocked: 0,
      exceptions: [],
      firstDivergence: {
        lane: laneName,
        operation: "zero-case-guard",
        engineVersion: runtimeVerification.engineVersion,
        reason: `App lane ${laneName} selected 0 apps (refusing false pass)`,
      },
      apps: [],
    };
    writeJson(path.join(outDir, laneName, "summary.json"), emptySummary);
    return emptySummary;
  }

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
    if (res.pass && !res.blocked && (res.checkpointsTotal ?? 0) === 0) {
      res.pass = false;
      res.error = `false-pass guard: ${appName} reported pass=true with 0 checkpoints`;
    }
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
    partialSelection,
    zeroCaseFailure: false,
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
    controlTransport: runtimeVerification.controlTransport,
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
    const r = await runCommand(process.execPath, reftestArgs, { env, timeoutMs, label: "iframes reftest" });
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
      { env, timeoutMs: Math.min(timeoutMs, 90_000), label: file },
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

// A macOS bundle launches its Mach-O and stores the pack separately.
// Accept the bundle, its inner binary or the original --out stem.
export function packagedLaunch(input) {
  const resolved = path.resolve(input);
  const stem = resolved.endsWith(".app") ? resolved.slice(0, -4) : resolved;
  const launched = launchable(stem);
  const { executable } = launched;
  if (path.basename(path.dirname(executable)) === "MacOS") {
    const pack = path.resolve(path.dirname(executable), "../Resources/app.oxpak");
    return { executable, pack, bytes: fs.statSync(executable).size + fs.statSync(pack).size };
  }
  return { executable, pack: executable, bytes: launched.bytes };
}

function inspectedPackValid(launched, inspection) {
  // The CLI validates a standalone bundle pack directly. Only appended
  // packages have an outer trailer and must pass its CRC check as well.
  return Boolean(inspection?.pack) && (launched.pack !== launched.executable
    ? inspection.container === "standalone-oxpak" && !inspection.trailer && inspection.file_bytes === fs.statSync(launched.pack).size
    : inspection.trailer?.crc_valid === true);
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
  reuseBinary = null,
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

  if (!reuseBinary && !fs.existsSync(path.join(EXCALIDRAW_BUILD_DIR, "index.html"))) {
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

  // 2. Pack Excalidraw (or verify a prebuilt binary via --reuse-excalidraw-binary)
  const packedName = `excalidraw-${runtimeVerification.runtimeKind}`;
  const packedTarget = path.join(buildOut, packedName);
  const configPath = path.join(REPO_ROOT, "apps/excalidraw/oxreact.config.ts");
  const aotDir = path.join(laneOut, "aot-cache");
  const env = buildHarnessEnv({
    oxreactBin,
    runtimeBin,
    runtimeKind: runtimeVerification.runtimeKind,
    controlTransport: runtimeVerification.controlTransport,
    gpuAdapter,
    lavapipe,
    aotDir,
  });

  let packaging = {
    pass: false,
    reused: Boolean(reuseBinary),
    reusedFrom: reuseBinary ? path.resolve(reuseBinary) : null,
    aotDir,
    sizeLimitBytes: MAX_BINARY_BYTES,
    requiredEnv: EXCALIDRAW_D2_ENV,
    exitCode: 0,
    durationMs: 0,
  };
  let executablePath = null;

  if (reuseBinary) {
    const launched = packagedLaunch(reuseBinary);
    if (!fs.statSync(launched.executable).isFile()) {
      packaging.error = `Reused Excalidraw binary is not a file: ${launched.executable}`;
    } else {
      executablePath = launched.executable;
      const { bytes } = launched;
      const withinLimit = bytes <= MAX_BINARY_BYTES;
      const inspectRes = await runCommand(oxreactBin, ["inspect", "--dump-pack", executablePath, "--json"], {
        timeoutMs: 60_000,
      });
      const inspectJson = inspectRes.code === 0 ? JSON.parse(inspectRes.stdout) : null;
      const crcValid = inspectedPackValid(launched, inspectJson);

      // Verify embedded runtime identity & AOT metadata match selected runtimeKind/variant.
      const markerScan = scanBinaryMarkers(executablePath, [
        COMPACT_ABI_MARKER_PREFIX,
        COMPACT_DEV_MARKER,
        COMPACT_SEALED_MARKER,
        ...V8_BINARY_MARKERS,
      ]);
      const foundV8 = V8_BINARY_MARKERS.filter((m) => markerScan.matched.includes(m));
      const hasCompact =
        Boolean(markerScan.compactAbiMarker) ||
        markerScan.matched.includes(COMPACT_DEV_MARKER) ||
        markerScan.matched.includes(COMPACT_SEALED_MARKER);
      const packMeta = inspectPackAotMetadata(launched.pack);
      const verifyErrors = [];

      if (runtimeVerification.runtimeKind === "compact") {
        if (foundV8.length > 0) {
          verifyErrors.push(`Reused compact Excalidraw binary contains V8 markers: ${foundV8.join(", ")}`);
        }
        if (!hasCompact) {
          verifyErrors.push("Reused compact Excalidraw binary lacks QuickJS-ng compact runtime markers");
        }
        if (variant === "B" && packMeta.manifest) {
          verifyErrors.push("Variant B requires source-only pack, but reused binary contains /__oxreact_aot/manifest.json");
        }
        if (variant !== "B") {
          if (!packMeta.manifest) {
            verifyErrors.push(`Variant ${variant} requires /__oxreact_aot/manifest.json in reused Excalidraw pack`);
          } else if (
            runtimeVerification.descriptor?.engineBuild &&
            packMeta.manifest.target?.engineBuild &&
            packMeta.manifest.target.engineBuild !== runtimeVerification.descriptor.engineBuild
          ) {
            verifyErrors.push(
              `Reused Excalidraw AOT engineBuild (${packMeta.manifest.target.engineBuild}) does not match selected compact runtime (${runtimeVerification.descriptor.engineBuild})`,
            );
          }
        }
      } else if (hasCompact) {
        verifyErrors.push("Reused V8 Excalidraw binary unexpectedly contains compact runtime markers");
      }

      if (!withinLimit) verifyErrors.push(`Binary size ${bytes} exceeds MAX_BINARY_BYTES (${MAX_BINARY_BYTES})`);
      if (!crcValid || inspectRes.code !== 0) verifyErrors.push("oxreact inspect --dump-pack failed or CRC invalid");

      packaging = {
        ...packaging,
        pass: verifyErrors.length === 0,
        binaryPath: executablePath,
        binarySha256: sha256File(executablePath),
        ...(launched.pack !== executablePath ? { packSha256: sha256File(launched.pack) } : {}),
        bytes,
        sizeMiB: Number((bytes / 1024 / 1024).toFixed(2)),
        withinLimit,
        crcValid,
        packEntries: inspectJson?.pack?.entry_count ?? null,
        packBytes: inspectJson?.pack?.total_bytes ?? null,
        v8Markers: foundV8,
        compactAbiMarker: markerScan.compactAbiMarker,
        aotManifestPresent: Boolean(packMeta.manifest),
        aotEntryCount: Array.isArray(packMeta.manifest?.entries) ? packMeta.manifest.entries.length : 0,
        error: verifyErrors.length > 0 ? verifyErrors.join("; ") : null,
      };
    }
  } else {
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

    const packRes = await runCommand(oxreactBin, buildArgs, { env, timeoutMs: Math.min(timeoutMs, 300_000), label: "package" });
    packaging.exitCode = packRes.code;
    packaging.durationMs = packRes.durationMs;
    try {
      submodule.statusAfterBuild = submoduleStatus();
      submodule.cleanAfterBuild = submodule.statusAfterBuild === "";
      submodule.clean = submodule.clean && submodule.cleanAfterBuild;
    } catch (err) {
      submodule.cleanAfterBuild = false;
      submodule.clean = false;
      submodule.afterBuildError = err.message;
    }
    if (packRes.code === 0 && !packRes.timedOut) {
      const launched = packagedLaunch(packedTarget);
      executablePath = launched.executable;
      const inspectRes = await runCommand(oxreactBin, ["inspect", "--dump-pack", executablePath, "--json"], {
        timeoutMs: 60_000,
      });
      const inspectJson = inspectRes.code === 0 ? JSON.parse(inspectRes.stdout) : null;
      const withinLimit = launched.bytes <= MAX_BINARY_BYTES;
      const crcValid = inspectedPackValid(launched, inspectJson);
      packaging = {
        ...packaging,
        pass: withinLimit && crcValid && inspectRes.code === 0,
        binaryPath: executablePath,
        binarySha256: sha256File(executablePath),
        ...(launched.pack !== executablePath ? { packSha256: sha256File(launched.pack) } : {}),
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
        fs.rmSync(e2eJson, { force: true });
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
          { env, timeoutMs, label: "e2e" },
        );
        e2e = !r.error && fs.existsSync(e2eJson)
          ? { ...readJson(e2eJson), durationMs: r.durationMs }
          : {
              status: "failing",
              error: (r.error || r.stderr || r.stdout || `exit ${r.code}`).trim().slice(-600),
              durationMs: r.durationMs,
            };
        if (r.code !== 0 && e2e.status === "passing") {
          e2e.status = "failing";
          e2e.error = `worker exited ${r.signal ?? r.code}`;
        }
        if (
          e2e.status === "passing" &&
          (e2e.domComparison?.total !== 20 ||
            e2e.domComparison?.matched !== 20 ||
            e2e.engines?.native?.passed !== 20)
        ) {
          e2e.status = "failing";
          e2e.error = `Excalidraw E2E count guard failed: expected 20/20 checkpoints, got native=${e2e.engines?.native?.passed}/${e2e.engines?.native?.total}, matched=${e2e.domComparison?.matched}/${e2e.domComparison?.total}`;
        }
      }

      if (runScenes) {
        const scenesOut = path.join(laneOut, "scenes");
        const scenesJson = path.join(scenesOut, "summary.json");
        fs.mkdirSync(scenesOut, { recursive: true });
        fs.rmSync(scenesJson, { force: true });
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
          { env, timeoutMs, label: "scenes" },
        );
        scenes = !r.error && fs.existsSync(scenesJson)
          ? { ...readJson(scenesJson), durationMs: r.durationMs }
          : {
              status: "failing",
              error: (r.error || r.stderr || r.stdout || `exit ${r.code}`).trim().slice(-600),
              durationMs: r.durationMs,
            };
        if (r.code !== 0 && scenes.status === "passing") {
          scenes.status = "failing";
          scenes.error = `worker exited ${r.signal ?? r.code}`;
        }
        if (scenes.status === "passing" && (scenes.total !== 10 || scenes.passed !== 10)) {
          scenes.status = "failing";
          scenes.error = `Excalidraw scenes count guard failed: expected 10/10 scenes, got ${scenes.passed}/${scenes.total}`;
        }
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

// Compact passes eight iframe subtests and both full popover invoker pages.
// Drop only their V8 exceptions so a regression fails the compact lane.
export function uiExpectations(runtimeKind, platform = process.platform) {
  const expected = loadWptUiExpected();
  if (runtimeKind === "compact") {
    delete expected.native["html/semantics/popovers/popover-invoking-attribute-hint.html"];
    delete expected.native["html/semantics/popovers/popover-invoking-attribute.html"];
    // On Windows, input.ts fires contextmenu on release after light dismissal.
    // The handler's new popover must stay open. Other hosts fire it on press.
    if (platform === "win32") {
      delete expected.native["html/semantics/popovers/popover-light-dismiss-contextmenu.html::Popovers should not be light dismissed during contextmenu event."];
    }
    const promise = "html/webappapis/scripting/processing-model-2/integration-with-the-javascript-job-queue/promise-job-incumbent.html";
    delete expected.native["custom-elements/registries/per-document.html::Discarding the browsing context must not change window.customElements"];
    delete expected.native[`${promise}::Sanity check: this all works as expected with no promises involved`];
    for (const handler of ["Fulfillment handler on fulfilled promise", "Rejection handler on rejected promise", "Thenable resolution"]) {
      delete expected.native[`${promise}::${handler}`];
      delete expected.native[`${promise}::${handler}, using backup incumbent settings object stack`];
    }
  }
  return expected;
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
  if (mode === "wpt-ui-shard") {
    const engine = opts.engine || "native";
    const subset = opts.subset;
    const shardCases = readJson(opts["cases-file"]);
    const syntheticInventory = { [subset]: { [engine]: shardCases } };
    let completed = 0;
    console.error(`[case] starting ${shardCases[0]}`);
    const summary = await runUiWpt({
      engine,
      subset,
      cases: syntheticInventory,
      expected: uiExpectations(opts["runtime-kind"]),
      outPath: opts.out,
      oxreactBin: opts["oxreact-bin"],
      runtimeBin: opts.runtime,
      gpuAdapter: opts["gpu-adapter"] || "auto",
      timeoutMs: Number(opts["case-timeout-ms"] || 30_000),
      onResult: (result) => {
        const next = shardCases[++completed];
        console.error(`[case] ${completed}/${shardCases.length} ${result.pass ? "pass" : "fail"} ${result.file} next=${next ?? "done"}`);
      },
    });
    if (summary.status === "failing") process.exitCode = 1;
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
