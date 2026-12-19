// SPDX-License-Identifier: MIT
// Absolute performance budgets, relative regression gates, size objective
// accounting, noise/inconclusiveness checks, and missing-evidence detection
// matching oxreact-aot.md (M0, Validation, Release checks).

import { validUploadReport } from "./benchmark-uploads.mjs";
import { MIN_CONFIDENCE_PAIRS, evaluateNoise, relativeReductionPct, round, summarizeDistribution } from "./benchmark-stats.mjs";

const MIB = 1024 * 1024;

export const ABSOLUTE_BUDGETS = Object.freeze({
  startupMedianMs: 1500, // strict < 1500 ms
  typingP95Ms: 50, // <= 50 ms
  panOnTimeRatio: 0.95, // >= 0.95 (95%)
  packedExcalidrawBytes: 150 * MIB, // < 150 MiB (157,286,400 bytes ceiling in build.mjs)
  memoryWarmMedianPeakBytes: 416 * MIB, // <= 416 MiB (436,207,616 bytes)
  historical06Reference: Object.freeze({
    packedLinuxExcalidrawMiB: 107.1,
    strippedLinuxRuntimeMiB: 74.9,
    warmMemoryBudgetMiB: 416,
    documented06OverrunNote:
      "Track the documented 0.6 memory overrun explicitly (cold shader-cache peak and hardware driver allocations are reported separately from the 416 MiB warm budget).",
  }),
});

export const RELATIVE_GATES = Object.freeze({
  maxStartupMedianSlowdownPct: 5.0, // at most +5% slower median startup
  maxTypingP95SlowdownPct: 5.0, // at most +5% slower p95 input latency
  maxPanOnTimeDropPp: 1.0, // at most 1.0 percentage point fewer on-time frames
  maxMemoryWarmMedianIncreasePct: 0.0, // no increased median peak RSS
});

export const SIZE_OBJECTIVES = Object.freeze({
  runtimeReductionTargetPct: 50.0, // reported separately
  requireSmallerWholeDistribution: true, // smaller runtime with larger whole distribution = missed goal
  requiredFixtures: Object.freeze(["counter", "virtual-list", "excalidraw"]),
});

export const MIN_EVIDENCE = Object.freeze({
  startupColdPairs: 10,
  startupWarmPairs: 5,
  memoryWarmPairs: 10,
  memoryColdPairs: 10,
  panRuns: 3,
  panSlotsPerRun: 300,
  typingRuns: 3,
  typingKeysPerRun: 100,
});

/** Canonical fixture key for size ledgers ("counter", "virtual-list", "excalidraw", ...). */
export function normalizeFixtureName(name) {
  const raw = String(name ?? "")
    .trim()
    .toLowerCase()
    .replaceAll("_", "-");
  if (!raw) return null;
  if (raw === "virtuallist" || raw === "virtual-list") return "virtual-list";
  if (raw === "excalidraw" || raw === "excalidraw-native") return "excalidraw";
  if (raw === "counter" || raw === "app-counter") return "counter";
  return raw;
}

function inferFixtureFromLedger(entry, fallbackName = null) {
  const explicit =
    entry?.fixture ??
    entry?.name ??
    entry?.baseline?.fixture ??
    entry?.candidate?.fixture ??
    null;
  if (explicit) return normalizeFixtureName(explicit);
  const label = entry?.baseline?.label ?? entry?.candidate?.label ?? entry?.label ?? fallbackName ?? "";
  const match = String(label).match(/^(counter|virtual[-_]?list|excalidraw|shadcn|shell|workbench)\b/i);
  return match ? normalizeFixtureName(match[1]) : null;
}

function extractRuntimeShaFromLedgerSide(side) {
  return (
    side?.artifact?.runtime?.sha256 ??
    side?.runtime?.sha256 ??
    side?.runtimeSha256 ??
    null
  );
}

function extractSizes(artifact, ledgerEntry) {
  const dist = ledgerEntry?.distribution ?? null;
  const runtimeBytes =
    ledgerEntry?.runtimeBytes ??
    dist?.runtimeBytes ??
    artifact?.runtimeWithHelpersBytes ??
    artifact?.runtimeBytes ??
    null;
  const appBytes =
    ledgerEntry?.appBytes ??
    ledgerEntry?.packBytes ??
    dist?.appBytes ??
    dist?.packBytes ??
    artifact?.packBytes ??
    null;
  const wholeBytes =
    ledgerEntry?.wholeExecutableBytes ??
    ledgerEntry?.wholeBytes ??
    dist?.wholeExecutableBytes ??
    dist?.wholeBytes ??
    artifact?.wholeBytes ??
    artifact?.executableBytes ??
    null;
  const installedBytes =
    ledgerEntry?.installedBundleBytes ??
    ledgerEntry?.installedBytes ??
    dist?.installedBundleBytes ??
    wholeBytes;
  const compressedBytes =
    ledgerEntry?.compressedBytes ??
    ledgerEntry?.xz9Bytes ??
    ledgerEntry?.zstd19Bytes ??
    null;
  const helperBytes = ledgerEntry?.helperBytes ?? dist?.helperBytes ?? artifact?.helperBytes ?? 0;
  const runtimeSha256 =
    extractRuntimeShaFromLedgerSide(ledgerEntry) ??
    artifact?.runtimeSha256 ??
    artifact?.embeddedRuntimeBinding?.expectedRuntimeSha256 ??
    null;

  return {
    source: ledgerEntry ? "ledger" : "artifact",
    runtimeBytes,
    runtimeMiB: runtimeBytes !== null ? round(runtimeBytes / MIB, 2) : null,
    appBytes,
    appMiB: appBytes !== null ? round(appBytes / MIB, 2) : null,
    helperBytes,
    wholeBytes,
    wholeMiB: wholeBytes !== null ? round(wholeBytes / MIB, 2) : null,
    installedBytes,
    installedMiB: installedBytes !== null ? round(installedBytes / MIB, 2) : null,
    compressedBytes,
    compressedMiB: compressedBytes !== null ? round(compressedBytes / MIB, 2) : null,
    ...(ledgerEntry?.compressedByMethod ? { compressedByMethod: ledgerEntry.compressedByMethod } : {}),
    runtimeSha256,
  };
}

function pickLedgerEntry(ledger, role, variantId) {
  if (!ledger || typeof ledger !== "object") return null;
  if (ledger.variants && ledger.variants[variantId]) return ledger.variants[variantId];
  if (ledger[role]) return ledger[role];
  if (ledger.fixtures?.excalidraw?.[variantId]) return ledger.fixtures.excalidraw[variantId];
  if (ledger.fixtures?.excalidraw?.[role]) return ledger.fixtures.excalidraw[role];
  if (role === "baseline" && typeof ledger.runtimeBytes === "number") return ledger;
  return null;
}

