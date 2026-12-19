// SPDX-License-Identifier: MIT
// Compatibility matrix report normalization, tracked-results immutability guard,
// first-divergence extraction, M3/M8 gate evaluation, and Markdown rendering.

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

import { REACT_VERSIONS } from "../../tests/react-dom/versions.mjs";
import { sha256File } from "./matrix-pack.mjs";
import { REPO_ROOT } from "./matrix-runtime.mjs";

export const MATRIX_SCHEMA_VERSION = 1;

export const PROMOTION_REQUIRED_LANES = Object.freeze([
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

function readJsonIfExists(filePath) {
  if (!filePath || !fs.existsSync(filePath)) return null;
  try {
    return JSON.parse(fs.readFileSync(filePath, "utf8"));
  } catch {
    return null;
  }
}

function walkFiles(dir, baseDir, out) {
  if (!fs.existsSync(dir)) return;
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const abs = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      walkFiles(abs, baseDir, out);
    } else if (entry.isFile()) {
      const rel = path.relative(baseDir, abs).split(path.sep).join("/");
      const stat = fs.statSync(abs);
      out.set(rel, { size: stat.size, sha256: sha256File(abs) });
    }
  }
}

/**
 * Snapshots every git-tracked result file under `tests/results/**` and
 * `tests/react-dom/runtime/results*.json` so the matrix runner proves
 * zero tracked result files were rewritten during execution.
 * Falls back to directory traversal in non-git directories (e.g. unit tests).
 */
export function snapshotTrackedResults(repoRoot = REPO_ROOT) {
  const map = new Map();
  if (fs.existsSync(path.join(repoRoot, ".git"))) {
    try {
      const raw = execFileSync(
        "git",
        ["ls-files", "-z", "--", "tests/results", "tests/react-dom/runtime"],
        { cwd: repoRoot, encoding: "utf8", maxBuffer: 16 * 1024 * 1024, timeout: 15_000 },
      );
      for (const rel of raw.split("\0")) {
        if (!rel) continue;
        if (
          rel.startsWith("tests/react-dom/runtime/") &&
          !(path.basename(rel).startsWith("results") && rel.endsWith(".json"))
        ) {
          continue;
        }
        const abs = path.join(repoRoot, rel);
        if (fs.existsSync(abs) && fs.statSync(abs).isFile()) {
          map.set(rel, { size: fs.statSync(abs).size, sha256: sha256File(abs) });
        }
      }
      return map;
    } catch {
      // Fall through to directory walk if git is unavailable.
    }
  }
  walkFiles(path.join(repoRoot, "tests/results"), repoRoot, map);
  const runtimeDir = path.join(repoRoot, "tests/react-dom/runtime");
  if (fs.existsSync(runtimeDir)) {
    for (const entry of fs.readdirSync(runtimeDir)) {
      if (entry.startsWith("results") && entry.endsWith(".json")) {
        const abs = path.join(runtimeDir, entry);
        if (fs.statSync(abs).isFile()) {
          const rel = path.relative(repoRoot, abs).split(path.sep).join("/");
          map.set(rel, { size: fs.statSync(abs).size, sha256: sha256File(abs) });
        }
      }
    }
  }
  return map;
}

/**
 * Compares pre-run and post-run snapshots of tracked results.
 */
export function verifyTrackedResultsUnchanged(beforeMap, afterMap) {
  const added = [];
  const removed = [];
  const modified = [];

  for (const [rel, after] of afterMap.entries()) {
    const before = beforeMap.get(rel);
    if (!before) {
      added.push(rel);
    } else if (before.size !== after.size || before.sha256 !== after.sha256) {
      modified.push(rel);
    }
  }
  for (const rel of beforeMap.keys()) {
    if (!afterMap.has(rel)) removed.push(rel);
  }
  added.sort();
  removed.sort();
  modified.sort();
  return {
    unchanged: added.length === 0 && removed.length === 0 && modified.length === 0,
    checkedFiles: beforeMap.size,
    added,
    removed,
    modified,
  };
}

/**
 * Collects all known, preserved exceptions across executed lanes (kept separate
 * from gating failures as required by M3 and M8).
 */
export function collectKnownExceptions(lanes) {
  const exceptions = {
    react: [],
    wpt: [],
    apps: [],
  };
  if (lanes["react-inventory"]?.exceptions) {
    exceptions.react = lanes["react-inventory"].exceptions;
  }
  for (const wptLane of ["wpt-dom", "wpt-ui", "wpt-canvas", "wpt-scrollbars"]) {
    const data = lanes[wptLane];
    if (!data) continue;
    const count =
      data.expectedFailureCount ??
      data.knownExceptionCount ??
      (Array.isArray(data.exceptions) ? data.exceptions.length : 0);
    if (count > 0) {
      exceptions.wpt.push({ lane: wptLane, knownExceptions: count });
    }
  }
  for (const appLane of ["react-apps", "interactive-apps", "library-apps", "workbench"]) {
    const data = lanes[appLane];
    if (!data?.exceptions) continue;
    for (const ex of data.exceptions) {
      exceptions.apps.push({ lane: appLane, ...ex });
    }
  }
  return exceptions;
}

/**
 * Extracts the first divergence across runtime verification, tracked-results
 * cleanliness, and executed lanes in deterministic lane order.
 */
