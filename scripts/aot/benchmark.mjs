#!/usr/bin/env node
// SPDX-License-Identifier: MIT
// M0 and A-F paired benchmark harness CLI for OxReact's V8-free runtime track.
// See target/aot/benchmark-api.md and oxreact-aot.md (M0, Validation, Release).

import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { REPO_ROOT, collectEnvironmentPin, compareEnvironmentPins, readCpuWeight } from "./benchmark-env.mjs";
import { evaluateGates } from "./benchmark-gates.mjs";
import { DEFAULT_BOOTSTRAP_SEED, evaluateReproducibility } from "./benchmark-stats.mjs";
import { VARIANTS, inspectArtifact, normalizeVariantId, verifyPair } from "./benchmark-variants.mjs";
import {
  measureBuildMetrics,
  runInterleavedFirstInteraction,
  runInterleavedMemory,
  runInterleavedPan,
  runInterleavedStartup,
  runInterleavedTyping,
} from "./benchmark-workloads.mjs";

export const SCHEMA_VERSION = 1;

const ALL_WORKLOADS = Object.freeze([
  "startup-cold",
  "startup-warm",
  "interaction-cold",
  "interaction-warm",
  "memory-warm",
  "memory-cold",
  "pan",
  "typing",
]);

function usageText() {
  return `Usage: node scripts/aot/benchmark.mjs [run|verify|evaluate|reproduce] [options]

Commands:
  run        Run M0 single-variant baseline or A-F interleaved paired benchmark (default)
  verify     Inspect binaries, .oxpak manifests, --aot-descriptor, and environment pin
  evaluate   Evaluate M0/A-F/M8 gates on an existing --report JSON
  reproduce  Compare two M0 baseline reports (--first, --second) against noise bounds

Key options:
  --baseline <path>            Baseline executable or .app bundle
  --baseline-variant <A..F>    Baseline variant ID (default: A)
  --baseline-runtime <path>    Optional separate baseline runtime binary
  --baseline-pack <path>       Optional external .oxpak for baseline
  --baseline-report <path>     Optional build-report.json for baseline
  --baseline-helpers <csv>     Extra runtime helpers included in baseline size
  --baseline-build-cmd <json>  JSON argv array to time & measure build peak RSS
  --baseline-cache-dir <path>  Compiler/runtime cache directory to size
  --candidate <path>           Candidate executable or .app bundle (enables paired mode)
  --candidate-variant <A..F>   Candidate variant ID (default: B)
  --candidate-runtime <path>   Optional separate candidate runtime binary
  --candidate-pack <path>      Optional external .oxpak for candidate
  --candidate-report <path>    Optional build-report.json for candidate
  --candidate-helpers <csv>    Extra runtime helpers included in candidate size
  --candidate-build-cmd <json> JSON argv array to time & measure candidate build
  --candidate-cache-dir <path> Compiler/runtime cache directory to size
  --workloads <csv>            startup-cold,startup-warm,interaction-cold,interaction-warm,memory-warm,memory-cold,pan,typing,all
  --pairs <N>                  Default interleaved pair count (default: 10)
  --startup-pairs <N>          Override startup cold/warm pair count
  --interaction-pairs <N>      Override first-working-interaction pair count (default: 5)
  --memory-pairs <N>           Override memory warm/cold pair count
  --pan-runs <N>               Override pan run/pair count (default: 3)
  --typing-runs <N>            Override typing run/pair count (default: 3)
  --order <ab-ba|ab>           Interleaving order (default: ab-ba)
  --adapter <hardware|software|auto>
  --lavapipe                   Headless Mesa Lavapipe software Vulkan mode
  --headless                   Headless mode (where supported)
  --pan-hz <N>                 Nested Hyprland refresh rate for pan (default: 180)
  --typing-hz <N>              Nested Hyprland refresh rate for typing (default: 60)
  --app-dist <path>            App dist dir hashed in environment pin
  --ledger <path>              Optional size ledger JSON from scripts/aot/ledger*.mjs
  --traces <path>              Optional acceptance traces JSON from scripts/aot/traces.mjs
  --out <dir>                  Output directory (default: target/aot/benchmark/<timestamp>)
  --allow-identical-binaries   Allow A/A identical binary SHA-256 calibration
  --allow-non-dist             Allow debug/unstripped binaries (still flagged in gates)
  --allow-low-cpu-weight       Allow Linux runs outside CPUWeight=10000 scope
  --systemd-scope              Re-exec inside systemd-run --user --scope -p CPUWeight=10000
  --timeout-ms <N>             Per-invocation timeout override
  --seed <N>                   Bootstrap RNG seed (default: ${DEFAULT_BOOTSTRAP_SEED})
  --help                       Show this help
`;
}