/**
 * Ingests one or more ledger files (ledger compare, ledger suite, ledger measure,
 * or legacy variants/fixtures maps) plus optional on-disk fixture artifacts, and
 * validates that every fixture ledger's runtime SHA-256 matches the benchmark's
 * verified baseline/candidate runtime binaries.
 */
export function ingestLedgers(
  rawLedgers,
  {
    expectedBaselineVariant = "A",
    expectedCandidateVariant = null,
    expectedBaselineRuntimeSha256 = null,
    expectedCandidateRuntimeSha256 = null,
    fixtureArtifacts = {},
  } = {},
) {
  const byFixture = {};
  const bindingErrors = [];
  const list = Array.isArray(rawLedgers) ? rawLedgers : rawLedgers ? [rawLedgers] : [];

  const register = (fixtureName, record) => {
    const key = normalizeFixtureName(fixtureName);
    if (!key) return;
    byFixture[key] = { ...(byFixture[key] ?? {}), ...record, fixture: key };
  };

  for (const item of list) {
    if (!item || typeof item !== "object") continue;
    const sourcePath = item.__sourcePath ?? null;
    const data = item.__data ?? item;

    if (data.kind === "ledger-delta" || (data.baseline && data.candidate && data.delta)) {
      const fixture = inferFixtureFromLedger(data, sourcePath ? sourcePath.split(/[\\/]/).pop() : null) ?? "excalidraw";
      register(fixture, {
        source: sourcePath ?? "ledger-delta",
        baseline: data.baseline,
        candidate: data.candidate,
        baselineVariant: data.baseline?.variant ?? null,
        candidateVariant: data.candidate?.variant ?? null,
        baselineRuntimeSha256: extractRuntimeShaFromLedgerSide(data.baseline),
        candidateRuntimeSha256: extractRuntimeShaFromLedgerSide(data.candidate),
      });
    } else if (data.kind === "ledger-suite" || (data.fixtures && (Array.isArray(data.fixtures) || typeof data.fixtures === "object"))) {
      const entries = Array.isArray(data.fixtures)
        ? data.fixtures.map((f) => [inferFixtureFromLedger(f), f])
        : Object.entries(data.fixtures);
      for (const [rawName, fEntry] of entries) {
        if (!fEntry || typeof fEntry !== "object") continue;
        const fixture = normalizeFixtureName(rawName ?? inferFixtureFromLedger(fEntry));
        if (!fixture) continue;
        const baseSide =
          fEntry.baseline ??
          (expectedBaselineVariant && fEntry[expectedBaselineVariant]) ??
          fEntry.compare?.baseline ??
          null;
        const candSide =
          fEntry.candidate ??
          (expectedCandidateVariant && fEntry[expectedCandidateVariant]) ??
          fEntry.compare?.candidate ??
          null;
        register(fixture, {
          source: sourcePath ?? "ledger-suite",
          baseline: baseSide,
          candidate: candSide,
          baselineVariant: baseSide?.variant ?? null,
          candidateVariant: candSide?.variant ?? null,
          baselineRuntimeSha256: extractRuntimeShaFromLedgerSide(baseSide),
          candidateRuntimeSha256: extractRuntimeShaFromLedgerSide(candSide),
        });
      }
    } else if (data.variants && typeof data.variants === "object") {
      const baseSide = expectedBaselineVariant ? data.variants[expectedBaselineVariant] : null;
      const candSide = expectedCandidateVariant ? data.variants[expectedCandidateVariant] : null;
      register("excalidraw", {
        source: sourcePath ?? "ledger-variants",
        baseline: baseSide,
        candidate: candSide,
        baselineVariant: expectedBaselineVariant,
        candidateVariant: expectedCandidateVariant,
        baselineRuntimeSha256: extractRuntimeShaFromLedgerSide(baseSide),
        candidateRuntimeSha256: extractRuntimeShaFromLedgerSide(candSide),
      });
    } else if (typeof data.runtimeBytes === "number" || data.distribution) {
      const fixture = inferFixtureFromLedger(data, sourcePath ? sourcePath.split(/[\\/]/).pop() : null) ?? "excalidraw";
      const isCand = expectedCandidateVariant && data.variant === expectedCandidateVariant;
      const prev = byFixture[fixture] ?? {};
      register(fixture, {
        source: sourcePath ?? "ledger-measure",
        baseline: isCand ? prev.baseline ?? null : data,
        candidate: isCand ? data : prev.candidate ?? null,
        baselineVariant: isCand ? prev.baselineVariant ?? null : data.variant ?? null,
        candidateVariant: isCand ? data.variant ?? null : prev.candidateVariant ?? null,
        baselineRuntimeSha256: isCand
          ? prev.baselineRuntimeSha256 ?? null
          : extractRuntimeShaFromLedgerSide(data),
        candidateRuntimeSha256: isCand
          ? extractRuntimeShaFromLedgerSide(data)
          : prev.candidateRuntimeSha256 ?? null,
      });
    }
  }

  for (const [rawName, pair] of Object.entries(fixtureArtifacts ?? {})) {
    const fixture = normalizeFixtureName(rawName);
    if (!fixture || !pair) continue;
    const prev = byFixture[fixture] ?? {};
    register(fixture, {
      source: prev.source ?? "fixture-artifact",
      baselineArtifact: pair.baseline ?? prev.baselineArtifact ?? null,
      candidateArtifact: pair.candidate ?? prev.candidateArtifact ?? null,
      baselineRuntimeSha256:
        prev.baselineRuntimeSha256 ??
        pair.baseline?.runtimeSha256 ??
        pair.baseline?.embeddedRuntimeBinding?.expectedRuntimeSha256 ??
        null,
      candidateRuntimeSha256:
        prev.candidateRuntimeSha256 ??
        pair.candidate?.runtimeSha256 ??
        pair.candidate?.embeddedRuntimeBinding?.expectedRuntimeSha256 ??
        null,
    });
  }

  // Cross-check runtime SHA-256 and variant alignment across all ingested fixture ledgers.
  for (const [fixture, rec] of Object.entries(byFixture)) {
    if (expectedBaselineRuntimeSha256 && rec.baselineRuntimeSha256 && rec.baselineRuntimeSha256 !== expectedBaselineRuntimeSha256) {
      bindingErrors.push(
        `fixture ${fixture}: baseline ledger runtime SHA-256 (${rec.baselineRuntimeSha256.slice(0, 12)}) does not match benchmark baseline runtime (${expectedBaselineRuntimeSha256.slice(0, 12)})`,
      );
    }
    if (expectedCandidateRuntimeSha256 && rec.candidateRuntimeSha256 && rec.candidateRuntimeSha256 !== expectedCandidateRuntimeSha256) {
      bindingErrors.push(
        `fixture ${fixture}: candidate ledger runtime SHA-256 (${rec.candidateRuntimeSha256.slice(0, 12)}) does not match benchmark candidate runtime (${expectedCandidateRuntimeSha256.slice(0, 12)})`,
      );
    }
    if (expectedBaselineVariant && rec.baselineVariant && rec.baselineVariant !== expectedBaselineVariant) {
      bindingErrors.push(
        `fixture ${fixture}: baseline ledger variant ${rec.baselineVariant} does not match expected ${expectedBaselineVariant}`,
      );
    }
    if (expectedCandidateVariant && rec.candidateVariant && rec.candidateVariant !== expectedCandidateVariant) {
      bindingErrors.push(
        `fixture ${fixture}: candidate ledger variant ${rec.candidateVariant} does not match expected ${expectedCandidateVariant}`,
      );
    }
  }

  return {
    byFixture,
    entries: Object.values(byFixture),
    bindingErrors,
  };
}