export function extractFirstDivergence({ runtimeVerification, trackedResults, lanes }) {
  if (runtimeVerification && !runtimeVerification.valid) {
    return {
      lane: "runtime-verification",
      operation: "verify-selected-runtime",
      engine: runtimeVerification.detectedEngine ?? null,
      engineVersion: runtimeVerification.engineVersion ?? null,
      runtimeSha256: runtimeVerification.sha256 ?? null,
      reason: runtimeVerification.errors?.[0] ?? "selected runtime failed verification",
    };
  }
  if (trackedResults && !trackedResults.unchanged) {
    const mutated = trackedResults.modified[0] ?? trackedResults.added[0] ?? trackedResults.removed[0];
    return {
      lane: "isolation-guard",
      operation: `tracked-result-mutated:${mutated}`,
      engine: runtimeVerification?.detectedEngine ?? null,
      engineVersion: runtimeVerification?.engineVersion ?? null,
      runtimeSha256: runtimeVerification?.sha256 ?? null,
      reason: `Tracked result file was unexpectedly modified: ${mutated}`,
    };
  }
  for (const [laneName, laneData] of Object.entries(lanes ?? {})) {
    if (!laneData || laneData.status === "passing") continue;
    if (laneData.firstDivergence) {
      return {
        lane: laneData.firstDivergence.lane ?? laneName,
        operation: laneData.firstDivergence.operation ?? laneName,
        engine: runtimeVerification?.detectedEngine ?? null,
        engineVersion: laneData.firstDivergence.engineVersion ?? runtimeVerification?.engineVersion ?? null,
        runtimeSha256: runtimeVerification?.sha256 ?? null,
        reason: laneData.firstDivergence.reason ?? `${laneName} ${laneData.status}`,
      };
    }
    return {
      lane: laneName,
      operation: laneName,
      engine: runtimeVerification?.detectedEngine ?? null,
      engineVersion: runtimeVerification?.engineVersion ?? null,
      runtimeSha256: runtimeVerification?.sha256 ?? null,
      reason: laneData.reason ?? `${laneName} reported status=${laneData.status}`,
    };
  }
  return null;
}

/**
 * Builds independent per-domain compatibility summaries so release gates and
 * diagnostic consumers can evaluate React/DOM, non-frame applications, frames,
 * Excalidraw, accessibility/input, and negative checks without unrelated
 * failures in one domain masking passing evidence in another.
 * Does NOT weaken `gates.promotionAllowed`.
 */
export function buildDomainSummaries({ lanes = {}, accessibility = null, runtimeVerification = null } = {}) {
  const summarizeGroup = (laneNames) => {
    const present = [];
    const missing = [];
    const passing = [];
    const failing = [];
    const blocked = [];
    let firstDivergence = null;

    for (const name of laneNames) {
      const data = lanes[name];
      if (!data) {
        missing.push(name);
        continue;
      }
      present.push(name);
      if (data.status === "passing") {
        passing.push(name);
      } else if (data.status === "blocked") {
        blocked.push(name);
        if (!firstDivergence && data.firstDivergence) firstDivergence = data.firstDivergence;
      } else {
        failing.push(name);
        if (!firstDivergence) {
          firstDivergence = data.firstDivergence ?? {
            lane: name,
            operation: name,
            engineVersion: runtimeVerification?.engineVersion ?? null,
            reason: data.reason ?? `${name} status=${data.status}`,
          };
        }
      }
    }

    let status;
    if (failing.length > 0) status = "fail";
    else if (blocked.length > 0) status = "blocked";
    else if (missing.length > 0) status = "missing";
    else status = "pass";

    return {
      status,
      lanes: laneNames,
      present,
      missing,
      passing,
      failing,
      blocked,
      firstDivergence,
    };
  };

  const reactAndDom = summarizeGroup(["react-inventory", "wpt-dom", "wpt-ui", "wpt-canvas", "wpt-scrollbars"]);
  const nonFrameApps = summarizeGroup(["react-apps", "interactive-apps", "library-apps", "workbench"]);
  const framesDomain = summarizeGroup(["frames"]);
  const existingApplications = {
    ...summarizeGroup(["react-apps", "interactive-apps", "library-apps", "workbench", "frames"]),
    nonFrameApps,
    frames: framesDomain,
  };
  const excalidraw = summarizeGroup(["excalidraw"]);
  const negatives = summarizeGroup(["negatives"]);

  let accessibilityAndInput;
  if (accessibility) {
    const a11yPass = accessibility.passed === true || accessibility.status === "pass" || accessibility.status === "passing";
    accessibilityAndInput = {
      status: a11yPass ? "pass" : accessibility.status === "blocked" ? "blocked" : "fail",
      supplied: true,
      reportPath: accessibility.reportPath ?? null,
      detail: accessibility.summary ?? accessibility.detail ?? null,
      firstDivergence: a11yPass
        ? null
        : {
            lane: "accessibility",
            operation: accessibility.firstFailure ?? "accessibility-check",
            engineVersion: runtimeVerification?.engineVersion ?? null,
            reason: accessibility.reason ?? "accessibility check did not pass",
          },
    };
  } else {
    accessibilityAndInput = {
      status: "missing",
      supplied: false,
      reportPath: null,
      detail: "No accessibility evidence report attached (supply --accessibility <report.json>)",
      firstDivergence: null,
    };
  }

  return {
    reactAndDom,
    existingApplications,
    excalidraw,
    accessibilityAndInput,
    negatives,
  };
}

/**
 * Evaluates both scoped execution gates and full M3/M8 promotion gates.
 * Guards against zero-case false success, skipped/missing cases, duplicate case IDs,
 * partial-filter false promotion, and provenance tampering.
 */
