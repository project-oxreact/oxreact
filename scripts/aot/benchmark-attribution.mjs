// SPDX-License-Identifier: MIT
// Descriptive diagnostics only. Preserve each workload's sampling window
// and the distinction between checkpoint readings and process high water.

import { MIN_CONFIDENCE_PAIRS, median, round, summarizeDistribution } from "./benchmark-stats.mjs";

export function summarizePeaks(valid) {
  const sampled = valid.filter((s) => Number.isFinite(s.sampledPeakTreeRssBytes)
    && Number.isFinite(s.peakProcessTreeRssBytes));
  const corrected = sampled.filter((s) => s.peakProcessTreeRssBytes > s.sampledPeakTreeRssBytes);
  const phases = new Set(valid.flatMap((s) => Array.isArray(s.phases) ? s.phases.map((p) => p.id) : []));
  return {
    samples: sampled.length,
    correctedRuns: corrected.length,
    maxCorrectionBytes: corrected.reduce((max, s) =>
      Math.max(max, s.peakProcessTreeRssBytes - s.sampledPeakTreeRssBytes), sampled.length ? 0 : null),
    sampledTreeMedianBytes: median(sampled.map((s) => s.sampledPeakTreeRssBytes)),
    rootHwmMedianBytes: median(valid.map((s) => s.rootVmHwmBytes ?? s.rootPeakWorkingSetBytes)),
    ...(sampled[0]?.residency ? { collector: sampled[0].residency.collector } : {}),
    childPeakMedianBytes: median(valid.map((s) => s.maxChildRssBytes)),
    checkpointTreeMedianBytes: Object.fromEntries([...phases].map((id) => [id,
      median(valid.map((s) => s.phases?.find((p) => p.id === id)?.processTreeRssBytes)),
    ])),
    gpuAllocatedMedianBytes: median(valid.map((s) => s.sampledMaxBytes?.gpu?.allocatedBytes)),
    gpuReservedMedianBytes: median(valid.map((s) => s.sampledMaxBytes?.gpu?.reservedBytes)),
  };
}

function mib(bytes) {
  return Number.isFinite(bytes) ? round(bytes / 1048576, 2) : "n/a";
}

function dispersion(dist) {
  return `n=${dist.n}, CV=${dist.cv ?? "n/a"}, IQR/median=${dist.iqrRatio ?? "n/a"}`;
}

export function workloadDetails(key, wl) {
  const lines = [];
  for (const role of ["baseline", "candidate"]) {
    const side = wl[role];
    if (!side) continue;
    const peaks = side.peakSources;
    if (peaks?.samples) {
      const hwm = peaks.collector === "cim-working-set-bytes" ? "PeakWorkingSet64" : "VmHWM";
      const sampledOnly = peaks.collector === "ps-rss-kib";
      const highWater = sampledOnly ? "" : `root ${hwm} ${mib(peaks.rootHwmMedianBytes)}, `;
      const attribution = sampledOnly
        ? "macOS ps RSS, sampled peak only (no kernel RSS high-water counter)."
        : `Root ${hwm} plus peak child RSS raised ${peaks.correctedRuns}/${peaks.samples} peaks by up to ${mib(peaks.maxCorrectionBytes)} MiB.`;
      lines.push(`  - ${role} RSS medians (MiB) — sampled tree peak ${mib(peaks.sampledTreeMedianBytes)}, ${highWater}child peak ${mib(peaks.childPeakMedianBytes)}. ${attribution}`);
      const checkpoints = Object.entries(peaks.checkpointTreeMedianBytes);
      if (checkpoints.length) {
        lines.push(`  - ${role} checkpoint tree RSS medians (MiB) — ${checkpoints.map(([id, bytes]) => id + " " + mib(bytes)).join(", ")}. `
          + `GPU checkpoint maxima, median allocated ${mib(peaks.gpuAllocatedMedianBytes)} MiB, reserved ${mib(peaks.gpuReservedMedianBytes)} MiB.`);
      }
    }
    const stages = Object.entries(side.phaseMediansMs ?? {}).filter(([, ms]) => Number.isFinite(ms));
    if (stages.length) {
      const largest = stages.sort((a, b) => b[1] - a[1]).slice(0, 5);
      lines.push(`  - ${role} largest startup stage medians (ms, may overlap) — ${largest.map(([name, ms]) => name + " " + ms).join(", ")}`);
    }
    for (const sample of side.startupExtremes ?? []) {
      const changes = stages.filter(([name]) => Number.isFinite(sample.phases?.[name]))
        .map(([name, ms]) => [name, round(sample.phases[name] - ms)])
        .sort((a, b) => Math.abs(b[1]) - Math.abs(a[1])).slice(0, 2);
      if (changes.length) {
        lines.push(`  - ${role} pair ${sample.pair}, slot ${sample.slot} presented in ${sample.firstPresentedFrameMs} ms. Largest deviations from stage medians (ms) — `
          + changes.map(([name, change]) => name + " " + (change > 0 ? "+" : "") + change).join(", "));
      }
    }
    if (side.mountReadyMs?.n) {
      lines.push(`  - ${role} mount ready median ${side.mountReadyMs.median} ms, mount to verified interaction median ${side.afterMountMs?.median ?? "n/a"} ms`);
    }
    if (side.worstPan) {
      const p = side.worstPan;
      lines.push(`  - ${role} worst pan pair ${p.pair}, slot ${p.slot} — ${p.misses} misses, p95 tick to commit ${p.tickToCommitMs ?? "n/a"} ms, latch and encode ${p.latchAndEncodeMs ?? "n/a"} ms, ${p.uploadBytes ?? "n/a"} B per frame at p95`);
    }
    for (const [target, t] of Object.entries(side.targets ?? {})) {
      if (!t.perRunP95Ms) continue;
      const stats = summarizeDistribution(t.perRunP95Ms);
      const stages = t.stageP95MediansMs;
      lines.push(`  - ${role} ${target} run p95 latency ${stats.min}–${stats.max} ms (${dispersion(stats)}), pooled key dispersion (${t.distribution ? dispersion(t.distribution) : "n/a"})`);
      if (stages) lines.push(`  - ${role} ${target} stage p95 medians (ms) — queue ${stages.queue}, commit ${stages.commit}, present ${stages.present}`);
    }
  }
  const comp = wl.paired?.firstPresentedFrameMs ?? wl.paired?.firstWorkingInteractionMs
    ?? wl.paired?.peakProcessTreeRssBytes ?? wl.paired?.deadlineRatio ?? wl.paired?.targets?.excalidraw?.p95Ms;
  if (comp?.pairs && comp.baseline && comp.candidate) {
    const pan = key === "pan";
    const unit = pan ? " pp" : "%";
    const observed = pan ? comp.pairedDiff : comp.pairedDeltaPct;
    const interval = pan ? comp.ci95MedianDiff : comp.ci95MedianDeltaPct;
    const format = (x) => round(x * (pan ? 100 : 1), 3);
    const bounds = comp.pairs >= MIN_CONFIDENCE_PAIRS && interval
      ? `approximate 95% paired bootstrap interval for the change in medians [${interval.map(format).join(", ")}]${unit}`
      : `interval unavailable (minimum ${MIN_CONFIDENCE_PAIRS} independent pairs)`;
    lines.push(`  - Run dispersion — baseline ${dispersion(comp.baseline)}, candidate ${dispersion(comp.candidate)}`);
    if (observed?.n) lines.push(`  - Observed pair changes [${format(observed.min)}, ${format(observed.max)}]${unit}, ${bounds}`);
  }
  return lines;
}