export function parseCliArgs(argv) {
  const args = [...argv];
  let command = "run";
  if (args[0] && !args[0].startsWith("-")) {
    command = args.shift();
  }
  const opts = {
    command,
    help: false,
    baseline: null,
    baselineVariant: "A",
    baselineRuntime: null,
    baselinePack: null,
    baselineReport: null,
    baselineHelpers: [],
    baselineBuildCmd: null,
    baselineCacheDir: null,
    candidate: null,
    candidateVariant: "B",
    candidateRuntime: null,
    candidatePack: null,
    candidateReport: null,
    candidateHelpers: [],
    candidateBuildCmd: null,
    candidateCacheDir: null,
    workloads: [...ALL_WORKLOADS],
    pairs: 10,
    startupPairs: null,
    interactionPairs: 5,
    memoryPairs: null,
    panRuns: 3,
    typingRuns: 3,
    order: "ab-ba",
    adapter: "hardware",
    lavapipe: false,
    headless: false,
    panHz: 180,
    typingHz: 60,
    appDist: path.join(REPO_ROOT, "vendor/excalidraw/excalidraw-app/build"),
    ledger: null,
    traces: null,
    report: null,
    first: null,
    second: null,
    out: null,
    allowIdenticalBinaries: false,
    allowNonDist: false,
    allowLowCpuWeight: false,
    systemdScope: false,
    timeoutMs: null,
    seed: DEFAULT_BOOTSTRAP_SEED,
    memorySamples: true,
    skipSlowEnvProbes: false,
  };

  const nextVal = (flag) => {
    if (args.length === 0) throw new Error(`missing value for ${flag}`);
    return args.shift();
  };
  const nextInt = (flag) => {
    const raw = nextVal(flag);
    const n = Number(raw);
    if (!Number.isInteger(n) || n <= 0) throw new Error(`${flag} expects a positive integer (got ${raw})`);
    return n;
  };
  const nextCsv = (flag) =>
    nextVal(flag)
      .split(",")
      .map((s) => s.trim())
      .filter(Boolean);

  while (args.length > 0) {
    const flag = args.shift();
    switch (flag) {
      case "--help":
      case "-h":
        opts.help = true;
        break;
      case "--baseline":
        opts.baseline = nextVal(flag);
        break;
      case "--baseline-variant":
        opts.baselineVariant = normalizeVariantId(nextVal(flag));
        break;
      case "--baseline-runtime":
        opts.baselineRuntime = nextVal(flag);
        break;
      case "--baseline-pack":
        opts.baselinePack = nextVal(flag);
        break;
      case "--baseline-report":
        opts.baselineReport = nextVal(flag);
        break;
      case "--baseline-helpers":
        opts.baselineHelpers = nextCsv(flag);
        break;
      case "--baseline-build-cmd":
        opts.baselineBuildCmd = JSON.parse(nextVal(flag));
        break;
      case "--baseline-cache-dir":
        opts.baselineCacheDir = nextVal(flag);
        break;
      case "--candidate":
        opts.candidate = nextVal(flag);
        break;
      case "--candidate-variant":
        opts.candidateVariant = normalizeVariantId(nextVal(flag));
        break;
      case "--candidate-runtime":
        opts.candidateRuntime = nextVal(flag);
        break;
      case "--candidate-pack":
        opts.candidatePack = nextVal(flag);
        break;
      case "--candidate-report":
        opts.candidateReport = nextVal(flag);
        break;
      case "--candidate-helpers":
        opts.candidateHelpers = nextCsv(flag);
        break;
      case "--candidate-build-cmd":
        opts.candidateBuildCmd = JSON.parse(nextVal(flag));
        break;
      case "--candidate-cache-dir":
        opts.candidateCacheDir = nextVal(flag);
        break;
      case "--workloads": {
        const list = nextCsv(flag);
        opts.workloads = list.includes("all") ? [...ALL_WORKLOADS] : list;
        for (const w of opts.workloads) {
          if (!ALL_WORKLOADS.includes(w)) {
            throw new Error(`unknown workload "${w}"; expected subset of ${ALL_WORKLOADS.join(", ")}`);
          }
        }
        break;
      }
      case "--pairs":
        opts.pairs = nextInt(flag);
        break;
      case "--startup-pairs":
        opts.startupPairs = nextInt(flag);
        break;
      case "--interaction-pairs":
        opts.interactionPairs = nextInt(flag);
        break;
      case "--memory-pairs":
        opts.memoryPairs = nextInt(flag);
        break;
      case "--pan-runs":
        opts.panRuns = nextInt(flag);
        break;
      case "--typing-runs":
        opts.typingRuns = nextInt(flag);
        break;
      case "--order": {
        const val = nextVal(flag);
        if (val !== "ab-ba" && val !== "ab") throw new Error(`--order must be "ab-ba" or "ab"`);
        opts.order = val;
        break;
      }
      case "--adapter":
        opts.adapter = nextVal(flag);
        break;
      case "--lavapipe":
        opts.lavapipe = true;
        opts.adapter = "software";
        break;
      case "--headless":
        opts.headless = true;
        break;
      case "--pan-hz":
        opts.panHz = nextInt(flag);
        break;
      case "--typing-hz":
        opts.typingHz = nextInt(flag);
        break;
      case "--app-dist":
        opts.appDist = nextVal(flag);
        break;
      case "--ledger":
        opts.ledger = nextVal(flag);
        break;
      case "--traces":
        opts.traces = nextVal(flag);
        break;
      case "--report":
        opts.report = nextVal(flag);
        break;
      case "--first":
        opts.first = nextVal(flag);
        break;
      case "--second":
        opts.second = nextVal(flag);
        break;
      case "--out":
        opts.out = nextVal(flag);
        break;
      case "--allow-identical-binaries":
        opts.allowIdenticalBinaries = true;
        break;
      case "--allow-non-dist":
        opts.allowNonDist = true;
        break;
      case "--allow-low-cpu-weight":
        opts.allowLowCpuWeight = true;
        break;
      case "--systemd-scope":
        opts.systemdScope = true;
        break;
      case "--no-memory-samples":
        opts.memorySamples = false;
        break;
      case "--skip-slow-env-probes":
        opts.skipSlowEnvProbes = true;
        break;
      case "--timeout-ms":
        opts.timeoutMs = nextInt(flag);
        break;
      case "--seed":
        opts.seed = nextInt(flag);
        break;
      default:
        throw new Error(`unknown option: ${flag}`);
    }
  }
  return opts;
}