export function evaluateMatrixGates({
  milestone = "M3",
  runtimeVerification,
  trackedResults,
  provenance = null,
  lanes = {},
  requireComplete = false,
}) {
  const blockers = [];
  const missingEvidence = [];

  if (!runtimeVerification?.valid) {
    for (const err of runtimeVerification?.errors ?? ["runtime verification failed"]) {
      blockers.push(`runtime: ${err}`);
    }
  }
  if (trackedResults && !trackedResults.unchanged) {
    blockers.push(
      `isolation: tracked results modified (modified=${trackedResults.modified.length}, added=${trackedResults.added.length}, removed=${trackedResults.removed.length})`,
    );
  }
  if (provenance && provenance.valid === false) {
    for (const err of provenance.errors ?? ["artifact provenance verification failed"]) {
      blockers.push(`provenance: ${err}`);
    }
  }

  const laneStatuses = {};
  let failingLanes = 0;
  let blockedLanes = 0;
  let passingLanes = 0;

  for (const [name, data] of Object.entries(lanes)) {
    let st = data?.status ?? "unknown";
    const integrityReasons = [];
    if (data?.zeroCaseFailure === true) {
      integrityReasons.push("zero-case false-success guard triggered");
    }
    if ((data?.missingCaseCount ?? 0) > 0 || (data?.missingFileCount ?? 0) > 0) {
      integrityReasons.push(`missing/skipped cases (${data.missingCaseCount ?? data.missingFileCount})`);
    }
    if ((data?.duplicateCaseCount ?? 0) > 0 || (data?.duplicateFileCount ?? 0) > 0 || (data?.duplicateCount ?? 0) > 0) {
      integrityReasons.push(`duplicate case IDs (${data.duplicateCaseCount ?? data.duplicateFileCount ?? data.duplicateCount})`);
    }
    if ((data?.missingHarnessCount ?? 0) > 0 || (data?.missingPairCount ?? 0) > 0) {
      integrityReasons.push(`missing scrollbar cases (harness=${data.missingHarnessCount ?? 0}, pairs=${data.missingPairCount ?? 0})`);
    }
    if (Array.isArray(data?.timedOutShards) && data.timedOutShards.length > 0) {
      integrityReasons.push(`timed-out shards (${data.timedOutShards.join(", ")})`);
    }
    if (name === "react-inventory" && Array.isArray(data?.versions)) {
      for (const v of data.versions) {
        if ((v.nodeLane?.missingPassingCount ?? 0) > 0 || (v.nodeLane?.duplicatePassingCount ?? 0) > 0) {
          integrityReasons.push(`React ${v.version} node lane skipped/duplicate cases`);
        }
        if ((v.runtimeLane?.missingCaseCount ?? 0) > 0 || (v.runtimeLane?.duplicateCaseCount ?? 0) > 0) {
          integrityReasons.push(`React ${v.version} runtime lane skipped/duplicate cases`);
        }
      }
    }
    if (integrityReasons.length > 0 && st === "passing") {
      st = "failing";
    }

    laneStatuses[name] = st;
    if (st === "passing") {
      passingLanes++;
    } else if (st === "blocked") {
      blockedLanes++;
      missingEvidence.push(`${name}: ${data.reason ?? data.firstDivergence?.reason ?? "blocked"}`);
    } else {
      failingLanes++;
      const reason =
        integrityReasons.length > 0
          ? integrityReasons.join("; ")
          : `${data?.firstDivergence?.operation ?? name} — ${data?.firstDivergence?.reason ?? st}`;
      blockers.push(`${name}: ${reason}`);
    }

    if (data?.partialFilter === true || data?.partialSelection === true) {
      missingEvidence.push(`${name}: partial filter/selection was used; full unfiltered coverage is required for promotion`);
    }
  }

  // Check completeness for full M3/M8 promotion.
  const requiredReactVersions = Object.keys(REACT_VERSIONS);
  for (const reqLane of PROMOTION_REQUIRED_LANES) {
    const data = lanes[reqLane];
    if (!data) {
      missingEvidence.push(`${reqLane}: not executed in this run`);
      continue;
    }
    if (reqLane === "react-inventory" && data.status === "passing") {
      const coveredVersions = new Set((data.versions ?? []).map((v) => v.version));
      const missingVersions = requiredReactVersions.filter((v) => !coveredVersions.has(v));
      if (missingVersions.length > 0) {
        missingEvidence.push(`react-inventory: missing required React versions: ${missingVersions.join(", ")}`);
      }
      const notExecuted = (data.versions ?? []).filter((v) => !v.nodeLane?.executed);
      if (notExecuted.length > 0) {
        missingEvidence.push(
          `react-inventory: inventory verified only; Jest suites not executed for React ${notExecuted.map((v) => v.version).join(", ")}`,
        );
      }
      if (milestone === "M8") {
        const missingRt = (data.versions ?? []).filter((v) => !v.runtimeLane?.executed);
        if (missingRt.length > 0) {
          missingEvidence.push(
            `react-inventory: runtime lane not executed for React ${missingRt.map((v) => v.version).join(", ")}`,
          );
        }
      }
    }
    if (reqLane === "wpt-ui" && data.status === "passing") {
      if (data.engine === "native" && data.nodeLane && data.nodeLane.status !== "passing") {
        missingEvidence.push(`wpt-ui: node lane status=${data.nodeLane.status}`);
      }
    }
    if (reqLane === "excalidraw" && data.status === "passing") {
      if (data.e2e?.status !== "passing") {
        missingEvidence.push(`excalidraw: 20/20 E2E flow status=${data.e2e?.status ?? "missing"}`);
      } else if (
        (data.e2e.domComparison && (data.e2e.domComparison.total !== 20 || data.e2e.domComparison.matched !== 20)) ||
        (data.e2e.engines?.native && data.e2e.engines.native.passed !== 20)
      ) {
        missingEvidence.push(`excalidraw: 20/20 E2E checkpoint count incomplete`);
      }
      if (data.scenes?.status !== "passing") {
        missingEvidence.push(`excalidraw: 10/10 canonical scenes status=${data.scenes?.status ?? "missing"}`);
      } else if (
        (data.scenes.total !== undefined || data.scenes.passed !== undefined) &&
        (data.scenes.total !== 10 || data.scenes.passed !== 10)
      ) {
        missingEvidence.push(`excalidraw: 10/10 canonical scenes count incomplete (${data.scenes.passed}/${data.scenes.total})`);
      }
    }
    if (reqLane === "negatives" && runtimeVerification?.runtimeKind === "compact") {
      const aotCases = (data.cases ?? []).filter((c) => c.category === "aot-corruption");
      const notLive = aotCases.filter((c) => !c.compact?.ran);
      if (notLive.length > 0) {
        missingEvidence.push(
          `negatives: ${notLive.length}/${aotCases.length} AOT corruption negatives were not executed against a live compact binary`,
        );
      }
    }
  }

  const invalid = Boolean(trackedResults && !trackedResults.unchanged);
  const provenanceInvalid = Boolean(provenance && provenance.valid === false);
  let scopedVerdict;
  if (invalid) {
    scopedVerdict = "invalid";
  } else if (!runtimeVerification?.valid || provenanceInvalid || failingLanes > 0) {
    scopedVerdict = "fail";
  } else if (blockedLanes > 0) {
    scopedVerdict = "blocked";
  } else {
    scopedVerdict = "pass";
  }

  let promotionVerdict;
  if (invalid) {
    promotionVerdict = "invalid";
  } else if (!runtimeVerification?.valid || provenanceInvalid || failingLanes > 0) {
    promotionVerdict = "fail";
  } else if (missingEvidence.length > 0 || blockedLanes > 0) {
    promotionVerdict = "missing-evidence";
  } else {
    promotionVerdict = "pass";
  }

  const verdict = requireComplete ? promotionVerdict : scopedVerdict;

  return {
    milestone,
    verdict,
    scopedVerdict,
    promotionVerdict,
    promotionAllowed: promotionVerdict === "pass",
    requireComplete,
    counts: {
      executedLanes: Object.keys(lanes).length,
      passingLanes,
      failingLanes,
      blockedLanes,
    },
    laneStatuses,
    blockers,
    missingEvidence,
  };
}