function evaluateSingleFixtureSize({
  fixture,
  baselineArtifact = null,
  candidateArtifact = null,
  baselineLedger = null,
  candidateLedger = null,
  enforceSmallerWhole = true,
  check150MiBCeiling = false,
}) {
  const baseSizes = extractSizes(baselineArtifact, baselineLedger);
  const candSizes =
    candidateArtifact || candidateLedger ? extractSizes(candidateArtifact, candidateLedger) : null;
  const targetSizes = candSizes ?? baseSizes;
  const under150MiB =
    check150MiBCeiling && typeof targetSizes.wholeBytes === "number"
      ? targetSizes.wholeBytes < ABSOLUTE_BUDGETS.packedExcalidrawBytes
      : null;

  if (!candSizes) {
    return {
      fixture,
      mode: "baseline",
      baseline: baseSizes,
      candidate: null,
      packedUnder150MiB: under150MiB,
      runtimeReductionPct: null,
      met50PctRuntimeObjective: null,
      wholeDeltaBytes: null,
      wholeReductionPct: null,
      wholeSmaller: null,
      installedDeltaBytes: null,
      installedReductionPct: null,
      installedSmaller: null,
      movedBytesDetected: false,
      status:
        under150MiB === false
          ? "fail"
          : typeof baseSizes.wholeBytes === "number"
            ? "pass"
            : "missing-evidence",
      reasons:
        under150MiB === false
          ? [`${fixture}: packed binary ${targetSizes.wholeMiB} MiB is not under 150 MiB ceiling`]
          : typeof baseSizes.wholeBytes !== "number"
            ? [`${fixture}: missing whole executable byte size`]
            : [],
    };
  }

  const runtimeReductionPct = relativeReductionPct(baseSizes.runtimeBytes, candSizes.runtimeBytes);
  const wholeReductionPct = relativeReductionPct(baseSizes.wholeBytes, candSizes.wholeBytes);
  const installedReductionPct = relativeReductionPct(baseSizes.installedBytes, candSizes.installedBytes);
  const wholeDeltaBytes =
    typeof baseSizes.wholeBytes === "number" && typeof candSizes.wholeBytes === "number"
      ? candSizes.wholeBytes - baseSizes.wholeBytes
      : null;
  const installedDeltaBytes =
    typeof baseSizes.installedBytes === "number" && typeof candSizes.installedBytes === "number"
      ? candSizes.installedBytes - baseSizes.installedBytes
      : null;
  const met50PctRuntimeObjective =
    runtimeReductionPct !== null ? runtimeReductionPct >= SIZE_OBJECTIVES.runtimeReductionTargetPct : null;
  const wholeSmaller = wholeDeltaBytes !== null ? wholeDeltaBytes < 0 : null;
  const installedSmaller = installedDeltaBytes !== null ? installedDeltaBytes < 0 : null;
  const runtimeShrank =
    typeof baseSizes.runtimeBytes === "number" && typeof candSizes.runtimeBytes === "number"
      ? candSizes.runtimeBytes < baseSizes.runtimeBytes
      : false;
  const movedBytesDetected = Boolean(runtimeShrank && wholeDeltaBytes !== null && wholeDeltaBytes >= 0);

  const reasons = [];
  if (under150MiB === false) {
    reasons.push(`${fixture}: candidate packed binary ${candSizes.wholeMiB} MiB exceeds 150 MiB ceiling`);
  }
  if (movedBytesDetected) {
    reasons.push(
      `${fixture}: runtime shrank by ${runtimeReductionPct}% but whole distribution changed by ${wholeDeltaBytes >= 0 ? "+" : ""}${wholeDeltaBytes} bytes (moved bytes: missed size goal)`,
    );
  } else if (enforceSmallerWhole && wholeSmaller === false) {
    reasons.push(
      `${fixture}: candidate complete distribution (${candSizes.wholeMiB} MiB) is not smaller than baseline (${baseSizes.wholeMiB} MiB)`,
    );
  }
  if (wholeSmaller === null) {
    reasons.push(`${fixture}: missing whole distribution byte counts for baseline or candidate`);
  }

  let status = "pass";
  if (under150MiB === false || movedBytesDetected || (enforceSmallerWhole && wholeSmaller === false)) {
    status = "fail";
  } else if (wholeSmaller === null || runtimeReductionPct === null) {
    status = "missing-evidence";
  }

  return {
    fixture,
    mode: "paired",
    baseline: baseSizes,
    candidate: candSizes,
    packedUnder150MiB: under150MiB,
    runtimeReductionPct,
    met50PctRuntimeObjective,
    wholeDeltaBytes,
    wholeReductionPct,
    wholeSmaller,
    installedDeltaBytes,
    installedReductionPct,
    installedSmaller,
    movedBytesDetected,
    status,
    reasons,
  };
}

/**
 * Evaluates stripped runtime reduction, whole executable and installed bundle
 * deltas across Excalidraw plus counter and virtual-list fixtures (via ledgers
 * or direct fixture artifacts), the 50% runtime objective (reported separately),
 * and the "moved bytes" anti-regression rule.
 */