/** Prevents accidentally overwriting pinned tracked reports under tests/results/. */
export function assertSafeOutputDir(outDir) {
  const resolved = path.resolve(outDir);
  const pinnedResults = path.resolve(REPO_ROOT, "tests/results");
  if (resolved === pinnedResults || resolved.startsWith(`${pinnedResults}${path.sep}`)) {
    throw new Error(`refusing to write benchmark outputs into pinned reports directory ${pinnedResults}`);
  }
  return resolved;
}

function loadOptionalJson(filePath, label) {
  if (!filePath) return null;
  const resolved = path.resolve(filePath);
  if (!fs.existsSync(resolved)) {
    throw new Error(`${label} file not found: ${resolved}`);
  }
  return JSON.parse(fs.readFileSync(resolved, "utf8"));
}

/** Extracts comparable scalar medians from a report for M0 reproducibility checks. */
export function extractReproMetrics(report) {
  const role = report?.mode === "paired" ? "candidate" : "baseline";
  const wl = report?.workloads ?? {};
  return {
    startupColdMedianMs: wl.startupCold?.[role]?.firstPresentedFrameMs?.median ?? null,
    startupWarmMedianMs: wl.startupWarm?.[role]?.firstPresentedFrameMs?.median ?? null,
    memoryWarmMedianPeakBytes: wl.memoryWarm?.[role]?.peakProcessTreeRssBytes?.median ?? null,
    typingExcalidrawP95Ms: wl.typing?.[role]?.targets?.excalidraw?.p95Ms ?? null,
    panMedianOnTimeRatio: wl.pan?.[role]?.medianDeadlineRatio ?? null,
  };
}