/**
 * Strictly merges multiple matrix reports that were executed against the EXACT
 * same verified runtime binary (matching SHA-256, requestedKind, variant, and
 * detectedEngine) and unchanged tracked results.
 * Fails closed on any runtime digest/variant mismatch or conflicting duplicate lane
 * (unless `preferLatest: true` is explicitly requested).
 */
export function mergeMatrixReports(
  reportEntries,
  {
    milestone = "M8",
    requireComplete = true,
    provenance = null,
    accessibility = null,
    preferLatest = false,
    outDir = null,
  } = {},
) {
  if (!Array.isArray(reportEntries) || reportEntries.length === 0) {
    throw new Error("mergeMatrixReports requires at least one input report");
  }

  const normalized = reportEntries.map((entry, idx) => {
    const report = entry?.report ?? entry;
    const sourcePath = entry?.path ?? `report[${idx}]`;
    if (!report || typeof report !== "object") {
      throw new Error(`Invalid matrix report at ${sourcePath}`);
    }
    if (report.schemaVersion !== MATRIX_SCHEMA_VERSION) {
      throw new Error(`Unsupported schemaVersion ${report.schemaVersion} in ${sourcePath}`);
    }
    if (report.runtime?.verification?.valid !== true) {
      throw new Error(`Refusing to merge unverified runtime report: ${sourcePath}`);
    }
    if (report.trackedResults && report.trackedResults.unchanged !== true) {
      throw new Error(`Refusing to merge report with modified trackedResults: ${sourcePath}`);
    }
    return { sourcePath, report };
  });

  const anchor = normalized[0].report;
  const anchorSha = anchor.runtime.verification.sha256;
  const anchorKind = anchor.runtime.requestedKind;
  const anchorVariant = anchor.runtime.variant;
  const anchorEngine = anchor.runtime.verification.detectedEngine;

  for (const { sourcePath, report } of normalized.slice(1)) {
    const sha = report.runtime.verification.sha256;
    const kind = report.runtime.requestedKind;
    const variant = report.runtime.variant;
    const engine = report.runtime.verification.detectedEngine;
    if (sha !== anchorSha) {
      throw new Error(
        `Runtime SHA-256 mismatch while merging ${sourcePath}: expected ${anchorSha}, got ${sha}`,
      );
    }
    if (kind !== anchorKind || variant !== anchorVariant || engine !== anchorEngine) {
      throw new Error(
        `Runtime identity mismatch while merging ${sourcePath}: expected ${anchorKind}/${anchorVariant}/${anchorEngine}, got ${kind}/${variant}/${engine}`,
      );
    }
  }

  const mergedLanes = {};
  const laneOrigin = {};
  const mergedFrom = [];

  for (const { sourcePath, report } of normalized) {
    const laneNames = Object.keys(report.lanes ?? {});
    mergedFrom.push({
      path: sourcePath,
      generatedAt: report.generatedAt ?? null,
      preset: report.preset ?? null,
      runtimeSha256: report.runtime.verification.sha256,
      lanes: laneNames,
    });
    for (const [laneName, laneData] of Object.entries(report.lanes ?? {})) {
      if (mergedLanes[laneName]) {
        const prev = mergedLanes[laneName];
        if (!preferLatest) {
          throw new Error(
            `Conflicting duplicate lane "${laneName}" across ${laneOrigin[laneName]} (status=${prev.status}) and ${sourcePath} (status=${laneData.status}); pass --prefer-latest to override`,
          );
        }
      }
      mergedLanes[laneName] = laneData;
      laneOrigin[laneName] = sourcePath;
    }
  }

  // Canonicalize lane key order according to PROMOTION_REQUIRED_LANES.
  const orderedLanes = {};
  for (const name of PROMOTION_REQUIRED_LANES) {
    if (mergedLanes[name]) orderedLanes[name] = mergedLanes[name];
  }
  for (const [name, data] of Object.entries(mergedLanes)) {
    if (!orderedLanes[name]) orderedLanes[name] = data;
  }

  const trackedResults = {
    unchanged: normalized.every(({ report }) => report.trackedResults?.unchanged === true),
    checkedFiles: Math.max(...normalized.map(({ report }) => report.trackedResults?.checkedFiles ?? 0)),
    added: [],
    removed: [],
    modified: [],
  };
  const effectiveProvenance = provenance ?? anchor.provenance ?? null;
  const effectiveAccessibility = accessibility ?? normalized.map((n) => n.report.accessibility).find(Boolean) ?? null;

  const exceptions = collectKnownExceptions(orderedLanes);
  const firstDivergence = extractFirstDivergence({
    runtimeVerification: anchor.runtime.verification,
    trackedResults,
    lanes: orderedLanes,
  });
  const domains = buildDomainSummaries({
    lanes: orderedLanes,
    accessibility: effectiveAccessibility,
    runtimeVerification: anchor.runtime.verification,
  });
  const gates = evaluateMatrixGates({
    milestone,
    runtimeVerification: anchor.runtime.verification,
    trackedResults,
    provenance: effectiveProvenance,
    lanes: orderedLanes,
    requireComplete,
  });

  return {
    schemaVersion: MATRIX_SCHEMA_VERSION,
    generatedAt: new Date().toISOString(),
    preset: "merged",
    outDir: outDir ?? anchor.outDir,
    environment: anchor.environment,
    cli: anchor.cli,
    runtime: anchor.runtime,
    provenance: effectiveProvenance,
    trackedResults,
    mergedFrom,
    laneOrigin,
    firstDivergence,
    exceptions,
    domains,
    ...(effectiveAccessibility ? { accessibility: effectiveAccessibility } : {}),
    gates,
    lanes: orderedLanes,
  };
}

