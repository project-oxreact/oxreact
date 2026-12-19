// SPDX-License-Identifier: MIT
// Builds fail-closed release-gate-ready accessibility/input evidence
// (`accessibility.json`, directly consumable by `scripts/aot/release-gate.mjs
// --accessibility <file>`) from cross-engine trace results.

const REQUIRED_FIXTURES = Object.freeze([
  "counter",
  "conditional-counter",
  "virtual-list",
  "interaction-a11y",
]);

function summarizeAssertions(assertions, predicate) {
  const matched = assertions.filter(predicate);
  const hardFails = matched.filter((a) => !a.pass && !a.unsupported);
  const unsupported = matched.filter((a) => !a.pass && a.unsupported);
  const passed = matched.filter((a) => a.pass);
  let status = "blocked";
  if (matched.length === 0) status = "blocked";
  else if (hardFails.length > 0) status = "fail";
  else if (unsupported.length > 0) status = "blocked";
  else status = "pass";

  return {
    status,
    passed: passed.length,
    total: matched.length,
    failed: hardFails.length,
    unsupported: unsupported.length,
    failures: hardFails.map((a) => `${a.name}: ${a.detail ?? "failed"}`),
    unsupportedDetails: unsupported.map((a) => `${a.name}: ${a.detail ?? "unsupported"}`),
  };
}

/**
 * Builds the `oxreact.aot.traces.accessibility.v1` evidence object from a
 * completed trace suite report.
 */