/** Renders a concise human-readable Markdown summary alongside report.json. */
export function formatSummaryMarkdown(report) {
  const lines = [];
  const modeLabel =
    report.mode === "paired"
      ? `Paired (${report.artifacts.baseline.variant} -> ${report.artifacts.candidate.variant})`
      : `M0 Baseline (${report.artifacts.baseline.variant})`;
  lines.push(`# OxReact AOT Benchmark Summary — ${modeLabel}`);
  lines.push("");
  lines.push(`- **Generated**: ${report.generatedAt}`);
  lines.push(`- **Verdict**: \`${report.gates.verdict}\` (promotion allowed: \`${report.gates.promotionAllowed}\`)`);
  lines.push(
    `- **Environment**: ${report.environment.host.platform}/${report.environment.host.arch}, ` +
      `adapter=\`${report.environment.display.adapter}\`, headless=\`${report.environment.display.headless}\`, ` +
      `cpuWeight=\`${report.environment.host.cpuWeight}\`, git=\`${report.environment.git.head?.slice(0, 10) ?? "n/a"}\``,
  );
  lines.push("");
  lines.push("## Artifacts");
  for (const role of report.mode === "paired" ? ["baseline", "candidate"] : ["baseline"]) {
    const a = report.artifacts[role];
    lines.push(
      `- **${role} (${a.variant})**: \`${a.resolvedPath}\` | engine=\`${a.engineId}\` (${a.engineSource}) | ` +
        `sha256=\`${a.sha256?.slice(0, 12) ?? "n/a"}\` | whole=${a.wholeBytes ?? "n/a"} B | ` +
        `runtime=${a.runtimeBytes ?? "n/a"} B | verified=\`${a.verification.passed}\``,
    );
  }
  lines.push("");
  lines.push("## Size");
  const sz = report.gates.size;
  lines.push(`- Packed < 150 MiB: \`${sz.packedUnder150MiB}\` (${(sz.candidate ?? sz.baseline).wholeMiB ?? "n/a"} MiB)`);
  if (report.mode === "paired") {
    lines.push(
      `- Stripped runtime reduction: \`${sz.runtimeReductionPct ?? "n/a"}%\` (50% objective met: \`${sz.met50PctRuntimeObjective}\`)`,
    );
    lines.push(
      `- Whole executable delta: \`${sz.wholeDeltaBytes ?? "n/a"} B\` (smaller: \`${sz.wholeSmaller}\`, moved bytes: \`${sz.movedBytesDetected}\`)`,
    );
  }
  lines.push("");
  lines.push("## Workloads");
  for (const [key, wl] of Object.entries(report.workloads)) {
    if (!wl) continue;
    lines.push(`- **${key}**: status=\`${wl.status}\``);
    if (wl.baseline?.firstPresentedFrameMs) {
      lines.push(
        `  - baseline median: ${wl.baseline.firstPresentedFrameMs.median} ms (p95 ${wl.baseline.firstPresentedFrameMs.p95} ms, n=${wl.baseline.firstPresentedFrameMs.n}, cv=${wl.baseline.firstPresentedFrameMs.cv})`,
      );
    }
    if (wl.candidate?.firstPresentedFrameMs) {
      lines.push(
        `  - candidate median: ${wl.candidate.firstPresentedFrameMs.median} ms (p95 ${wl.candidate.firstPresentedFrameMs.p95} ms, n=${wl.candidate.firstPresentedFrameMs.n}, delta=${wl.paired?.firstPresentedFrameMs?.medianDeltaPct ?? "n/a"}%)`,
      );
    }
    if (wl.baseline?.firstWorkingInteractionMs?.n > 0) {
      lines.push(
        `  - baseline first working interaction median: ${wl.baseline.firstWorkingInteractionMs.median} ms (p95 ${wl.baseline.firstWorkingInteractionMs.p95} ms, n=${wl.baseline.firstWorkingInteractionMs.n})`,
      );
    }
    if (wl.candidate?.firstWorkingInteractionMs?.n > 0) {
      lines.push(
        `  - candidate first working interaction median: ${wl.candidate.firstWorkingInteractionMs.median} ms (p95 ${wl.candidate.firstWorkingInteractionMs.p95} ms, n=${wl.candidate.firstWorkingInteractionMs.n}, delta=${wl.paired?.firstWorkingInteractionMs?.medianDeltaPct ?? "n/a"}%)`,
      );
    }
    if (wl.baseline?.peakProcessTreeRssBytes?.n > 0) {
      const mibVal =
        wl.baseline.peakProcessTreeRssMiB ??
        (typeof wl.baseline.peakProcessTreeRssBytes.median === "number"
          ? (wl.baseline.peakProcessTreeRssBytes.median / (1024 * 1024)).toFixed(1)
          : "n/a");
      lines.push(
        `  - baseline peak tree RSS median: ${mibVal} MiB (n=${wl.baseline.peakProcessTreeRssBytes.n})`,
      );
    }
    if (wl.candidate?.peakProcessTreeRssBytes?.n > 0) {
      const mibVal =
        wl.candidate.peakProcessTreeRssMiB ??
        (typeof wl.candidate.peakProcessTreeRssBytes.median === "number"
          ? (wl.candidate.peakProcessTreeRssBytes.median / (1024 * 1024)).toFixed(1)
          : "n/a");
      lines.push(
        `  - candidate peak tree RSS median: ${mibVal} MiB (delta=${wl.paired?.peakProcessTreeRssBytes?.medianDeltaPct ?? "n/a"}%)`,
      );
    }
    if (wl.baseline?.medianDeadlineRatio !== undefined) {
      lines.push(
        `  - baseline pan on-time: min=${wl.baseline.minDeadlineRatio}, median=${wl.baseline.medianDeadlineRatio}, misses=${wl.baseline.frameBudgetMissesTotal}`,
      );
    }
    if (wl.baseline?.targets?.excalidraw) {
      const t = wl.baseline.targets.excalidraw;
      lines.push(`  - baseline typing excalidraw: p50=${t.p50Ms} ms, p95=${t.p95Ms} ms, max=${t.maxMs} ms (n=${t.count})`);
    }
  }
  lines.push("");
  if (report.gates.blockers.length > 0) {
    lines.push("## Blockers");
    for (const b of report.gates.blockers) lines.push(`- ${b}`);
    lines.push("");
  }
  if (report.gates.missingEvidence.length > 0) {
    lines.push("## Missing Evidence");
    for (const m of report.gates.missingEvidence) lines.push(`- ${m}`);
    lines.push("");
  }
  return `${lines.join("\n")}\n`;
}

