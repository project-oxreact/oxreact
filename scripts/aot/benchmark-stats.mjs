// SPDX-License-Identifier: MIT
// Statistical summary, percentile, paired comparison, bootstrap confidence
// interval, noise classification, and M0 reproducibility helpers for the
// OxReact AOT benchmark harness.

export const DEFAULT_BOOTSTRAP_SEED = 20260401;
export const DEFAULT_BOOTSTRAP_RESAMPLES = 2000;

// A sample range misses its population median with probability at most
// 2 / 2^n for independent draws. Comparing two medians, even the two
// full ranges need n >= 7 to bound their combined miss rate below 5%
// by the union bound. Use this as a reporting floor only. The paired
// percentile bootstrap remains approximate and assumes independent runs.
export const MIN_CONFIDENCE_PAIRS = 7;

export const DEFAULT_NOISE_THRESHOLDS = Object.freeze({
  startup: Object.freeze({
    maxCv: 0.12,
    maxIqrRatio: 0.12,
    maxReproDeltaPct: 10,
    maxReproAbsMs: 15,
  }),
  interaction: Object.freeze({
    maxCv: 0.12,
    maxIqrRatio: 0.12,
    maxReproDeltaPct: 10,
    maxReproAbsMs: 25,
  }),
  memory: Object.freeze({
    maxCv: 0.05,
    maxIqrRatio: 0.05,
    maxReproDeltaPct: 3,
    maxReproAbsBytes: 12 * 1024 * 1024,
  }),
  typing: Object.freeze({
    maxCv: 0.15,
    maxIqrRatio: 0.15,
    maxReproDeltaPct: 10,
    maxReproAbsMs: 3,
  }),
  pan: Object.freeze({
    maxCv: 0.03,
    maxIqrRatio: 0.03,
    maxReproPp: 1.0,
  }),
});

export function round(value, digits = 3) {
  if (value === null || value === undefined || !Number.isFinite(value)) return null;
  const factor = 10 ** digits;
  const rounded = Math.round((value + Number.EPSILON) * factor) / factor;
  return Object.is(rounded, -0) ? 0 : rounded;
}

/** Filters an iterable to finite numeric values. */
export function finiteValues(values) {
  const out = [];
  for (const value of values ?? []) {
    if (typeof value === "number" && Number.isFinite(value)) out.push(value);
  }
  return out;
}

/**
 * Nearest-rank percentile (p in [0, 1]), matching tests/excalidraw/src/typing.mjs.
 * Returns null when `values` is empty.
 */
export function percentileNearestRank(values, p) {
  const clean = finiteValues(values);
  if (clean.length === 0) return null;
  const sorted = [...clean].sort((a, b) => a - b);
  if (p <= 0) return sorted[0];
  if (p >= 1) return sorted[sorted.length - 1];
  const rank = Math.max(1, Math.ceil(p * sorted.length));
  return sorted[rank - 1];
}

/** Linear-interpolated quantile (Hyndman & Fan type 7, p in [0, 1]). */
export function quantileLinear(values, p) {
  const clean = finiteValues(values);
  if (clean.length === 0) return null;
  const sorted = [...clean].sort((a, b) => a - b);
  if (sorted.length === 1) return sorted[0];
  const clamped = Math.min(1, Math.max(0, p));
  const pos = clamped * (sorted.length - 1);
  const lo = Math.floor(pos);
  const hi = Math.ceil(pos);
  if (lo === hi) return sorted[lo];
  const weight = pos - lo;
  return sorted[lo] * (1 - weight) + sorted[hi] * weight;
}

/** Standard median (average of middle two elements for even-length inputs). */
export function median(values) {
  return quantileLinear(values, 0.5);
}

/** Arithmetic mean, or null when empty. */
export function mean(values) {
  const clean = finiteValues(values);
  if (clean.length === 0) return null;
  let sum = 0;
  for (const v of clean) sum += v;
  return sum / clean.length;
}

/** Unbiased sample standard deviation (n - 1 denominator), or 0 when n === 1. */
export function sampleStdDev(values) {
  const clean = finiteValues(values);
  if (clean.length === 0) return null;
  if (clean.length === 1) return 0;
  const avg = mean(clean);
  let sumSq = 0;
  for (const v of clean) {
    const diff = v - avg;
    sumSq += diff * diff;
  }
  return Math.sqrt(sumSq / (clean.length - 1));
}