export function evaluateSizeComparison({
  baseline,
  candidate = null,
  ledger = null,
  ledgers = null,
  fixtureArtifacts = null,
  requireSmallerWhole = null,
  requireThreeFixtures = false,
} = {}) {
  const combinedLedgers = [
    ...(Array.isArray(ledgers) ? ledgers : ledgers ? [ledgers] : []),
    ...(ledger ? [ledger] : []),
  ];
  const baseRuntimeSha =
    baseline?.runtimeSha256 ?? baseline?.embeddedRuntimeBinding?.expectedRuntimeSha256 ?? null;
  const candRuntimeSha =
    candidate?.runtimeSha256 ?? candidate?.embeddedRuntimeBinding?.expectedRuntimeSha256 ?? null;

  const ingested = ingestLedgers(combinedLedgers, {
    expectedBaselineVariant: baseline?.variant ?? "A",
    expectedCandidateVariant: candidate?.variant ?? null,
    expectedBaselineRuntimeSha256: baseRuntimeSha,
    expectedCandidateRuntimeSha256: candRuntimeSha,
    fixtureArtifacts: fixtureArtifacts ?? {},
  });

  const isCalibrationAA = Boolean(
    baseline?.variant && candidate?.variant && baseline.variant === candidate.variant,
  );
  const enforceSmallerWhole =
    requireSmallerWhole ??
    (SIZE_OBJECTIVES.requireSmallerWholeDistribution && !isCalibrationAA && baseline?.variant === "A");

  // Primary (Excalidraw) evaluation
  const excalLedger = ingested.byFixture.excalidraw ?? null;
  const primaryBaseLedger =
    excalLedger?.baseline ?? pickLedgerEntry(ledger, "baseline", baseline?.variant);
  const primaryCandLedger =
    excalLedger?.candidate ??
    (candidate ? pickLedgerEntry(ledger, "candidate", candidate?.variant) : null);

  const primary = evaluateSingleFixtureSize({
    fixture: "excalidraw",
    baselineArtifact: baseline,
    candidateArtifact: candidate,
    baselineLedger: primaryBaseLedger,
    candidateLedger: primaryCandLedger,
    enforceSmallerWhole,
    check150MiBCeiling: true,
  });

  // Per-fixture evaluations (always include excalidraw plus any ingested fixtures)
  const fixtures = {
    excalidraw: primary,
  };
  for (const [fixture, rec] of Object.entries(ingested.byFixture)) {
    if (fixture === "excalidraw") continue;
    fixtures[fixture] = evaluateSingleFixtureSize({
      fixture,
      baselineArtifact: rec.baselineArtifact ?? null,
      candidateArtifact: rec.candidateArtifact ?? null,
      baselineLedger: rec.baseline ?? null,
      candidateLedger: rec.candidate ?? null,
      enforceSmallerWhole,
      check150MiBCeiling: false,
    });
  }

  const missingFixtures = [];
  const failedFixtures = [];
  if (candidate && enforceSmallerWhole && requireThreeFixtures) {
    for (const req of SIZE_OBJECTIVES.requiredFixtures) {
      const entry = fixtures[req];
      if (!entry || entry.wholeSmaller === null) {
        missingFixtures.push(req);
      } else if (entry.status === "fail" || entry.wholeSmaller !== true || entry.movedBytesDetected) {
        failedFixtures.push(req);
      }
    }
  } else if (candidate && enforceSmallerWhole) {
    for (const [name, entry] of Object.entries(fixtures)) {
      if (entry.status === "fail" || entry.wholeSmaller === false || entry.movedBytesDetected) {
        failedFixtures.push(name);
      }
    }
  }

  const reasons = [...primary.reasons];
  for (const err of ingested.bindingErrors) reasons.push(err);
  for (const name of failedFixtures) {
    if (name !== "excalidraw") {
      reasons.push(...(fixtures[name]?.reasons ?? [`${name}: complete distribution is not smaller than baseline`]));
    }
  }
  for (const name of missingFixtures) {
    reasons.push(`missing complete-distribution size evidence for required fixture "${name}"`);
  }

  let status = primary.status;
  if (ingested.bindingErrors.length > 0) {
    status = "invalid";
  } else if (primary.status === "fail" || failedFixtures.length > 0) {
    status = "fail";
  } else if (primary.status === "missing-evidence" || missingFixtures.length > 0) {
    status = "missing-evidence";
  }

  const allThreeFixturesSmaller =
    candidate
      ? SIZE_OBJECTIVES.requiredFixtures.every(
          (req) => fixtures[req]?.wholeSmaller === true && !fixtures[req]?.movedBytesDetected,
        )
      : null;

  return {
    mode: candidate ? "paired" : "baseline",
    baseline: primary.baseline,
    candidate: primary.candidate,
    packedUnder150MiB: primary.packedUnder150MiB,
    limitBytes: ABSOLUTE_BUDGETS.packedExcalidrawBytes,
    limitMiB: round(ABSOLUTE_BUDGETS.packedExcalidrawBytes / MIB, 1),
    runtimeReductionPct: primary.runtimeReductionPct,
    met50PctRuntimeObjective: primary.met50PctRuntimeObjective,
    wholeDeltaBytes: primary.wholeDeltaBytes,
    wholeReductionPct: primary.wholeReductionPct,
    wholeSmaller: primary.wholeSmaller,
    installedDeltaBytes: primary.installedDeltaBytes,
    installedReductionPct: primary.installedReductionPct,
    installedSmaller: primary.installedSmaller,
    movedBytesDetected: primary.movedBytesDetected,
    fixtures,
    requiredFixtures: [...SIZE_OBJECTIVES.requiredFixtures],
    missingFixtures,
    failedFixtures,
    allThreeFixturesSmaller,
    bindingErrors: ingested.bindingErrors,
    status,
    reasons: [...new Set(reasons)],
  };
}

// Count paired launches, never frames or keystrokes. Re-check saved reports
// too, including ones that published a bootstrap interval for three runs.
function relativeGate(id, comparison, limit, noise, counts, { pan = false } = {}) {
  const pairs = comparison?.pairs;
  const enough = Number.isSafeInteger(pairs) && pairs >= MIN_CONFIDENCE_PAIRS;
  const complete = counts.every((n) => n === pairs) && comparison?.droppedPairs === 0;
  const delta = pan ? comparison?.medianDiffPp : comparison?.medianDeltaPct;
  const interval = pan ? comparison?.ci95MedianDiff : comparison?.ci95MedianDeltaPct;
  const usable = enough && complete && Array.isArray(interval) && interval.length === 2
    && interval.every(Number.isFinite) && interval[0] <= interval[1];
  const ci = usable ? interval.map((x) => pan ? round(x * 100, 10) : x) : null;
  const noisy = Object.keys(noise ?? {}).filter((role) => noise[role]?.status === "noisy");
  const quiet = noise?.baseline && noise?.candidate && Object.values(noise).every((n) => n?.status === "quiet");
  const gate = {
    id, pairs: pairs ?? null, minConfidencePairs: MIN_CONFIDENCE_PAIRS,
    noiseStatus: noisy.length ? "noisy" : quiet ? "quiet" : "insufficient",
    ...(pan
      ? { diffPp: delta ?? null, ci95DiffPp: ci, minDiffPp: limit }
      : { deltaPct: delta ?? null, ci95Pct: ci, limitPct: limit }),
  };
  const block = (status, reason) => ({ ...gate, status, reason: `${id}: ${reason}` });
  if (!Number.isFinite(delta)) return block("missing-evidence", "missing paired measurement");

  const unit = pan ? " pp" : "%";
  const exceeds = (x) => pan ? x < limit : x > limit;
  if (exceeds(delta) && !(noisy.length && ci && !exceeds(ci[pan ? 1 : 0]))) {
    return block("fail", `median change ${round(delta, 6)}${unit} breaches ${limit}${unit} limit`);
  }
  if (!enough) {
    return block("inconclusive", `need at least ${MIN_CONFIDENCE_PAIRS} independent run pairs for confidence reporting (have ${pairs ?? "unknown"})`);
  }
  if (!complete) return block("missing-evidence", "paired run count disagrees with samples or pairs were dropped");
  if (!ci) return block("inconclusive", "missing or invalid paired bootstrap interval");
  if (exceeds(ci[pan ? 0 : 1])) {
    return block("inconclusive", `approximate 95% bootstrap interval [${round(ci[0], 6)}, ${round(ci[1], 6)}]${unit} extends beyond ${limit}${unit}`);
  }
  if (!quiet) {
    return block("inconclusive", noisy.length ? `dispersion exceeds ceiling for ${noisy.join(", ")}` : "missing dispersion evidence");
  }
  return { ...gate, status: "pass", reason: null };
}