/** Maps a gate verdict to a deterministic CLI exit code. */
export function exitCodeForVerdict(verdict) {
  if (verdict === "pass") return 0;
  if (verdict === "inconclusive" || verdict === "missing-evidence") return 2;
  return 1;
}

/** Executes a full M0 baseline or A-F paired benchmark run programmatically. */
export async function runBenchmark(opts, { workloadRunners = {} } = {}) {
  if (!opts.baseline) throw new Error("--baseline <path> is required");

  const defaultOut = path.join(
    REPO_ROOT,
    "target/aot/benchmark",
    new Date().toISOString().replaceAll(/[:.]/g, "-"),
  );
  const outDir = assertSafeOutputDir(opts.out ?? defaultOut);
  const workDir = path.join(outDir, "work");
  fs.mkdirSync(workDir, { recursive: true });

  const environment = collectEnvironmentPin({
    repoRoot: REPO_ROOT,
    appDistDir: opts.appDist,
    adapter: opts.adapter,
    headless: opts.headless,
    lavapipe: opts.lavapipe,
    panHz: opts.panHz,
    typingHz: opts.typingHz,
    skipSlowProbes: opts.skipSlowEnvProbes,
  });

  const baselineArtifact = inspectArtifact({
    binaryPath: opts.baseline,
    variant: opts.baselineVariant,
    runtimePath: opts.baselineRuntime,
    packPath: opts.baselinePack,
    reportPath: opts.baselineReport,
    helperPaths: opts.baselineHelpers,
    allowNonDist: opts.allowNonDist,
  });

  const candidateArtifact = opts.candidate
    ? inspectArtifact({
        binaryPath: opts.candidate,
        variant: opts.candidateVariant,
        runtimePath: opts.candidateRuntime,
        packPath: opts.candidatePack,
        reportPath: opts.candidateReport,
        helperPaths: opts.candidateHelpers,
        allowNonDist: opts.allowNonDist,
      })
    : null;

  const pairVerification = verifyPair(baselineArtifact, candidateArtifact, {
    allowIdenticalBinaries: opts.allowIdenticalBinaries,
  });

  const ledger = loadOptionalJson(opts.ledger, "ledger");
  const traces = loadOptionalJson(opts.traces, "traces");

  const artifacts = { baseline: baselineArtifact, candidate: candidateArtifact };
  const mode = candidateArtifact ? "paired" : "baseline";
  const selected = new Set(opts.workloads);

  const build = {
    baseline: await measureBuildMetrics({
      artifact: baselineArtifact,
      buildCommand: opts.baselineBuildCmd,
      cacheDir: opts.baselineCacheDir,
      timeoutMs: opts.timeoutMs ?? 300_000,
    }),
    candidate: candidateArtifact
      ? await measureBuildMetrics({
          artifact: candidateArtifact,
          buildCommand: opts.candidateBuildCmd,
          cacheDir: opts.candidateCacheDir,
          timeoutMs: opts.timeoutMs ?? 300_000,
        })
      : null,
  };

  const workloads = {};
  const rawSamples = {};
  const recordWorkload = (key, result) => {
    const { raw, ...summary } = result;
    workloads[key] = summary;
    if (raw) rawSamples[key] = raw;
  };

  if (pairVerification.passed) {
    const startupPairs = opts.startupPairs ?? opts.pairs;
    const memoryPairs = opts.memoryPairs ?? opts.pairs;
    const startupRunner = workloadRunners.startup ?? runInterleavedStartup;
    const interactionRunner = workloadRunners.interaction ?? runInterleavedFirstInteraction;
    const memoryRunner = workloadRunners.memory ?? runInterleavedMemory;
    const panRunner = workloadRunners.pan ?? runInterleavedPan;
    const typingRunner = workloadRunners.typing ?? runInterleavedTyping;

    if (selected.has("startup-cold")) {
      recordWorkload(
        "startupCold",
        await startupRunner({
          artifacts,
          cacheState: "cold",
          pairs: startupPairs,
          order: opts.order,
          workDir,
          adapter: opts.adapter,
          headless: opts.headless,
          lavapipe: opts.lavapipe,
          timeoutMs: opts.timeoutMs ?? 60_000,
          seed: opts.seed,
        }),
      );
    }

    if (selected.has("startup-warm")) {
      recordWorkload(
        "startupWarm",
        await startupRunner({
          artifacts,
          cacheState: "warm",
          pairs: startupPairs,
          order: opts.order,
          workDir,
          adapter: opts.adapter,
          headless: opts.headless,
          lavapipe: opts.lavapipe,
          timeoutMs: opts.timeoutMs ?? 60_000,
          seed: opts.seed + 100,
        }),
      );
    }

    if (selected.has("interaction-cold")) {
      recordWorkload(
        "interactionCold",
        await interactionRunner({
          artifacts,
          cacheState: "cold",
          pairs: opts.interactionPairs,
          order: opts.order,
          workDir,
          adapter: opts.adapter,
          headless: opts.headless,
          lavapipe: opts.lavapipe,
          timeoutMs: opts.timeoutMs ?? 45_000,
          seed: opts.seed + 200,
        }),
      );
    }

    if (selected.has("interaction-warm")) {
      recordWorkload(
        "interactionWarm",
        await interactionRunner({
          artifacts,
          cacheState: "warm",
          pairs: opts.interactionPairs,
          order: opts.order,
          workDir,
          adapter: opts.adapter,
          headless: opts.headless,
          lavapipe: opts.lavapipe,
          timeoutMs: opts.timeoutMs ?? 45_000,
          seed: opts.seed + 300,
        }),
      );
    }

    if (selected.has("memory-warm")) {
      recordWorkload(
        "memoryWarm",
        await memoryRunner({
          artifacts,
          cacheState: "warm",
          pairs: memoryPairs,
          order: opts.order,
          workDir,
          lavapipe: opts.lavapipe,
          headless: opts.headless,
          sampleMemory: opts.memorySamples,
          timeoutMs: opts.timeoutMs ?? 240_000,
          seed: opts.seed + 400,
        }),
      );
    }

    if (selected.has("memory-cold")) {
      recordWorkload(
        "memoryCold",
        await memoryRunner({
          artifacts,
          cacheState: "cold",
          pairs: memoryPairs,
          order: opts.order,
          workDir,
          lavapipe: opts.lavapipe,
          headless: opts.headless,
          sampleMemory: opts.memorySamples,
          timeoutMs: opts.timeoutMs ?? 240_000,
          seed: opts.seed + 500,
        }),
      );
    }

    if (selected.has("pan")) {
      recordWorkload(
        "pan",
        await panRunner({
          artifacts,
          runs: opts.panRuns,
          order: opts.order,
          workDir,
          panHz: opts.panHz,
          headless: opts.headless,
          lavapipe: opts.lavapipe,
          timeoutMs: opts.timeoutMs ?? 240_000,
          seed: opts.seed + 600,
        }),
      );
    }

    if (selected.has("typing")) {
      recordWorkload(
        "typing",
        await typingRunner({
          artifacts,
          runs: opts.typingRuns,
          order: opts.order,
          workDir,
          typingHz: opts.typingHz,
          headless: opts.headless,
          lavapipe: opts.lavapipe,
          timeoutMs: opts.timeoutMs ?? 180_000,
          seed: opts.seed + 700,
        }),
      );
    }
  }

  const report = {
    schemaVersion: SCHEMA_VERSION,
    mode,
    generatedAt: new Date().toISOString(),
    config: {
      workloads: [...selected],
      pairs: opts.pairs,
      startupPairs: opts.startupPairs ?? opts.pairs,
      interactionPairs: opts.interactionPairs,
      memoryPairs: opts.memoryPairs ?? opts.pairs,
      panRuns: opts.panRuns,
      typingRuns: opts.typingRuns,
      order: opts.order,
      adapter: opts.adapter,
      lavapipe: opts.lavapipe,
      headless: opts.headless,
      panHz: opts.panHz,
      typingHz: opts.typingHz,
      seed: opts.seed,
    },
    variantsCatalog: VARIANTS,
    environment,
    artifacts,
    pairVerification,
    build,
    workloads,
    traces,
    gates: null,
  };

  report.gates = evaluateGates(report, { ledger, requireFullEvidence: true });

  const reportPath = path.join(outDir, "report.json");
  const rawPath = path.join(outDir, "raw-samples.json");
  const summaryPath = path.join(outDir, "summary.md");
  fs.writeFileSync(reportPath, `${JSON.stringify(report, null, 2)}\n`);
  fs.writeFileSync(rawPath, `${JSON.stringify({ schemaVersion: SCHEMA_VERSION, generatedAt: report.generatedAt, rawSamples }, null, 2)}\n`);
  fs.writeFileSync(summaryPath, formatSummaryMarkdown(report));

  return { report, outDir, reportPath, rawPath, summaryPath };
}