/**
 * Compares a compact compatibility matrix report against either:
 * 1. An explicit V8 (Variant A) compatibility matrix report, OR
 * 2. Committed V8 reference baselines in the repository (`tests/react-dom/runtime/results*.json`,
 *    `tests/results/wpt-ui/native.json`, `tests/results/wpt-canvas/summary.json`,
 *    `tests/results/excalidraw/e2e.json`, `tests/results/iframes/summary.json`, etc.).
 *
 * Identifies every case/lane that passes on V8 but fails, regresses, or is skipped on compact.
 */
export function compareMatrixAgainstV8(candidateReport, baselineReport = null, { repoRoot = REPO_ROOT } = {}) {
  if (!candidateReport || candidateReport.runtime?.requestedKind !== "compact") {
    throw new Error("compareMatrixAgainstV8 requires a compact candidate matrix report");
  }
  if (candidateReport.runtime?.verification?.valid !== true) {
    throw new Error("Candidate compact report failed runtime verification");
  }

  const regressions = [];
  const summaryByLane = {};
  let baselineSource = "committed-v8-baselines";
  let baselineRuntimeSha256 = null;

  if (baselineReport) {
    if (baselineReport.runtime?.requestedKind !== "v8" || baselineReport.runtime?.variant !== "A") {
      throw new Error(
        `Baseline report must be V8 Variant A (got ${baselineReport.runtime?.requestedKind}/${baselineReport.runtime?.variant})`,
      );
    }
    if (baselineReport.runtime?.verification?.valid !== true) {
      throw new Error("Baseline V8 report failed runtime verification");
    }
    baselineSource = "v8-matrix-report";
    baselineRuntimeSha256 = baselineReport.runtime.verification.sha256 ?? null;

    const allLanes = new Set([
      ...Object.keys(baselineReport.lanes ?? {}),
      ...Object.keys(candidateReport.lanes ?? {}),
    ]);

    for (const laneName of allLanes) {
      const base = baselineReport.lanes?.[laneName];
      const cand = candidateReport.lanes?.[laneName];
      if (!base) {
        summaryByLane[laneName] = { status: "candidate-only", compactStatus: cand?.status ?? "missing" };
        continue;
      }
      if (!cand) {
        summaryByLane[laneName] = { status: "missing-in-compact", v8Status: base.status };
        if (base.status === "passing") {
          regressions.push({
            lane: laneName,
            id: laneName,
            v8: "passing",
            compact: "missing",
            reason: `Lane ${laneName} passed on V8 baseline but was not executed on compact`,
          });
        }
        continue;
      }

      const laneRegs = [];
      if (["react-apps", "interactive-apps", "library-apps", "workbench"].includes(laneName)) {
        const candByApp = new Map((cand.apps ?? []).map((a) => [a.app, a]));
        for (const baseApp of base.apps ?? []) {
          const candApp = candByApp.get(baseApp.app);
          if (baseApp.pass && (!candApp || !candApp.pass)) {
            laneRegs.push({
              lane: laneName,
              id: baseApp.app,
              v8: "pass",
              compact: candApp ? (candApp.blocked ? "blocked" : "fail") : "missing",
              reason: candApp?.error ?? "app regressed vs V8 baseline",
            });
          }
        }
      } else if (base.status === "passing" && cand.status !== "passing") {
        laneRegs.push({
          lane: laneName,
          id: cand.firstDivergence?.operation ?? laneName,
          v8: "passing",
          compact: cand.status,
          reason: cand.firstDivergence?.reason ?? cand.reason ?? `${laneName} regressed vs V8`,
        });
      }

      for (const r of laneRegs) regressions.push(r);
      summaryByLane[laneName] = {
        status: laneRegs.length === 0 ? "parity" : "regressed",
        v8Status: base.status,
        compactStatus: cand.status,
        regressionsCount: laneRegs.length,
      };
    }
  } else {
    // Compare against committed V8 reference baselines (strictly read-only).
    const lanes = candidateReport.lanes ?? {};

    // 1. React runtime lane vs committed tests/react-dom/runtime/results*.json
    if (lanes["react-inventory"]) {
      const reactRegs = [];
      for (const v of lanes["react-inventory"].versions ?? []) {
        if (v.nodeLane?.executed && v.nodeLane.status !== "passing") {
          reactRegs.push({
            lane: "react-inventory",
            id: `React-${v.version}/node`,
            v8: `pass (${v.inventory?.passing ?? 0})`,
            compact: v.nodeLane.status,
            reason: v.nodeLane.firstFailure?.message ?? v.nodeLane.reportParseError ?? "React node lane failed",
          });
        }
        for (const reg of v.runtimeLane?.regressionsVsReference ?? []) {
          reactRegs.push({
            lane: "react-inventory",
            id: `React-${v.version}/runtime/${reg.suite}::${reg.name}`,
            v8: reg.expected,
            compact: reg.actual,
            reason: reg.reason ?? "React runtime case regressed vs committed V8 reference",
          });
        }
        if (v.runtimeLane?.executed && v.runtimeLane.status !== "passing" && (v.runtimeLane.regressionsVsReference?.length ?? 0) === 0) {
          reactRegs.push({
            lane: "react-inventory",
            id: `React-${v.version}/runtime`,
            v8: "pass",
            compact: v.runtimeLane.status,
            reason: v.runtimeLane.validationError ?? "React runtime lane failed",
          });
        }
      }
      for (const r of reactRegs) regressions.push(r);
      summaryByLane["react-inventory"] = {
        status: reactRegs.length === 0 ? "parity" : "regressed",
        compactStatus: lanes["react-inventory"].status,
        regressionsCount: reactRegs.length,
      };
    }

    // 2. WPT DOM
    if (lanes["wpt-dom"]) {
      const d = lanes["wpt-dom"];
      const ok = d.status === "passing";
      if (!ok) {
        regressions.push({
          lane: "wpt-dom",
          id: d.firstDivergence?.operation ?? "wpt-dom",
          v8: "pass (>=95%)",
          compact: `${d.passed}/${d.totalSubtests}`,
          reason: d.firstDivergence?.reason ?? "wpt-dom failed",
        });
      }
      summaryByLane["wpt-dom"] = {
        status: ok ? "parity" : "regressed",
        compactStatus: d.status,
        regressionsCount: ok ? 0 : 1,
      };
    }

    // 3. WPT UI vs committed tests/results/wpt-ui/native.json
    if (lanes["wpt-ui"]) {
      const uiLane = lanes["wpt-ui"];
      const v8Ui = readJsonIfExists(path.join(repoRoot, "tests/results/wpt-ui/native.json"));
      const candUi = readJsonIfExists(uiLane.reportFile);
      const uiRegs = [];
      if (v8Ui?.cases && candUi?.cases) {
        const candMap = new Map(candUi.cases.map((c) => [c.file, c]));
        for (const baseCase of v8Ui.cases) {
          if (!baseCase.pass) continue;
          const act = candMap.get(baseCase.file);
          if (!act) {
            uiRegs.push({
              lane: "wpt-ui",
              id: baseCase.file,
              v8: "pass",
              compact: "missing",
              reason: "Case passed in committed V8 baseline but missing in compact WPT UI report",
            });
          } else if (!act.pass) {
            const firstSub = (act.subtests ?? []).find((s) => !s.pass);
            uiRegs.push({
              lane: "wpt-ui",
              id: baseCase.file,
              v8: "pass",
              compact: "fail",
              reason: firstSub?.message ?? act.error ?? "Failed in compact WPT UI",
            });
          }
        }
      } else if (uiLane.status !== "passing") {
        uiRegs.push({
          lane: "wpt-ui",
          id: uiLane.firstDivergence?.operation ?? "wpt-ui",
          v8: `${v8Ui?.passed ?? "?"}/${v8Ui?.total ?? "?"}`,
          compact: `${uiLane.passedFiles ?? 0}/${uiLane.totalFiles ?? 0}`,
          reason: uiLane.firstDivergence?.reason ?? "wpt-ui failed",
        });
      }
      for (const r of uiRegs) regressions.push(r);
      summaryByLane["wpt-ui"] = {
        status: uiRegs.length === 0 ? "parity" : "regressed",
        v8PassedFiles: v8Ui?.passed ?? null,
        v8TotalFiles: v8Ui?.total ?? null,
        compactPassedFiles: uiLane.passedFiles ?? null,
        compactTotalFiles: uiLane.totalFiles ?? null,
        regressionsCount: uiRegs.length,
      };
    }

    // 4. WPT Canvas
    if (lanes["wpt-canvas"]) {
      const c = lanes["wpt-canvas"];
      const ok = c.status === "passing";
      if (!ok) {
        regressions.push({
          lane: "wpt-canvas",
          id: c.firstDivergence?.operation ?? "wpt-canvas",
          v8: "pass (66/66)",
          compact: `${c.passedFiles}/${c.totalFiles}`,
          reason: c.firstDivergence?.reason ?? "wpt-canvas failed",
        });
      }
      summaryByLane["wpt-canvas"] = {
        status: ok ? "parity" : "regressed",
        compactPassedFiles: c.passedFiles ?? null,
        compactTotalFiles: c.totalFiles ?? null,
        regressionsCount: ok ? 0 : 1,
      };
    }

    // 5. WPT Scrollbars
    if (lanes["wpt-scrollbars"]) {
      const sb = lanes["wpt-scrollbars"];
      const sbRegs = [];
      for (const item of sb.unexpected ?? []) {
        sbRegs.push({
          lane: "wpt-scrollbars",
          id: item,
          v8: "pass (0 unexpected)",
          compact: "unexpected-failure",
          reason: `Unexpected scrollbar WPT failure on compact: ${item}`,
        });
      }
      if (sb.status !== "passing" && sbRegs.length === 0) {
        sbRegs.push({
          lane: "wpt-scrollbars",
          id: sb.firstDivergence?.operation ?? "wpt-scrollbars",
          v8: "pass",
          compact: sb.status,
          reason: sb.firstDivergence?.reason ?? "wpt-scrollbars failed",
        });
      }
      for (const r of sbRegs) regressions.push(r);
      summaryByLane["wpt-scrollbars"] = {
        status: sbRegs.length === 0 ? "parity" : "regressed",
        compactSubtestsPassed: sb.subtestsPassed ?? null,
        compactSubtestsTotal: sb.subtestsTotal ?? null,
        compactPairsPassed: sb.pairsPassed ?? null,
        compactPairsTotal: sb.pairsTotal ?? null,
        regressionsCount: sbRegs.length,
      };
    }

    // 6. Apps, Workbench, Frames, Excalidraw (all pass on V8 reference)
    for (const laneName of ["react-apps", "interactive-apps", "library-apps", "workbench"]) {
      const l = lanes[laneName];
      if (!l) continue;
      const appRegs = [];
      for (const app of l.apps ?? []) {
        if (!app.pass) {
          appRegs.push({
            lane: laneName,
            id: app.app,
            v8: "pass",
            compact: app.blocked ? "blocked" : "fail",
            reason: app.error ?? "app failed on compact",
          });
        }
      }
      for (const r of appRegs) regressions.push(r);
      summaryByLane[laneName] = {
        status: appRegs.length === 0 ? "parity" : "regressed",
        compactPassed: l.passed,
        compactTotal: l.total,
        regressionsCount: appRegs.length,
      };
    }

    if (lanes.frames) {
      const f = lanes.frames;
      const frameRegs = [];
      if (!f.framePreview?.pass) {
        frameRegs.push({
          lane: "frames",
          id: "frame-preview",
          v8: "pass",
          compact: f.framePreview?.blocked ? "blocked" : "fail",
          reason: f.framePreview?.error ?? "frame-preview failed on compact",
        });
      }
      if (!f.iframesReftest?.pass) {
        frameRegs.push({
          lane: "frames",
          id: "reftests/iframes",
          v8: "pass",
          compact: f.iframesReftest?.blocked ? "blocked" : "fail",
          reason: f.iframesReftest?.error ?? "iframe reftests failed on compact",
        });
      }
      for (const t of f.compatTests ?? []) {
        if (!t.pass) {
          frameRegs.push({
            lane: "frames",
            id: t.file,
            v8: "pass",
            compact: t.blocked ? "blocked" : "fail",
            reason: t.error ?? t.reason ?? `${t.file} failed on compact`,
          });
        }
      }
      for (const r of frameRegs) regressions.push(r);
      summaryByLane.frames = {
        status: frameRegs.length === 0 ? "parity" : "regressed",
        compactStatus: f.status,
        regressionsCount: frameRegs.length,
      };
    }

    if (lanes.excalidraw) {
      const ex = lanes.excalidraw;
      const exRegs = [];
      if (ex.status !== "passing") {
        exRegs.push({
          lane: "excalidraw",
          id: ex.firstDivergence?.operation ?? "excalidraw",
          v8: "pass (20/20 E2E, 10/10 scenes)",
          compact: ex.status,
          reason: ex.firstDivergence?.reason ?? "excalidraw failed on compact",
        });
      }
      for (const r of exRegs) regressions.push(r);
      summaryByLane.excalidraw = {
        status: exRegs.length === 0 ? "parity" : "regressed",
        compactStatus: ex.status,
        regressionsCount: exRegs.length,
      };
    }
  }

  return {
    status: regressions.length === 0 ? "no-regressions" : "regressions-found",
    baselineSource,
    baselineRuntimeSha256,
    candidateRuntimeSha256: candidateReport.runtime.verification.sha256 ?? null,
    regressionsCount: regressions.length,
    firstRegression: regressions[0] ?? null,
    regressions: regressions.slice(0, 100),
    summaryByLane,
  };
}