export function buildAccessibilityEvidence({
  generatedAt,
  variant,
  environment,
  binaries,
  viewport,
  pixelTolerance,
  pixelChecks,
  noReference,
  fixtures,
  enginesRequested,
  blockers = [],
}) {
  const targetEngine = enginesRequested.includes("compact")
    ? "compact"
    : enginesRequested.includes("v8")
      ? "v8"
      : "chromium";
  const comparisonKey =
    targetEngine === "compact"
      ? "compact_vs_chromium"
      : targetEngine === "v8"
        ? "v8_vs_chromium"
        : null;

  const allAssertions = [];
  const allUnsupported = [];
  const firstDivergences = [];
  const pixelResults = [];
  const shutdownRecords = [];
  const timingSummary = {};
  const missingFixtures = [];

  for (const reqId of REQUIRED_FIXTURES) {
    if (!fixtures[reqId]) {
      missingFixtures.push(reqId);
    }
  }

  for (const [fixtureId, fx] of Object.entries(fixtures)) {
    const run = fx.runs?.[targetEngine];
    if (!run) {
      missingFixtures.push(`${fixtureId}:${targetEngine}`);
      continue;
    }
    for (const a of run.assertions ?? []) {
      allAssertions.push({ fixtureId, ...a });
    }
    for (const u of run.unsupportedCapabilities ?? []) {
      allUnsupported.push({ fixtureId, engine: run.engine, ...u });
    }
    shutdownRecords.push({
      fixtureId,
      engine: run.engine,
      clean: run.shutdown === true && !run.error,
      details: run.shutdownDetails ?? { clean: run.shutdown === true },
    });
    if (run.stageTimings) {
      timingSummary[fixtureId] = {
        transport: run.transport ?? null,
        launchMs: run.stageTimings.launchMs,
        mountMs: run.stageTimings.mountMs,
        firstPresentMs: run.stageTimings.firstPresentMs,
        p50StepMs: run.stageTimings.p50StepMs,
        p95StepMs: run.stageTimings.p95StepMs,
        maxStepMs: run.stageTimings.maxStepMs,
        shutdownMs: run.stageTimings.shutdownMs,
        totalRunMs: run.stageTimings.totalRunMs,
        hostStageBreakdownAvailable: run.stageTimings.hostStageBreakdownAvailable,
      };
    }

    if (comparisonKey && fx.comparisons?.[comparisonKey]) {
      const cmp = fx.comparisons[comparisonKey];
      if (cmp.firstDivergence) {
        firstDivergences.push({ fixtureId, comparison: comparisonKey, ...cmp.firstDivergence });
      }
      for (const px of cmp.pixels ?? []) {
        if (!px.skipped) pixelResults.push({ fixtureId, ...px });
      }
      // Check companion resized pixels too when present on V8.
      const compCmp = run.companionViewportResize?.comparison;
      if (compCmp) {
        if (compCmp.firstDivergence) {
          firstDivergences.push({
            fixtureId,
            comparison: `${comparisonKey}:companion-resize`,
            ...compCmp.firstDivergence,
          });
        }
        for (const px of compCmp.pixels ?? []) {
          pixelResults.push({ fixtureId: `${fixtureId}:companion-resize`, ...px });
        }
      }
    }
  }

  const namesAndRoles = summarizeAssertions(
    allAssertions,
    (a) => a.name.includes(".a11y.") && !a.name.startsWith("interaction."),
  );
  const stateAndRelations = summarizeAssertions(
    allAssertions,
    (a) => a.name.startsWith("interaction.") && a.name.includes(".a11y."),
  );
  const keyboardAndFocus = summarizeAssertions(
    allAssertions,
    (a) =>
      a.name.includes(".focus") ||
      a.name.startsWith("interaction.disclosureOpen.") ||
      a.name.startsWith("interaction.afterEscape.") ||
      a.name.startsWith("interaction.afterAgree.") ||
      a.name.startsWith("interaction.invalidName.") ||
      a.name.startsWith("interaction.validName."),
  );
  const pointerAndWheel = summarizeAssertions(
    allAssertions,
    (a) =>
      a.name.startsWith("counter.") ||
      a.name.startsWith("conditional.rapidInc.") ||
      a.name.startsWith("vlist.scrolled.") ||
      a.name.startsWith("vlist.nearEnd.") ||
      a.name.startsWith("interaction.afterPin.pressed"),
  );
  const imeAndSelection = summarizeAssertions(
    allAssertions,
    (a) => a.name.startsWith("interaction.ime.") || a.name.startsWith("interaction.selection."),
  );
  const eventOrdering = summarizeAssertions(
    allAssertions,
    (a) =>
      a.name.includes("eventOrder") ||
      a.name.includes("cleanupOrder") ||
      a.name.includes("contiguousOrder") ||
      a.name.includes("compositionLifecycleEvents"),
  );
  const firstPresent = summarizeAssertions(
    allAssertions,
    (a) => a.name.startsWith("interaction.firstPresent."),
  );
  const resize = summarizeAssertions(
    allAssertions,
    (a) => a.name.includes("Resized") || a.name.includes("resize"),
  );

  // Visual pixel comparison gate against pinned Chromium.
  let visualPixels;
  if (pixelChecks === "skipped" || noReference || targetEngine === "chromium") {
    visualPixels = {
      status: targetEngine === "chromium" ? "pass" : "blocked",
      passed: pixelResults.filter((p) => p.pass).length,
      total: pixelResults.length,
      failed: 0,
      unsupported: 0,
      failures: [],
      unsupportedDetails:
        targetEngine === "chromium"
          ? []
          : ["pixel comparison against Chromium skipped or disabled"],
    };
  } else {
    const failedPx = pixelResults.filter((p) => !p.pass);
    visualPixels = {
      status: pixelResults.length === 0 ? "blocked" : failedPx.length > 0 ? "fail" : "pass",
      passed: pixelResults.filter((p) => p.pass).length,
      total: pixelResults.length,
      failed: failedPx.length,
      unsupported: 0,
      failures: failedPx.map((p) => `${p.fixtureId}/${p.name}: ${p.reason ?? "pixel mismatch"}`),
      unsupportedDetails: [],
    };
  }

  // Clean shutdown across all target runs.
  const unclean = shutdownRecords.filter((s) => !s.clean);
  const cleanShutdown = {
    status: shutdownRecords.length === 0 ? "blocked" : unclean.length > 0 ? "fail" : "pass",
    passed: shutdownRecords.filter((s) => s.clean).length,
    total: shutdownRecords.length,
    failed: unclean.length,
    unsupported: 0,
    failures: unclean.map((s) => `${s.fixtureId} (${s.engine}): unclean shutdown`),
    unsupportedDetails: [],
  };

  // Stage timings recorded across target runs.
  const timedFixtures = Object.keys(timingSummary);
  const stageTimings = {
    status: timedFixtures.length === 0 ? "blocked" : "pass",
    passed: timedFixtures.length,
    total: Object.keys(fixtures).length,
    failed: 0,
    unsupported: 0,
    failures: [],
    unsupportedDetails: [],
    note: "Wall-clock per-step timings and frame.nextPresented timestamps collected; internal layout/paint/GPU stage counters remain host-optional.",
  };

  const categories = {
    namesAndRoles,
    stateAndRelations,
    keyboardAndFocus,
    pointerAndWheel,
    imeAndSelection,
    eventOrdering,
    firstPresent,
    resize,
    visualPixels,
    stageTimings,
    cleanShutdown,
  };

  const missingEvidence = [];
  if (missingFixtures.length > 0) {
    missingEvidence.push(`missing required fixture runs: ${missingFixtures.join(", ")}`);
  }
  for (const [catName, cat] of Object.entries(categories)) {
    if (cat.status === "blocked") {
      const detail = cat.unsupportedDetails[0] ?? "no executed assertions";
      missingEvidence.push(`${catName}: ${detail}`);
    }
  }
  for (const b of blockers) {
    missingEvidence.push(b);
  }

  const categoryValues = Object.values(categories);
  const hasHardFailure =
    categoryValues.some((c) => c.status === "fail") ||
    firstDivergences.some((d) => d.kind !== "a11y-unsupported");
  const hasBlocked =
    categoryValues.some((c) => c.status === "blocked") ||
    missingFixtures.length > 0 ||
    blockers.length > 0;

  let verdict;
  let status;
  let ok;
  if (hasHardFailure) {
    verdict = "fail";
    status = "failing";
    ok = false;
  } else if (hasBlocked) {
    verdict = "blocked";
    status = "blocked";
    ok = false;
  } else {
    verdict = "pass";
    status = "passing";
    ok = true;
  }

  const targetBinary =
    targetEngine === "compact"
      ? binaries.compact
      : targetEngine === "v8"
        ? binaries.v8
        : null;

  return {
    schema: "oxreact.aot.traces.accessibility.v1",
    generatedAt,
    platform: environment.platformId,
    gitRevision: environment.gitRevision,
    variant: variant ?? null,
    targetEngine,
    ok,
    status,
    verdict,
    viewport,
    pixelTolerance,
    chromium: environment.chromium,
    binary: targetBinary,
    categories,
    unsupportedCapabilities: allUnsupported,
    firstDivergences,
    missingEvidence,
    stageTimings: timingSummary,
  };
}