/** Full distribution summary including dispersion and percentiles. */
export function summarizeDistribution(values, { digits = 3 } = {}) {
  const clean = finiteValues(values);
  const n = clean.length;
  if (n === 0) {
    return {
      n: 0,
      min: null,
      max: null,
      mean: null,
      median: null,
      p25: null,
      p50: null,
      p75: null,
      p90: null,
      p95: null,
      p99: null,
      sd: null,
      iqr: null,
      mad: null,
      cv: null,
      iqrRatio: null,
      madRatio: null,
    };
  }
  const sorted = [...clean].sort((a, b) => a - b);
  const avg = mean(sorted);
  const med = quantileLinear(sorted, 0.5);
  const p25 = quantileLinear(sorted, 0.25);
  const p75 = quantileLinear(sorted, 0.75);
  const p50 = percentileNearestRank(sorted, 0.5);
  const p90 = percentileNearestRank(sorted, 0.9);
  const p95 = percentileNearestRank(sorted, 0.95);
  const p99 = percentileNearestRank(sorted, 0.99);
  const sd = sampleStdDev(sorted);
  const iqr = p75 - p25;
  const absDevs = sorted.map((v) => Math.abs(v - med));
  const mad = quantileLinear(absDevs, 0.5);
  const cv = avg !== 0 ? sd / Math.abs(avg) : null;
  const iqrRatio = med !== 0 ? iqr / Math.abs(med) : null;
  const madRatio = med !== 0 ? (1.4826 * mad) / Math.abs(med) : null;

  return {
    n,
    min: round(sorted[0], digits),
    max: round(sorted[n - 1], digits),
    mean: round(avg, digits),
    median: round(med, digits),
    p25: round(p25, digits),
    p50: round(p50, digits),
    p75: round(p75, digits),
    p90: round(p90, digits),
    p95: round(p95, digits),
    p99: round(p99, digits),
    sd: round(sd, digits),
    iqr: round(iqr, digits),
    mad: round(mad, digits),
    cv: round(cv, 4),
    iqrRatio: round(iqrRatio, 4),
    madRatio: round(madRatio, 4),
  };
}

