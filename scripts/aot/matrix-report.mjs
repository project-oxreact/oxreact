// SPDX-License-Identifier: MIT
// Compatibility matrix report normalization, tracked-results immutability guard,
// first-divergence extraction, M3/M8 gate evaluation, and Markdown rendering.

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";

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
 * Evaluates both scoped execution gates and full M3/M8 promotion gates.
 */
export function evaluateMatrixGates({
  milestone = "M3",
  runtimeVerification,
  trackedResults,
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

  const laneStatuses = {};
  let failingLanes = 0;
  let blockedLanes = 0;
  let passingLanes = 0;

  for (const [name, data] of Object.entries(lanes)) {
    const st = data?.status ?? "unknown";
    laneStatuses[name] = st;
    if (st === "passing") {
      passingLanes++;
    } else if (st === "blocked") {
      blockedLanes++;
      missingEvidence.push(`${name}: ${data.reason ?? data.firstDivergence?.reason ?? "blocked"}`);
    } else {
      failingLanes++;
      blockers.push(`${name}: ${data.firstDivergence?.operation ?? name} — ${data.firstDivergence?.reason ?? st}`);
    }
  }

  // Check completeness for full M3/M8 promotion.
  for (const reqLane of PROMOTION_REQUIRED_LANES) {
    const data = lanes[reqLane];
    if (!data) {
      missingEvidence.push(`${reqLane}: not executed in this run`);
      continue;
    }
    if (reqLane === "react-inventory" && data.status === "passing") {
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
    if (reqLane === "excalidraw" && data.status === "passing") {
      if (data.e2e?.status !== "passing") {
        missingEvidence.push(`excalidraw: 20/20 E2E flow status=${data.e2e?.status ?? "missing"}`);
      }
      if (data.scenes?.status !== "passing") {
        missingEvidence.push(`excalidraw: 10/10 canonical scenes status=${data.scenes?.status ?? "missing"}`);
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
  let scopedVerdict;
  if (invalid) {
    scopedVerdict = "invalid";
  } else if (!runtimeVerification?.valid || failingLanes > 0) {
    scopedVerdict = "fail";
  } else if (blockedLanes > 0) {
    scopedVerdict = "blocked";
  } else {
    scopedVerdict = "pass";
  }

  let promotionVerdict;
  if (invalid) {
    promotionVerdict = "invalid";
  } else if (!runtimeVerification?.valid || failingLanes > 0) {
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
  lines.push(`- **Tracked Results Unchanged**: \`${report.trackedResults.unchanged}\` (${report.trackedResults.checkedFiles} files verified)`);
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
    if (name === "react-inventory") {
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