/**
 * Maps a matrix gate verdict to a deterministic CLI exit code matching peer harnesses:
 * - 0: pass
 * - 1: fail or invalid
 * - 2: blocked or missing-evidence
 */
export function exitCodeForVerdict(verdict) {
  if (verdict === "pass") return 0;
  if (verdict === "blocked" || verdict === "missing-evidence") return 2;
  return 1;
}

/**
 * Renders a concise Markdown summary (`summary.md`) of a matrix report.
 */
export function renderMatrixSummaryMarkdown(report) {
  const lines = [];
  lines.push(`# OxReact Compatibility Matrix Report (${report.gates.milestone})`);
  lines.push("");
  lines.push(`- **Generated**: ${report.generatedAt}`);
  lines.push(`- **Preset**: \`${report.preset}\` | **Runtime Kind**: \`${report.runtime.requestedKind}\` | **Variant**: \`${report.runtime.variant}\``);
  lines.push(`- **Verdict**: \`${report.gates.verdict}\` (scoped: \`${report.gates.scopedVerdict}\`, promotion: \`${report.gates.promotionVerdict}\`, promotionAllowed: \`${report.gates.promotionAllowed}\`)`);
  lines.push(`- **Selected Runtime**: \`${report.runtime.binaryPath}\``);
  lines.push(`  - Engine: \`${report.runtime.verification.detectedEngine ?? "unknown"}\` (${report.runtime.verification.engineVersion ?? "unknown"})`);
  lines.push(`  - SHA-256: \`${report.runtime.verification.sha256 ?? "missing"}\``);
  lines.push(`  - Verified: \`${report.runtime.verification.valid}\``);
  if (report.cli) {
    lines.push(`- **CLI Binary**: \`${report.cli.path}\` (${report.cli.version ?? "unknown"}, SHA-256 \`${report.cli.sha256 ?? "missing"}\`)`);
  }
  if (report.execution?.partial) lines.push(`- **Partial run**: ${report.execution.interrupted ?? "in progress or interrupted"}`);
  if (report.runtime.verification.controlTransport) lines.push(`- **Control transport**: ${report.runtime.verification.controlTransport}`);
  if (report.trackedResults) lines.push(`- **Tracked Results Unchanged**: \`${report.trackedResults.unchanged}\` (${report.trackedResults.checkedFiles} files verified)`);
  lines.push("");

  if (report.firstDivergence) {
    lines.push("## First Divergence");
    lines.push("");
    lines.push(`- **Lane**: \`${report.firstDivergence.lane}\``);
    lines.push(`- **Operation**: \`${report.firstDivergence.operation}\``);
    lines.push(`- **Engine / Version**: \`${report.firstDivergence.engine ?? "unknown"}\` / \`${report.firstDivergence.engineVersion ?? "unknown"}\``);
    lines.push(`- **Runtime SHA-256**: \`${report.firstDivergence.runtimeSha256 ?? "missing"}\``);
    lines.push(`- **Reason**: ${report.firstDivergence.reason}`);
    lines.push("");
  }

  lines.push("## Lanes");
  lines.push("");
  lines.push("| Lane | Status | Details |");
  lines.push("| --- | --- | --- |");
  for (const [name, data] of Object.entries(report.lanes)) {
    let detail = "";
    if (data.status === "failing" && data.reason) {
      detail = data.reason;
    } else if (name === "react-inventory") {
      detail = `${data.inventoryTotals?.passingCases ?? 0} passing / ${data.inventoryTotals?.excludedCases ?? 0} excluded across ${data.inventoryTotals?.versions ?? 0} React versions`;
    } else if (name === "wpt-dom") {
      detail = `${data.passed}/${data.totalSubtests} subtests (${((data.passRate ?? 0) * 100).toFixed(1)}%)`;
    } else if (name === "wpt-ui" || name === "wpt-canvas") {
      detail = data.status === "blocked" ? data.reason : `${data.passedFiles}/${data.totalFiles} files, ${data.subtestsPassed}/${data.subtestsTotal} subtests`;
    } else if (name === "wpt-scrollbars") {
      detail = data.status === "blocked" ? data.reason : `${data.subtestsPassed}/${data.subtestsTotal} subtests, ${data.pairsPassed}/${data.pairsTotal} pairs`;
    } else if (["react-apps", "interactive-apps", "library-apps", "workbench"].includes(name)) {
      detail = `${data.passed}/${data.total} apps passed (${data.blocked ?? 0} blocked)`;
    } else if (name === "frames") {
      detail = `frame-preview=${data.framePreview?.pass ? "pass" : "fail"}, iframes-reftest=${data.iframesReftest?.pass ? "pass" : "fail"}`;
    } else if (name === "excalidraw") {
      detail = `submodule=${data.submodule?.clean && data.submodule?.matchesTag ? "clean" : "dirty"}, pack=${data.packaging?.pass ? "ok" : "fail"}, e2e=${data.e2e?.status ?? "n/a"}, scenes=${data.scenes?.status ?? "n/a"}`;
    } else if (name === "negatives") {
      detail = `${data.passed}/${data.total} negative checks passed (AOT live runtime: ${data.aotLiveRuntimeChecks})`;
    }
    lines.push(`| \`${name}\` | \`${data.status}\` | ${detail} |`);
  }
  lines.push("");

  if (report.domains) {
    lines.push("## Domains");
    lines.push("");
    lines.push("| Domain | Status | Details |");
    lines.push("| --- | --- | --- |");
    const d = report.domains;
    lines.push(`| \`reactAndDom\` | \`${d.reactAndDom.status}\` | passing=${d.reactAndDom.passing.length}/${d.reactAndDom.lanes.length}, failing=${d.reactAndDom.failing.join(",") || "none"} |`);
    lines.push(`| \`existingApplications\` | \`${d.existingApplications.status}\` | nonFrameApps=\`${d.existingApplications.nonFrameApps.status}\`, frames=\`${d.existingApplications.frames.status}\` |`);
    lines.push(`| \`excalidraw\` | \`${d.excalidraw.status}\` | lanes=${d.excalidraw.passing.join(",") || "none"} |`);
    lines.push(`| \`accessibilityAndInput\` | \`${d.accessibilityAndInput.status}\` | supplied=${d.accessibilityAndInput.supplied} |`);
    lines.push(`| \`negatives\` | \`${d.negatives.status}\` | lanes=${d.negatives.passing.join(",") || "none"} |`);
    lines.push("");
  }

  if (report.provenance) {
    lines.push("## Provenance");
    lines.push("");
    lines.push(`- **Valid**: \`${report.provenance.valid}\``);
    lines.push(`- **Lockfiles Complete**: \`${report.provenance.lockfiles?.complete ?? false}\``);
    lines.push(`- **Catalog / Audit**: \`${report.provenance.catalog?.status ?? "not-supplied"}\`${report.provenance.catalog?.revision ? ` (revision=${report.provenance.catalog.revision})` : ""}`);
    lines.push(`- **Signing**: \`${report.provenance.signing?.status ?? "not-supplied"}\` (productionSigned=\`${report.provenance.signing?.productionSigned ?? false}\`, ephemeralOnly=\`${report.provenance.signing?.ephemeralOnly ?? false}\`)`);
    lines.push("");
  }

  if (report.comparisonVsV8) {
    lines.push("## Differential Comparison vs V8 Reference");
    lines.push("");
    lines.push(`- **Status**: \`${report.comparisonVsV8.status}\` (${report.comparisonVsV8.regressionsCount} regressions vs \`${report.comparisonVsV8.baselineSource}\`)`);
    if (report.comparisonVsV8.firstRegression) {
      const r = report.comparisonVsV8.firstRegression;
      lines.push(`- **First Regression**: \`[${r.lane}] ${r.id}\` — ${r.reason}`);
    }
    lines.push("");
  }

  if (report.exceptions.apps.length > 0 || report.exceptions.react.length > 0 || report.exceptions.wpt.length > 0) {
    lines.push("## Preserved Known Exceptions");
    lines.push("");
    for (const ex of report.exceptions.apps) {
      lines.push(`- **${ex.app}** (\`${ex.kind}\`): ${ex.reason} (screenshots ${ex.screenshotsPassed}/${ex.screenshotsTotal})`);
    }
    for (const ex of report.exceptions.react) {
      lines.push(`- **React ${ex.reactVersion}**: ${ex.nodeLaneExcluded} Node-lane excluded cases; ${ex.runtimeLaneKnownFailures.length} known runtime-lane failure(s)`);
    }
    for (const ex of report.exceptions.wpt) {
      lines.push(`- **${ex.lane}**: ${ex.knownExceptions} documented expected failure(s)`);
    }
    lines.push("");
  }

  if (report.gates.blockers.length > 0) {
    lines.push("## Blockers");
    lines.push("");
    for (const b of report.gates.blockers) lines.push(`- ${b}`);
    lines.push("");
  }

  if (report.gates.missingEvidence.length > 0) {
    lines.push("## Missing Promotion Evidence");
    lines.push("");
    for (const m of report.gates.missingEvidence) lines.push(`- ${m}`);
    lines.push("");
  }

  return `${lines.join("\n")}\n`;
}