async function main(argv) {
  const opts = parseCliArgs(argv);
  if (opts.help) {
    process.stdout.write(usageText());
    return 0;
  }

  if (
    opts.systemdScope &&
    opts.command === "run" &&
    process.platform === "linux" &&
    process.env.OXREACT_BENCH_IN_SCOPE !== "1" &&
    readCpuWeight() !== 10000
  ) {
    const res = spawnSync(
      "systemd-run",
      [
        "--user",
        "--scope",
        "--quiet",
        "-p",
        "CPUWeight=10000",
        "env",
        "OXREACT_BENCH_IN_SCOPE=1",
        process.execPath,
        fileURLToPath(import.meta.url),
        ...argv,
      ],
      { stdio: "inherit" },
    );
    return res.status ?? 1;
  }

  if (opts.command === "verify") {
    if (!opts.baseline) throw new Error("--baseline <path> is required for verify");
    const environment = collectEnvironmentPin({
      repoRoot: REPO_ROOT,
      appDistDir: opts.appDist,
      adapter: opts.adapter,
      headless: opts.headless,
      lavapipe: opts.lavapipe,
      panHz: opts.panHz,
      typingHz: opts.typingHz,
      skipSlowProbes: opts.skipSlowEnvProbes,
    });
    const baseline = inspectArtifact({
      binaryPath: opts.baseline,
      variant: opts.baselineVariant,
      runtimePath: opts.baselineRuntime,
      packPath: opts.baselinePack,
      reportPath: opts.baselineReport,
      helperPaths: opts.baselineHelpers,
      allowNonDist: opts.allowNonDist,
    });
    const candidate = opts.candidate
      ? inspectArtifact({
          binaryPath: opts.candidate,
          variant: opts.candidateVariant,
          runtimePath: opts.candidateRuntime,
          packPath: opts.candidatePack,
          reportPath: opts.candidateReport,
          helperPaths: opts.candidateHelpers,
          allowNonDist: opts.allowNonDist,
        })
      : null;
    const pairVerification = verifyPair(baseline, candidate, {
      allowIdenticalBinaries: opts.allowIdenticalBinaries,
    });
    const payload = { schemaVersion: SCHEMA_VERSION, environment, artifacts: { baseline, candidate }, pairVerification };
    const text = `${JSON.stringify(payload, null, 2)}\n`;
    if (opts.out) {
      const dir = assertSafeOutputDir(opts.out);
      fs.mkdirSync(dir, { recursive: true });
      fs.writeFileSync(path.join(dir, "verify.json"), text);
    }
    process.stdout.write(text);
    return pairVerification.passed ? 0 : 1;
  }

  if (opts.command === "evaluate") {
    if (!opts.report) throw new Error("--report <path> is required for evaluate");
    const report = loadOptionalJson(opts.report, "report");
    const ledger = loadOptionalJson(opts.ledger, "ledger");
    const gates = evaluateGates(report, { ledger, requireFullEvidence: true });
    const text = `${JSON.stringify(gates, null, 2)}\n`;
    if (opts.out) {
      const dir = assertSafeOutputDir(opts.out);
      fs.mkdirSync(dir, { recursive: true });
      fs.writeFileSync(path.join(dir, "gates.json"), text);
    }
    process.stdout.write(text);
    return exitCodeForVerdict(gates.verdict);
  }

  if (opts.command === "reproduce") {
    if (!opts.first || !opts.second) throw new Error("--first <report1.json> and --second <report2.json> are required");
    const first = loadOptionalJson(opts.first, "first report");
    const second = loadOptionalJson(opts.second, "second report");
    const envComparison = compareEnvironmentPins(first.environment, second.environment);
    const repro = evaluateReproducibility(extractReproMetrics(first), extractReproMetrics(second), {
      envComparison,
    });
    const text = `${JSON.stringify(repro, null, 2)}\n`;
    if (opts.out) {
      const dir = assertSafeOutputDir(opts.out);
      fs.mkdirSync(dir, { recursive: true });
      fs.writeFileSync(path.join(dir, "reproduce.json"), text);
    }
    process.stdout.write(text);
    return repro.passed ? 0 : repro.status === "missing-evidence" || repro.status === "partial-reproducible" ? 2 : 1;
  }

  if (opts.command !== "run") {
    throw new Error(`unknown command "${opts.command}"`);
  }

  const { report, reportPath, summaryPath } = await runBenchmark(opts);
  process.stdout.write(
    `benchmark: verdict=${report.gates.verdict} promotionAllowed=${report.gates.promotionAllowed}\n` +
      `report: ${reportPath}\nsummary: ${summaryPath}\n`,
  );
  return exitCodeForVerdict(report.gates.verdict);
}

const isMain = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  main(process.argv.slice(2))
    .then((code) => {
      process.exitCode = code;
    })
    .catch((err) => {
      console.error(`benchmark error: ${err?.message ?? err}`);
      process.exitCode = 1;
    });
}