/** Deterministic Mulberry32 PRNG for reproducible bootstrap confidence intervals. */
export function mulberry32(seed = DEFAULT_BOOTSTRAP_SEED) {
  let state = seed >>> 0;
  return () => {
    state = (state + 0x6d2b79f5) >>> 0;
    let t = Math.imul(state ^ (state >>> 15), 1 | state);
    t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

/**
 * Paired comparison between baseline and candidate samples.
 * Each pair index i compares baselineValues[i] against candidateValues[i].
 * Computes absolute and percentage deltas, paired differences, and deterministic
 * paired bootstrap 95% confidence intervals.
 */
export function comparePaired(
  baselineValues,
  candidateValues,
  {
    seed = DEFAULT_BOOTSTRAP_SEED,
    resamples = DEFAULT_BOOTSTRAP_RESAMPLES,
    digits = 3,
    higherIsBetter = false,
  } = {},
) {
  const pairLimit = Math.max(baselineValues?.length ?? 0, candidateValues?.length ?? 0);
  const validBase = [];
  const validCand = [];
  let droppedPairs = 0;

  for (let i = 0; i < pairLimit; i += 1) {
    const b = baselineValues?.[i];
    const c = candidateValues?.[i];
    if (typeof b === "number" && Number.isFinite(b) && typeof c === "number" && Number.isFinite(c)) {
      validBase.push(b);
      validCand.push(c);
    } else {
      droppedPairs += 1;
    }
  }

  const pairs = validBase.length;
  const baseline = summarizeDistribution(validBase, { digits });
  const candidate = summarizeDistribution(validCand, { digits });

  if (pairs === 0) {
    return {
      pairs: 0,
      droppedPairs,
      higherIsBetter,
      baseline,
      candidate,
      medianDiff: null,
      medianDeltaPct: null,
      medianDiffPp: null,
      meanDiff: null,
      meanDeltaPct: null,
      pairedDiff: summarizeDistribution([], { digits }),
      pairedDeltaPct: summarizeDistribution([], { digits: 2 }),
      ci95MedianDiff: null,
      ci95MedianDeltaPct: null,
      ci95PairedDeltaPct: null,
      improvedPairs: 0,
      regressedPairs: 0,
      tiedPairs: 0,
      signConsistency: null,
      bootstrapSeed: seed,
      bootstrapResamples: 0,
    };
  }

  const baseMedRaw = median(validBase);
  const candMedRaw = median(validCand);
  const baseMeanRaw = mean(validBase);
  const candMeanRaw = mean(validCand);

  const medianDiffRaw = candMedRaw - baseMedRaw;
  const medianDeltaPctRaw = baseMedRaw !== 0 ? (medianDiffRaw / baseMedRaw) * 100 : null;
  const medianDiffPpRaw = medianDiffRaw * 100;
  const meanDiffRaw = candMeanRaw - baseMeanRaw;
  const meanDeltaPctRaw = baseMeanRaw !== 0 ? (meanDiffRaw / baseMeanRaw) * 100 : null;

  const pairedDiffs = [];
  const pairedDeltaPcts = [];
  let improvedPairs = 0;
  let regressedPairs = 0;
  let tiedPairs = 0;

  for (let i = 0; i < pairs; i += 1) {
    const diff = validCand[i] - validBase[i];
    pairedDiffs.push(diff);
    if (validBase[i] !== 0) {
      pairedDeltaPcts.push((diff / validBase[i]) * 100);
    }
    if (diff === 0) {
      tiedPairs += 1;
    } else if ((higherIsBetter && diff > 0) || (!higherIsBetter && diff < 0)) {
      improvedPairs += 1;
    } else {
      regressedPairs += 1;
    }
  }

  let ci95MedianDiff = null;
  let ci95MedianDeltaPct = null;
  let ci95PairedDeltaPct = null;

  if (pairs >= MIN_CONFIDENCE_PAIRS && Number.isSafeInteger(resamples) && resamples > 0) {
    const rng = mulberry32(seed);
    const bootMedianDiffs = [];
    const bootMedianDeltaPcts = [];
    const bootPairedDeltaPcts = [];

    for (let r = 0; r < resamples; r += 1) {
      const sampleBase = new Array(pairs);
      const sampleCand = new Array(pairs);
      const samplePct = [];
      for (let i = 0; i < pairs; i += 1) {
        const idx = Math.floor(rng() * pairs);
        const b = validBase[idx];
        const c = validCand[idx];
        sampleBase[i] = b;
        sampleCand[i] = c;
        if (b !== 0) samplePct.push(((c - b) / b) * 100);
      }
      const bm = median(sampleBase);
      const cm = median(sampleCand);
      bootMedianDiffs.push(cm - bm);
      if (bm !== 0) {
        bootMedianDeltaPcts.push(((cm - bm) / bm) * 100);
      }
      if (samplePct.length > 0) {
        bootPairedDeltaPcts.push(median(samplePct));
      }
    }

    ci95MedianDiff = [
      quantileLinear(bootMedianDiffs, 0.025),
      quantileLinear(bootMedianDiffs, 0.975),
    ];
    if (bootMedianDeltaPcts.length === resamples) {
      ci95MedianDeltaPct = [
        quantileLinear(bootMedianDeltaPcts, 0.025),
        quantileLinear(bootMedianDeltaPcts, 0.975),
      ];
    }
    if (pairedDeltaPcts.length === pairs && bootPairedDeltaPcts.length === resamples) {
      ci95PairedDeltaPct = [
        round(quantileLinear(bootPairedDeltaPcts, 0.025), 2),
        round(quantileLinear(bootPairedDeltaPcts, 0.975), 2),
      ];
    }
  }

  return {
    pairs,
    droppedPairs,
    higherIsBetter,
    baseline,
    candidate,
    medianDiff: round(medianDiffRaw, digits),
    medianDeltaPct: medianDeltaPctRaw,
    medianDiffPp: round(medianDiffPpRaw, 10),
    meanDiff: round(meanDiffRaw, digits),
    meanDeltaPct: round(meanDeltaPctRaw, 2),
    pairedDiff: summarizeDistribution(pairedDiffs, { digits }),
    pairedDeltaPct: summarizeDistribution(pairedDeltaPcts, { digits: 2 }),
    ci95MedianDiff,
    ci95MedianDeltaPct,
    ci95PairedDeltaPct,
    improvedPairs,
    regressedPairs,
    tiedPairs,
    signConsistency: round(Math.max(improvedPairs, regressedPairs) / pairs, 3),
    bootstrapSeed: seed,
    bootstrapResamples: ci95MedianDiff ? resamples : 0,
  };
}

/**
 * Classifies sample dispersion against documented noise ceilings.
 * Returns { status: "quiet" | "noisy" | "insufficient", cv, iqrRatio, madRatio, reasons }.
 */
export function evaluateNoise(distribution, kind = "startup", overrides = {}) {
  const thresholds = {
    ...(DEFAULT_NOISE_THRESHOLDS[kind] ?? DEFAULT_NOISE_THRESHOLDS.startup),
    ...overrides,
  };
  if (!distribution || distribution.n < 3) {
    return {
      status: "insufficient",
      kind,
      n: distribution?.n ?? 0,
      cv: distribution?.cv ?? null,
      iqrRatio: distribution?.iqrRatio ?? null,
      madRatio: distribution?.madRatio ?? null,
      thresholds,
      reasons: [`need at least 3 valid samples to estimate dispersion (got ${distribution?.n ?? 0})`],
    };
  }

  const reasons = [];
  if (typeof distribution.cv === "number" && distribution.cv > thresholds.maxCv) {
    reasons.push(
      `coefficient of variation ${(distribution.cv * 100).toFixed(1)}% exceeds ${(thresholds.maxCv * 100).toFixed(1)}% limit`,
    );
  }
  if (typeof distribution.iqrRatio === "number" && distribution.iqrRatio > thresholds.maxIqrRatio) {
    reasons.push(
      `IQR/median ${(distribution.iqrRatio * 100).toFixed(1)}% exceeds ${(thresholds.maxIqrRatio * 100).toFixed(1)}% limit`,
    );
  }
  return {
    status: reasons.length === 0 ? "quiet" : "noisy",
    kind,
    n: distribution.n,
    cv: distribution.cv,
    iqrRatio: distribution.iqrRatio,
    madRatio: distribution.madRatio,
    thresholds,
    reasons,
  };
}

/**
 * Size reduction percentage as defined in oxreact-aot.md:
 *   100 * (baselineBytes - candidateBytes) / baselineBytes
 */
export function relativeReductionPct(baselineBytes, candidateBytes) {
  if (
    typeof baselineBytes !== "number" ||
    typeof candidateBytes !== "number" ||
    !Number.isFinite(baselineBytes) ||
    !Number.isFinite(candidateBytes) ||
    baselineBytes <= 0
  ) {
    return null;
  }
  return round(((baselineBytes - candidateBytes) / baselineBytes) * 100, 2);
}

/**
 * Generates an interleaved execution schedule for `pairs` baseline/candidate pairs.
 * - "ab-ba": alternates [baseline, candidate] on odd pairs and [candidate, baseline] on even pairs
 *   to counterbalance monotonic thermal or host-load drift.
 * - "ab": always runs baseline then candidate.
 */
export function buildInterleavedSchedule(pairs, order = "ab-ba") {
  if (!Number.isInteger(pairs) || pairs < 0) {
    throw new Error(`pairs must be a non-negative integer (got ${pairs})`);
  }
  if (order !== "ab-ba" && order !== "ab") {
    throw new Error(`unsupported interleaving order "${order}" (expected "ab-ba" or "ab")`);
  }
  const schedule = [];
  for (let pair = 1; pair <= pairs; pair += 1) {
    const roles = order === "ab-ba" && pair % 2 === 0
      ? ["candidate", "baseline"]
      : ["baseline", "candidate"];
    for (let slot = 0; slot < roles.length; slot += 1) {
      schedule.push({
        pair,
        slot: slot + 1,
        orderInPair: roles,
        role: roles[slot],
      });
    }
  }
  return schedule;
}

/**
 * Compares two M0 baseline runs to verify the M0 exit criterion:
 * "A second run can reproduce the baseline within a documented noise range."
 */
export function evaluateReproducibility(
  firstMetrics,
  secondMetrics,
  { envComparison = null, thresholds = DEFAULT_NOISE_THRESHOLDS } = {},
) {
  const checks = [];
  const reasons = [];

  if (envComparison && !envComparison.matched) {
    const hardDiffs = (envComparison.differences ?? []).filter((d) => d.severity === "error");
    if (hardDiffs.length > 0) {
      reasons.push(
        `environment pin mismatch across M0 runs: ${hardDiffs.map((d) => d.field).join(", ")}`,
      );
    }
  }

  const compareScalar = ({ id, first, second, maxPct, maxAbs, unit }) => {
    if (typeof first !== "number" || typeof second !== "number" || !Number.isFinite(first) || !Number.isFinite(second)) {
      checks.push({ id, status: "missing-evidence", first: first ?? null, second: second ?? null, unit });
      return;
    }
    const diff = second - first;
    const absDiff = Math.abs(diff);
    const baseRef = Math.max(Math.abs(first), Math.abs(second));
    const relPct = baseRef > 0 ? (absDiff / baseRef) * 100 : 0;
    const allowedAbs = Math.max(maxAbs ?? 0, baseRef * ((maxPct ?? 0) / 100));
    const passed = absDiff <= allowedAbs;
    checks.push({
      id,
      status: passed ? "pass" : "drifted",
      first: round(first, 3),
      second: round(second, 3),
      diff: round(diff, 3),
      relDiffPct: round(relPct, 2),
      allowedAbs: round(allowedAbs, 3),
      maxPct: maxPct ?? null,
      maxAbs: maxAbs ?? null,
      unit,
    });
    if (!passed) {
      reasons.push(
        `${id} drifted by ${round(absDiff, 3)} ${unit} (${round(relPct, 2)}%), exceeding noise bound ${round(allowedAbs, 3)} ${unit}`,
      );
    }
  };

  for (const [suffix, label] of [["Cold", "cold"], ["Warm", "warm"]]) {
    for (const [metric, id, kind] of [
      [`startup${suffix}MedianMs`, `startup-${label}.firstPresentedFrameMs`, "startup"],
      [`interaction${suffix}MedianMs`, `interaction-${label}.firstWorkingInteractionMs`, "interaction"],
      [`memory${suffix}MedianPeakBytes`, `memory-${label}.peakProcessTreeRssBytes`, "memory"],
    ]) {
      compareScalar({
        id,
        first: firstMetrics?.[metric],
        second: secondMetrics?.[metric],
        maxPct: thresholds[kind].maxReproDeltaPct,
        maxAbs: thresholds[kind].maxReproAbsMs ?? thresholds[kind].maxReproAbsBytes,
        unit: kind === "memory" ? "bytes" : "ms",
      });
    }
  }
  compareScalar({
    id: "typing.excalidraw.p95Ms",
    first: firstMetrics?.typingExcalidrawP95Ms,
    second: secondMetrics?.typingExcalidrawP95Ms,
    maxPct: thresholds.typing.maxReproDeltaPct,
    maxAbs: thresholds.typing.maxReproAbsMs,
    unit: "ms",
  });
  compareScalar({
    id: "pan.onTimeRatio",
    first: firstMetrics?.panMedianOnTimeRatio,
    second: secondMetrics?.panMedianOnTimeRatio,
    maxPct: 0,
    maxAbs: (thresholds.pan.maxReproPp ?? 1.0) / 100,
    unit: "ratio",
  });

  const measuredChecks = checks.filter((c) => c.status !== "missing-evidence");
  const envFailed = Boolean(
    envComparison && !envComparison.matched && (envComparison.differences ?? []).some((d) => d.severity === "error"),
  );
  const drifted = checks.some((c) => c.status === "drifted");

  let status = "reproducible";
  if (envFailed) status = "env-mismatch";
  else if (drifted) status = "drifted";
  else if (measuredChecks.length === 0) status = "missing-evidence";
  else if (measuredChecks.length < checks.length) status = "partial-reproducible";

  return {
    passed: status === "reproducible",
    status,
    measuredCount: measuredChecks.length,
    totalCount: checks.length,
    envComparison,
    checks,
    reasons,
  };
}