/**
 * Evaluates all M0 / A-F / M8 gates on a benchmark report.
 * Always fails closed on variant mismatch, invalid runs, noisy/inconclusive
 * comparisons, or missing evidence when promotion is evaluated.
 */
export function evaluateGates(
  report,
  {
    ledger = null,
    ledgers = null,
    fixtureArtifacts = null,
    requireFullEvidence = true,
    requireThreeFixtures = null,
  } = {},
) {
  const mode = report?.mode === "paired" ? "paired" : "baseline";
  const targetRole = mode === "paired" ? "candidate" : "baseline";
  const workloads = report?.workloads ?? {};
  const missingEvidence = [];
  const blockers = [];

  // 1. Variant & pair verification
  const pairVer = report?.pairVerification ?? null;
  const baselineVer = report?.artifacts?.baseline?.verification ?? null;
  const candidateVer = report?.artifacts?.candidate?.verification ?? null;
  const variantErrors = [
    ...(pairVer?.errors ?? []),
    ...(baselineVer?.errors ?? []).map((e) => `baseline: ${e}`),
    ...(candidateVer?.errors ?? []).map((e) => `candidate: ${e}`),
  ];
  const variantGate = {
    status: variantErrors.length === 0 ? "pass" : "invalid",
    errors: [...new Set(variantErrors)],
  };
  if (variantGate.status !== "pass") {
    blockers.push(`variant verification failed: ${variantGate.errors.join("; ")}`);
  }

  // 1b. Release artifact binding verification (embedded runtime prefix + --release-evidence)
  const releaseBinding = report?.releaseBinding ?? null;
  const bindingErrors = [...(releaseBinding?.errors ?? [])];
  if (report?.artifacts?.baseline?.embeddedRuntimeBinding?.checked && report.artifacts.baseline.embeddedRuntimeBinding.matched !== true) {
    bindingErrors.push(
      `baseline: ${report.artifacts.baseline.embeddedRuntimeBinding.error ?? "embedded runtime mismatch"}`,
    );
  }
  if (report?.artifacts?.candidate?.embeddedRuntimeBinding?.checked && report.artifacts.candidate.embeddedRuntimeBinding.matched !== true) {
    bindingErrors.push(
      `candidate: ${report.artifacts.candidate.embeddedRuntimeBinding.error ?? "embedded runtime mismatch"}`,
    );
  }
  const releaseBindingGate = {
    status: bindingErrors.length > 0 ? "invalid" : releaseBinding?.bound ? "pass" : "unverified",
    evidenceProvided: Boolean(releaseBinding?.evidenceProvided),
    bound: Boolean(releaseBinding?.bound),
    platform: releaseBinding?.platform ?? report?.environment?.host?.platformId ?? null,
    errors: [...new Set(bindingErrors)],
    warnings: [...(releaseBinding?.warnings ?? [])],
  };
  for (const err of releaseBindingGate.errors) {
    blockers.push(`release binding: ${err}`);
  }

  // 2. Environment pinning & isolation checks
  const env = report?.environment ?? {};
  const envWarnings = [];
  const envErrors = [];
  if (env.display?.lavapipe) {
    missingEvidence.push("hardware GPU windowed run (ran on software lavapipe)");
  }
  if (env.display?.headless && !env.display?.lavapipe) {
    missingEvidence.push("windowed presentation run (ran headless)");
  }
  if (env.host?.platform === "linux" && env.host?.cpuWeight !== null && env.host?.cpuWeight !== 10000) {
    envWarnings.push(`Linux cpu.weight is ${env.host.cpuWeight}, not 10000 (systemd measurement scope recommended)`);
  }
  if (env.excalidraw?.clean === false) {
    envErrors.push("vendor/excalidraw submodule is dirty (unmodified upstream tree required)");
  }
  const targetArtifact = report?.artifacts?.[targetRole];
  if (targetArtifact && (targetArtifact.profile === "debug" || targetArtifact.stripped === false)) {
    envWarnings.push(
      `target artifact is not a stripped dist build (profile=${targetArtifact.profile}, stripped=${targetArtifact.stripped})`,
    );
    missingEvidence.push("stripped dist profile binary for shipping comparison");
  }
  const environmentGate = {
    status: envErrors.length > 0 ? "invalid" : envWarnings.length > 0 ? "warning" : "pass",
    errors: envErrors,
    warnings: envWarnings,
  };
  for (const err of envErrors) blockers.push(err);

  // 3. Workload validity & sample sufficiency
  const validityErrors = [];
  const completenessChecks = {};
  const noiseSummaries = {};

  const checkWorkloadValidity = (key, wl) => {
    if (!wl || wl.status === "not-run" || wl.status === "missing-evidence") return;
    for (const role of mode === "paired" ? ["baseline", "candidate"] : ["baseline"]) {
      const side = wl[role];
      if (!side) continue;
      if (side.valid === false) {
        for (const r of side.invalidReasons?.length ? side.invalidReasons : ["invalid run"]) {
          validityErrors.push(`${key} (${role}): ${r}`);
        }
      }
      for (const launchErr of side.launchAssertionErrors ?? []) {
        validityErrors.push(`${key} (${role}) launch assertion: ${launchErr}`);
      }
    }
  };

  for (const key of ["startupCold", "startupWarm", "interactionCold", "interactionWarm", "memoryWarm", "memoryCold", "pan", "typing"]) {
    checkWorkloadValidity(key, workloads[key]);
  }
  const validityGate = {
    status: validityErrors.length === 0 ? "pass" : "invalid",
    errors: validityErrors,
  };
  for (const err of validityErrors) blockers.push(err);

  // Helper to get target side summary
  const sideOf = (wlKey) => workloads[wlKey]?.[targetRole] ?? null;
  const pairedOf = (wlKey) => workloads[wlKey]?.paired ?? null;

  // 4. Absolute performance budgets (existing Excalidraw budgets from oxreact-aot.md)
  const absolute = {};

  // 4a. Startup < 1500 ms for both cache states. Report the slower median.
  const startupTarget = ["startupWarm", "startupCold"]
    .map((key) => ({ key, stats: sideOf(key)?.firstPresentedFrameMs }))
    .filter(({ stats }) => stats?.n > 0 && Number.isFinite(stats.median))
    .sort((a, b) => b.stats.median - a.stats.median)[0];
  if (!startupTarget) {
    absolute.startup = {
      status: "missing-evidence",
      source: null,
      medianMs: null,
      limitMs: ABSOLUTE_BUDGETS.startupMedianMs,
    };
    missingEvidence.push("startup latency measurement");
  } else {
    const passed = startupTarget.stats.median < ABSOLUTE_BUDGETS.startupMedianMs;
    absolute.startup = {
      status: passed ? "pass" : "fail",
      source: startupTarget.key,
      medianMs: startupTarget.stats.median,
      limitMs: ABSOLUTE_BUDGETS.startupMedianMs,
    };
    if (!passed) {
      blockers.push(`${startupTarget.key} median ${startupTarget.stats.median} ms >= ${ABSOLUTE_BUDGETS.startupMedianMs} ms budget`);
    }
  }

  // 4b. Typing p95 <= 50 ms (every target: excalidraw & textarea)
  const typingSide = sideOf("typing");
  if (!typingSide || !typingSide.targets || Object.keys(typingSide.targets).length === 0) {
    absolute.typing = {
      status: "missing-evidence",
      limitP95Ms: ABSOLUTE_BUDGETS.typingP95Ms,
      targets: {},
    };
    missingEvidence.push("Excalidraw and textarea typing input-to-present latency");
  } else {
    const targetResults = {};
    let anyFail = false;
    let anyMissing = false;
    for (const targetName of ["excalidraw", "textarea"]) {
      const t = typingSide.targets[targetName];
      if (!t || typeof t.p95Ms !== "number" || (t.count ?? 0) === 0) {
        targetResults[targetName] = { status: "missing-evidence", p95Ms: null, count: t?.count ?? 0 };
        anyMissing = true;
        missingEvidence.push(`typing latency for target "${targetName}"`);
      } else {
        const passed = t.valid !== false && t.p95Ms <= ABSOLUTE_BUDGETS.typingP95Ms;
        targetResults[targetName] = {
          status: passed ? "pass" : "fail",
          p50Ms: t.p50Ms ?? null,
          p95Ms: t.p95Ms,
          maxMs: t.maxMs ?? null,
          count: t.count,
        };
        if (!passed) {
          anyFail = true;
          blockers.push(`typing (${targetName}) p95 ${t.p95Ms} ms > ${ABSOLUTE_BUDGETS.typingP95Ms} ms budget`);
        }
      }
    }
    absolute.typing = {
      status: anyFail ? "fail" : anyMissing ? "missing-evidence" : "pass",
      limitP95Ms: ABSOLUTE_BUDGETS.typingP95Ms,
      targets: targetResults,
    };
  }

  // 4c. Pan on-time frames >= 95%
  const panSide = sideOf("pan");
  if (!panSide || typeof panSide.minDeadlineRatio !== "number") {
    absolute.pan = {
      status: "missing-evidence",
      minDeadlineRatio: null,
      medianDeadlineRatio: null,
      limitRatio: ABSOLUTE_BUDGETS.panOnTimeRatio,
    };
    missingEvidence.push("Excalidraw 1,000-element pan frame pacing");
  } else {
    const passed = panSide.valid !== false && panSide.minDeadlineRatio >= ABSOLUTE_BUDGETS.panOnTimeRatio;
    absolute.pan = {
      status: passed ? "pass" : "fail",
      minDeadlineRatio: panSide.minDeadlineRatio,
      medianDeadlineRatio: panSide.medianDeadlineRatio ?? null,
      frameBudgetMissesTotal: panSide.frameBudgetMissesTotal ?? null,
      limitRatio: ABSOLUTE_BUDGETS.panOnTimeRatio,
    };
    if (!passed) {
      blockers.push(
        `pan min on-time frame ratio ${(panSide.minDeadlineRatio * 100).toFixed(1)}% < 95.0% budget`,
      );
    }
  }

  // 4d. Warm peak process-tree RSS <= 416 MiB (cold memory and headless-rss/lavapipe
  // diagnostics are reported separately and never satisfy the windowed 416 MiB gate!)
  const memWarmWl = workloads.memoryWarm ?? null;
  const memWarmDiagnostic = Boolean(
    memWarmWl?.diagnostic || memWarmWl?.lavapipe || memWarmWl?.promotionEligible === false,
  );
  const memWarmSide = sideOf("memoryWarm");
  const memColdSide = sideOf("memoryCold");
  if (!memWarmSide || typeof memWarmSide.peakProcessTreeRssBytes?.median !== "number") {
    absolute.memoryWarm = {
      status: "missing-evidence",
      medianPeakBytes: null,
      medianPeakMiB: null,
      limitBytes: ABSOLUTE_BUDGETS.memoryWarmMedianPeakBytes,
      limitMiB: round(ABSOLUTE_BUDGETS.memoryWarmMedianPeakBytes / MIB, 1),
      overrunBytes: null,
      overrunMiB: null,
    };
    missingEvidence.push("warm Excalidraw peak process-tree RSS memory measurement");
  } else if (memWarmDiagnostic) {
    const medianPeak = memWarmSide.peakProcessTreeRssBytes.median;
    absolute.memoryWarm = {
      status: "missing-evidence",
      diagnosticOnly: true,
      diagnosticKind: memWarmWl?.diagnostic ?? (memWarmWl?.lavapipe ? "lavapipe" : "headless"),
      diagnosticMedianPeakBytes: medianPeak,
      diagnosticMedianPeakMiB: round(medianPeak / MIB, 1),
      medianPeakBytes: null,
      medianPeakMiB: null,
      limitBytes: ABSOLUTE_BUDGETS.memoryWarmMedianPeakBytes,
      limitMiB: round(ABSOLUTE_BUDGETS.memoryWarmMedianPeakBytes / MIB, 1),
      overrunBytes: null,
      overrunMiB: null,
      note: "Headless/lavapipe memory diagnostics are excluded from the windowed 416 MiB release gate.",
    };
    missingEvidence.push("windowed hardware warm Excalidraw peak process-tree RSS measurement (only headless/diagnostic RSS recorded)");
  } else {
    const medianPeak = memWarmSide.peakProcessTreeRssBytes.median;
    const passed = memWarmSide.valid !== false && medianPeak <= ABSOLUTE_BUDGETS.memoryWarmMedianPeakBytes;
    const overrunBytes = Math.max(0, medianPeak - ABSOLUTE_BUDGETS.memoryWarmMedianPeakBytes);
    absolute.memoryWarm = {
      status: passed ? "pass" : "fail",
      medianPeakBytes: medianPeak,
      medianPeakMiB: round(medianPeak / MIB, 1),
      limitBytes: ABSOLUTE_BUDGETS.memoryWarmMedianPeakBytes,
      limitMiB: round(ABSOLUTE_BUDGETS.memoryWarmMedianPeakBytes / MIB, 1),
      overrunBytes,
      overrunMiB: round(overrunBytes / MIB, 1),
      overrunTracked06Note: ABSOLUTE_BUDGETS.historical06Reference.documented06OverrunNote,
    };
    if (!passed) {
      blockers.push(
        `warm peak process-tree RSS ${round(medianPeak / MIB, 1)} MiB > 416 MiB budget (+${round(overrunBytes / MIB, 1)} MiB overrun)`,
      );
    }
  }

  absolute.memoryCold = {
    status: "report-only",
    medianPeakBytes: memColdSide?.peakProcessTreeRssBytes?.median ?? null,
    medianPeakMiB:
      typeof memColdSide?.peakProcessTreeRssBytes?.median === "number"
        ? round(memColdSide.peakProcessTreeRssBytes.median / MIB, 1)
        : null,
    note: "Cold shader-cache memory is report-only and never compared against the 416 MiB warm budget.",
  };

  // 4e. Size comparison across Excalidraw + counter + virtual-list fixtures & < 150 MiB ceiling
  const reportLedgers = report?.ingestedLedgers ?? null;
  const reportFixtures = report?.fixtures?.sizes ?? report?.sizeFixtures ?? null;
  const combinedLedgers = [
    ...(Array.isArray(ledgers) ? ledgers : ledgers ? [ledgers] : []),
    ...(Array.isArray(reportLedgers) ? reportLedgers : reportLedgers ? [reportLedgers] : []),
    ...(reportFixtures ? [{ fixtures: reportFixtures }] : []),
  ];
  const enforceThree = requireThreeFixtures ?? (mode === "paired" && requireFullEvidence);
  const size = evaluateSizeComparison({
    baseline: report?.artifacts?.baseline,
    candidate: report?.artifacts?.candidate ?? null,
    ledger,
    ledgers: combinedLedgers,
    fixtureArtifacts: fixtureArtifacts ?? report?.fixtureArtifacts ?? null,
    requireThreeFixtures: enforceThree,
  });
  absolute.packedSize = {
    status: size.packedUnder150MiB === null ? "missing-evidence" : size.packedUnder150MiB ? "pass" : "fail",
    wholeBytes: (size.candidate ?? size.baseline).wholeBytes,
    wholeMiB: (size.candidate ?? size.baseline).wholeMiB,
    limitBytes: ABSOLUTE_BUDGETS.packedExcalidrawBytes,
    limitMiB: round(ABSOLUTE_BUDGETS.packedExcalidrawBytes / MIB, 1),
  };
  if (size.status === "invalid" || size.status === "fail") {
    for (const reason of size.reasons) blockers.push(`size: ${reason}`);
  } else if (size.status === "missing-evidence") {
    for (const reason of size.reasons) missingEvidence.push(`size: ${reason}`);
  }

  // 5. Relative regression gates (paired mode only)
  const relative = {};
  if (mode === "paired") {
    const roles = ["baseline", "candidate"];
    for (const key of ["startupCold", "startupWarm"]) {
      const wl = workloads[key];
      relative[key] = relativeGate(
        `relative.${key}.median`, wl?.paired?.firstPresentedFrameMs,
        RELATIVE_GATES.maxStartupMedianSlowdownPct, wl?.noise,
        roles.map((role) => wl?.[role]?.firstPresentedFrameMs?.n),
      );
    }

    const typing = workloads.typing;
    const targets = roles.map((role) => typing?.[role]?.targets?.excalidraw);
    // Preserve the existing pooled-key noise ceiling. Also check the
    // dispersion of the run p95s used by the paired comparison.
    const typingNoise = { ...typing?.noise?.excalidraw };
    const typingCounts = targets.map((t) => t?.runs);
    for (const [i, role] of roles.entries()) {
      const runs = targets[i]?.perRunP95Ms;
      const stats = summarizeDistribution(Array.isArray(runs) ? runs : []);
      typingCounts.push(stats.n);
      typingNoise[role + "RunP95"] = evaluateNoise(stats, "typing");
    }
    relative.typingP95 = relativeGate(
      "relative.typing.excalidraw.p95", typing?.paired?.targets?.excalidraw?.p95Ms,
      RELATIVE_GATES.maxTypingP95SlowdownPct, typingNoise, typingCounts,
    );
    relative.typingP95.runNoise = { baseline: typingNoise.baselineRunP95, candidate: typingNoise.candidateRunP95 };
    // A median of run p95s can mask a regression in the pooled p95.
    const [first, second] = targets.map((t) => t?.p95Ms);
    if (Number.isFinite(first) && first > 0 && Number.isFinite(second)) {
      const pooledDeltaPct = ((second - first) / first) * 100;
      relative.typingP95.pooledDeltaPct = pooledDeltaPct;
      if (pooledDeltaPct > RELATIVE_GATES.maxTypingP95SlowdownPct) {
        relative.typingP95.status = "fail";
        relative.typingP95.reason = `relative.typing.excalidraw.p95: pooled slowdown ${round(pooledDeltaPct, 6)}% exceeds ${RELATIVE_GATES.maxTypingP95SlowdownPct}%`;
      }
    } else {
      missingEvidence.push("paired pooled Excalidraw typing p95 measurements");
    }
    relative.panOnTime = relativeGate(
      "relative.pan.onTimeFrames", pairedOf("pan")?.deadlineRatio,
      -RELATIVE_GATES.maxPanOnTimeDropPp, workloads.pan?.noise,
      roles.map((role) => workloads.pan?.[role]?.runCount), { pan: true },
    );
    relative.memoryWarm = relativeGate(
      "relative.memoryWarm.peakProcessTreeRss", memWarmDiagnostic ? null : pairedOf("memoryWarm")?.peakProcessTreeRssBytes,
      RELATIVE_GATES.maxMemoryWarmMedianIncreasePct, workloads.memoryWarm?.noise,
      roles.map((role) => workloads.memoryWarm?.[role]?.peakProcessTreeRssBytes?.n),
    );

    for (const gate of Object.values(relative)) {
      if (gate.status === "fail" || gate.status === "inconclusive") {
        if (gate.reason) blockers.push(gate.reason);
      } else if (gate.status === "missing-evidence") {
        if (gate.reason) missingEvidence.push(gate.reason);
      }
    }
  }

  // 6. Sample-count completeness & GPU upload evidence checks
  const checkCount = (id, actual, required, label) => {
    const ok = typeof actual === "number" && actual >= required;
    completenessChecks[id] = { actual: actual ?? 0, required, passed: ok };
    if (!ok) {
      missingEvidence.push(`${label}: have ${actual ?? 0}, need at least ${required} for full M0/promotion gate`);
    }
  };
  checkCount(
    "startupColdPairs",
    sideOf("startupCold")?.firstPresentedFrameMs?.n ?? 0,
    MIN_EVIDENCE.startupColdPairs,
    "cold startup runs/pairs",
  );
  checkCount(
    "startupWarmPairs",
    sideOf("startupWarm")?.firstPresentedFrameMs?.n ?? 0,
    MIN_EVIDENCE.startupWarmPairs,
    "warm startup runs/pairs",
  );
  checkCount(
    "memoryWarmPairs",
    memWarmDiagnostic ? 0 : sideOf("memoryWarm")?.peakProcessTreeRssBytes?.n ?? 0,
    MIN_EVIDENCE.memoryWarmPairs,
    "warm memory runs/pairs",
  );
  checkCount(
    "memoryColdPairs",
    sideOf("memoryCold")?.peakProcessTreeRssBytes?.n ?? 0,
    MIN_EVIDENCE.memoryColdPairs,
    "cold memory runs/pairs",
  );
  checkCount(
    "panRuns",
    panSide?.runCount ?? 0,
    MIN_EVIDENCE.panRuns,
    "Excalidraw pan runs",
  );
  checkCount(
    "typingExcalidrawKeys",
    typingSide?.targets?.excalidraw?.count ?? 0,
    MIN_EVIDENCE.typingRuns * MIN_EVIDENCE.typingKeysPerRun,
    "Excalidraw typing key samples",
  );

  // Re-evaluate both roles from the actual counter pairs saved in the
  // report. A cached verdict or clearing missingEvidence is insufficient.
  const checkUploads = (label, side, expected, required) => {
    const metrics = side?.gpuUploads;
    const passed = Number.isSafeInteger(expected) && expected >= required
      && validUploadReport(metrics, expected);
    completenessChecks[label] = {
      actual: Array.isArray(metrics?.runs) ? metrics.runs.length : 0,
      required: Math.max(required, expected ?? 0),
      passed,
    };
    if (!passed) missingEvidence.push(`${label}: missing or inconsistent per-frame GPU upload count and bytes`);
  };
  for (const role of mode === "paired" ? ["baseline", "candidate"] : ["baseline"]) {
    const pan = workloads.pan?.[role];
    checkUploads(`pan.${role}.gpuUploads`, pan, pan?.runCount, MIN_EVIDENCE.panRuns);
    for (const target of ["excalidraw", "textarea"]) {
      const typing = workloads.typing?.[role]?.targets?.[target];
      checkUploads(`typing.${role}.${target}.gpuUploads`, typing, typing?.runs, MIN_EVIDENCE.typingRuns);
    }
  }

  // Collect noise summaries and explicit GPU upload counter gaps
  for (const [wlKey, wl] of Object.entries(workloads)) {
    if (wl?.noise) noiseSummaries[wlKey] = wl.noise;
    for (const gap of wl?.missingEvidence ?? []) {
      missingEvidence.push(`${wlKey}: ${gap}`);
    }
  }

  // Per-workload explicit status map (distinguishes pass, fail, inconclusive, partial, diagnostic-only, missing-evidence, invalid, not-run)
  const workloadStatuses = {};
  for (const wlKey of ["startupCold", "startupWarm", "interactionCold", "interactionWarm", "memoryWarm", "memoryCold", "pan", "typing"]) {
    const wl = workloads[wlKey];
    if (!wl || wl.status === "not-run") {
      workloadStatuses[wlKey] = "not-run";
    } else if (wl.status === "missing-evidence") {
      workloadStatuses[wlKey] = "missing-evidence";
    } else if (wl.diagnostic || wl.lavapipe || wl.promotionEligible === false) {
      workloadStatuses[wlKey] = "diagnostic-only";
    } else {
      const roles = mode === "paired" ? ["baseline", "candidate"] : ["baseline"];
      const anyInvalid = roles.some((r) => wl[r]?.valid === false);
      const anyValid = roles.some((r) => (wl[r]?.validRuns ?? (wl[r]?.valid ? 1 : 0)) > 0);
      if (anyInvalid && anyValid) workloadStatuses[wlKey] = "partial";
      else if (anyInvalid) workloadStatuses[wlKey] = "invalid";
      else if (wl.status === "partial") workloadStatuses[wlKey] = "partial";
      else workloadStatuses[wlKey] = "measured";
    }
  }

  // 7. Determine overall verdict
  const allStatuses = [
    variantGate.status,
    releaseBindingGate.status === "unverified" ? "pass" : releaseBindingGate.status,
    environmentGate.status,
    validityGate.status,
    absolute.startup.status,
    absolute.typing.status,
    absolute.pan.status,
    absolute.memoryWarm.status,
    absolute.packedSize.status,
    size.status,
    ...Object.values(relative).map((g) => g.status),
  ];

  let verdict = "pass";
  if (allStatuses.includes("invalid")) {
    verdict = "invalid";
  } else if (allStatuses.includes("fail")) {
    verdict = "fail";
  } else if (allStatuses.includes("inconclusive")) {
    verdict = "inconclusive";
  } else if (requireFullEvidence && (allStatuses.includes("missing-evidence") || missingEvidence.length > 0)) {
    verdict = "missing-evidence";
  }

  const uniqueMissing = [...new Set(missingEvidence)];
  const uniqueBlockers = [...new Set(blockers)];
  const promotionAllowed = verdict === "pass" && uniqueMissing.length === 0 && uniqueBlockers.length === 0;
  const promotionVerdict = promotionAllowed
    ? "pass"
    : verdict === "fail" || verdict === "invalid" || uniqueBlockers.length > 0
      ? "fail"
      : "blocked";

  return {
    verdict,
    promotionAllowed,
    promotionVerdict,
    mode,
    targetRole,
    budgets: ABSOLUTE_BUDGETS,
    relativeLimits: RELATIVE_GATES,
    minEvidence: MIN_EVIDENCE,
    variant: variantGate,
    releaseBinding: releaseBindingGate,
    environment: environmentGate,
    validity: validityGate,
    absolute,
    relative,
    size,
    workloadStatuses,
    noise: noiseSummaries,
    completeness: completenessChecks,
    missingEvidence: uniqueMissing,
    blockers: uniqueBlockers,
  };
}
