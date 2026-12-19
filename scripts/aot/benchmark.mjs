#!/usr/bin/env node
// SPDX-License-Identifier: MIT
// M0 and A-F paired benchmark harness CLI for OxReact's V8-free runtime track.
// See target/aot/benchmark-api.md and oxreact-aot.md (M0, Validation, Release).

import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { workloadDetails } from "./benchmark-attribution.mjs";
import { REPO_ROOT, collectEnvironmentPin, compareEnvironmentPins, readCpuWeight } from "./benchmark-env.mjs";
import { evaluateGates, evaluateSizeComparison, ingestLedgers, normalizeFixtureName } from "./benchmark-gates.mjs";
import { DEFAULT_BOOTSTRAP_SEED, evaluateReproducibility, round } from "./benchmark-stats.mjs";
import { VARIANTS, bindReleaseEvidence, inspectArtifact, normalizeVariantId, verifyPair } from "./benchmark-variants.mjs";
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
  --interaction-pairs <N>      Override first-working-interaction pair count (default: 10)
  --memory-pairs <N>           Override memory warm/cold pair count
  --pan-runs <N>               Override pan run/pair count (default: 10)
  --typing-runs <N>            Override typing run/pair count (default: 10)
  --order <ab-ba|ab>           Interleaving order (default: ab-ba)
  --adapter <hardware|software|auto>
  --lavapipe                   Headless Mesa Lavapipe software Vulkan mode
  --headless                   Headless mode (where supported)
  --headless-rss               Diagnostic headless RSS memory mode (excluded from 416 MiB gate)
  --pan-hz <N>                 Nested Hyprland refresh rate for pan (default: 180)
  --typing-hz <N>              Nested Hyprland refresh rate for typing (default: 60)
  --interaction-selector <css> Override DOM selector for first-working-interaction
  --interaction-verify-js <js> Override verification JS for first-working-interaction
  --app-dist <path>            App dist dir hashed in environment pin
  --ledger <path>              Size ledger JSON from scripts/aot/ledger*.mjs (repeatable)
  --ledger-dir <dir>           Directory of ledger comparison/suite JSONs (counter, virtual-list, excalidraw)
  --fixture-baseline <k=path>  Direct baseline fixture binary for size gate (repeatable, e.g. counter=/path)
  --fixture-candidate <k=path> Direct candidate fixture binary for size gate (repeatable, e.g. counter=/path)
  --release-evidence <path>    Cryptographically bind artifacts & ledgers to release-evidence.mjs JSON
  --no-require-three-fixtures  Do not require counter & virtual-list size evidence in paired gates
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
    interactionPairs: 10,
    memoryPairs: null,
    panRuns: 10,
    typingRuns: 10,
    order: "ab-ba",
    adapter: "hardware",
    lavapipe: false,
    headless: false,
    headlessRss: false,
    panHz: 180,
    typingHz: 60,
    interactionSelector: null,
    interactionVerifyJs: null,
    appDist: path.join(REPO_ROOT, "vendor/excalidraw/excalidraw-app/build"),
    ledger: null,
    ledgers: [],
    ledgerDir: null,
    fixtureBaselines: {},
    fixtureCandidates: {},
    releaseEvidence: null,
    requireThreeFixtures: null,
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
      case "--headless-rss":
        opts.headlessRss = true;
        break;
      case "--pan-hz":
        opts.panHz = nextInt(flag);
        break;
      case "--typing-hz":
        opts.typingHz = nextInt(flag);
        break;
      case "--interaction-selector":
        opts.interactionSelector = nextVal(flag);
        break;
      case "--interaction-verify-js":
        opts.interactionVerifyJs = nextVal(flag);
        break;
      case "--app-dist":
        opts.appDist = nextVal(flag);
        break;
      case "--ledger": {
        const val = nextVal(flag);
        opts.ledgers.push(val);
        if (!opts.ledger) opts.ledger = val;
        break;
      }
      case "--ledger-dir":
        opts.ledgerDir = nextVal(flag);
        break;
      case "--fixture-baseline": {
        const [name, p] = parseFixtureSpec(nextVal(flag), flag);
        opts.fixtureBaselines[name] = p;
        break;
      }
      case "--fixture-candidate": {
        const [name, p] = parseFixtureSpec(nextVal(flag), flag);
        opts.fixtureCandidates[name] = p;
        break;
      }
      case "--release-evidence":
        opts.releaseEvidence = nextVal(flag);
        break;
      case "--no-require-three-fixtures":
        opts.requireThreeFixtures = false;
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

function parseFixtureSpec(spec, flag) {
  const idx = spec.indexOf("=");
  if (idx <= 0 || idx === spec.length - 1) {
    throw new Error(`${flag} expects <fixture>=<path> (got ${spec})`);
  }
  const name = normalizeFixtureName(spec.slice(0, idx));
  const targetPath = spec.slice(idx + 1);
  if (!name) throw new Error(`${flag} has empty fixture name`);
  return [name, targetPath];
}

function loadOptionalJson(filePath, label) {
  if (!filePath) return null;
  const resolved = path.resolve(filePath);
  if (!fs.existsSync(resolved)) {
    throw new Error(`${label} file not found: ${resolved}`);
  }
  return JSON.parse(fs.readFileSync(resolved, "utf8"));
}

function isRecognizedLedgerJson(data) {
  if (!data || typeof data !== "object") return false;
  if (data.kind === "ledger-delta" || data.kind === "ledger-suite" || data.kind === "ledger-measure") {
    return true;
  }
  if (data.baseline && data.candidate && (data.delta || data.baseline.wholeBytes !== undefined)) return true;
  if (data.fixtures && typeof data.fixtures === "object") return true;
  if (data.variants && typeof data.variants === "object") return true;
  return false;
}

/** Loads repeatable --ledger files plus deterministic scan of --ledger-dir. */
export function loadLedgerInputs(opts) {
  const seen = new Set();
  const entries = [];
  const paths = [];
  const pushFile = (filePath, { strict = true } = {}) => {
    const resolved = path.resolve(filePath);
    if (seen.has(resolved)) return;
    if (!fs.existsSync(resolved)) {
      if (strict) throw new Error(`ledger file not found: ${resolved}`);
      return;
    }
    const data = JSON.parse(fs.readFileSync(resolved, "utf8"));
    if (!strict && !isRecognizedLedgerJson(data)) return;
    seen.add(resolved);
    paths.push(resolved);
    entries.push({ __sourcePath: resolved, __data: data });
  };

  const explicit = [...(opts.ledgers ?? [])];
  if (opts.ledger && !explicit.includes(opts.ledger)) explicit.unshift(opts.ledger);
  for (const p of explicit) pushFile(p, { strict: true });

  if (opts.ledgerDir) {
    const resolvedDir = path.resolve(opts.ledgerDir);
    if (!fs.existsSync(resolvedDir) || !fs.statSync(resolvedDir).isDirectory()) {
      throw new Error(`ledger-dir not found or not a directory: ${resolvedDir}`);
    }
    const files = fs
      .readdirSync(resolvedDir)
      .filter((name) => name.endsWith(".json"))
      .sort();
    for (const name of files) {
      pushFile(path.join(resolvedDir, name), { strict: false });
    }
  }

  return { paths, entries };
}

function inspectFixtureArtifacts(opts) {
  const result = {};
  const names = new Set([
    ...Object.keys(opts.fixtureBaselines ?? {}),
    ...Object.keys(opts.fixtureCandidates ?? {}),
  ]);
  for (const name of names) {
    result[name] = {
      baseline: opts.fixtureBaselines?.[name]
        ? inspectArtifact({
            binaryPath: opts.fixtureBaselines[name],
            variant: opts.baselineVariant,
            runtimePath: opts.baselineRuntime,
            allowNonDist: opts.allowNonDist,
          })
        : null,
      candidate: opts.fixtureCandidates?.[name]
        ? inspectArtifact({
            binaryPath: opts.fixtureCandidates[name],
            variant: opts.candidateVariant,
            runtimePath: opts.candidateRuntime,
            allowNonDist: opts.allowNonDist,
          })
        : null,
    };
  }
  return result;
}

/** Extracts comparable scalar medians from a report for M0 reproducibility checks. */
export function extractReproMetrics(report, role = report?.mode === "paired" ? "candidate" : "baseline") {
  const wl = report?.workloads ?? {};
  return {
    startupColdMedianMs: wl.startupCold?.[role]?.firstPresentedFrameMs?.median ?? null,
    startupWarmMedianMs: wl.startupWarm?.[role]?.firstPresentedFrameMs?.median ?? null,
    interactionColdMedianMs: wl.interactionCold?.[role]?.firstWorkingInteractionMs?.median ?? null,
    interactionWarmMedianMs: wl.interactionWarm?.[role]?.firstWorkingInteractionMs?.median ?? null,
    memoryColdMedianPeakBytes: wl.memoryCold?.[role]?.peakProcessTreeRssBytes?.median ?? null,
    memoryWarmMedianPeakBytes: wl.memoryWarm?.[role]?.peakProcessTreeRssBytes?.median ?? null,
    typingExcalidrawP95Ms: wl.typing?.[role]?.targets?.excalidraw?.p95Ms ?? null,
    panMedianOnTimeRatio: wl.pan?.[role]?.medianDeadlineRatio ?? null,
  };
}

/** Repeatability is a separate question from meeting performance budgets. */
export function compareBenchmarkReports(first, second) {
  const envComparison = compareEnvironmentPins(first.environment, second.environment);
  const pin = (field, a, b) => {
    if (a !== b) envComparison.differences.push({ field, first: a, second: b, severity: "error" });
  };
  pin("mode", first.mode, second.mode);
  for (const key of ["order", "startupPairs", "memoryPairs", "interactionPairs", "panRuns", "typingRuns",
    "headlessRss", "memorySamples", "interactionSelector", "interactionVerifyJs"]) {
    pin("config." + key, first.config?.[key], second.config?.[key]);
  }
  const roles = first.mode === "paired" ? ["baseline", "candidate"] : ["baseline"];
  for (const role of roles) {
    for (const field of ["variant", "sha256", "runtimeSha256", "externalPackSha256"]) {
      pin(role + "." + field, first.artifacts?.[role]?.[field], second.artifacts?.[role]?.[field]);
    }
    for (const key of ["memoryWarm", "memoryCold", "pan", "typing"]) {
      pin(key + "." + role + ".adapter", first.workloads?.[key]?.[role]?.adapter, second.workloads?.[key]?.[role]?.adapter);
    }
  }
  envComparison.exactMatch = !envComparison.differences.length;
  envComparison.matched = !envComparison.differences.some((d) => d.severity === "error");

  const checks = [];
  const reasons = [];
  for (const role of roles) {
    const result = evaluateReproducibility(extractReproMetrics(first, role), extractReproMetrics(second, role), { envComparison });
    checks.push(...result.checks.map((check) => ({ role, ...check })));
    reasons.push(...result.reasons.map((reason) => role + " " + reason));
  }
  const measuredCount = checks.filter((c) => c.status !== "missing-evidence").length;
  const duplicate = !first.generatedAt || !second.generatedAt || first.generatedAt === second.generatedAt;
  const missingArtifact = roles.some((role) => !first.artifacts?.[role]?.sha256 || !second.artifacts?.[role]?.sha256);
  if (missingArtifact) reasons.push("Both reports must identify the measured executables");
  if (duplicate) reasons.push("Two separately generated reports are required");
  let status = "reproducible";
  if (!envComparison.matched) status = "env-mismatch";
  else if (checks.some((c) => c.status === "drifted")) status = "drifted";
  else if (duplicate || missingArtifact || !measuredCount) status = "missing-evidence";
  else if (measuredCount < checks.length) status = "partial-reproducible";
  return { passed: status === "reproducible", status, measuredCount, totalCount: checks.length, envComparison, checks, reasons };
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
  lines.push(
    `- **Verdict**: \`${report.gates.verdict}\` (promotion verdict: \`${report.gates.promotionVerdict ?? "n/a"}\`, promotion allowed: \`${report.gates.promotionAllowed}\`)`,
  );
  lines.push(
    `- **Environment**: ${report.environment.host.platformId ?? `${report.environment.host.platform}/${report.environment.host.arch}`}, ` +
      `adapter=\`${report.environment.display.adapter}\`, headless=\`${report.environment.display.headless}\`, ` +
      `cpuWeight=\`${report.environment.host.cpuWeight}\`, git=\`${report.environment.git.head?.slice(0, 10) ?? "n/a"}\``,
  );
  lines.push("");
  lines.push("## Artifacts");
  for (const role of report.mode === "paired" ? ["baseline", "candidate"] : ["baseline"]) {
    const a = report.artifacts[role];
    const bindTag = a.embeddedRuntimeBinding?.checked
      ? ` | runtimePrefixMatch=\`${a.embeddedRuntimeBinding.matched}\``
      : "";
    lines.push(
      `- **${role} (${a.variant})**: \`${a.resolvedPath}\` | engine=\`${a.engineId}\` (${a.engineSource}) | ` +
        `sha256=\`${a.sha256?.slice(0, 12) ?? "n/a"}\` | whole=${a.wholeBytes ?? "n/a"} B | ` +
        `runtime=${a.runtimeBytes ?? "n/a"} B | hooks=\`${a.runtimeHooksPolicy ?? "n/a"}\`${bindTag} | verified=\`${a.verification.passed}\``,
    );
  }
  if (report.releaseBinding) {
    const rb = report.releaseBinding;
    lines.push("");
    lines.push("## Release Artifact Binding");
    lines.push(
      `- **Bound**: \`${rb.bound}\` (evidenceProvided=\`${rb.evidenceProvided}\`, passed=\`${rb.passed}\`, platform=\`${rb.platform ?? "n/a"}\`)`,
    );
    if (rb.evidenceFile?.path) {
      lines.push(`- **Evidence**: \`${rb.evidenceFile.path}\` (sha256=\`${rb.evidenceFile.sha256?.slice(0, 12) ?? "n/a"}\`)`);
    }
    if (rb.errors?.length > 0) {
      for (const e of rb.errors) lines.push(`- **Binding error**: ${e}`);
    }
    if (rb.warnings?.length > 0) {
      for (const w of rb.warnings) lines.push(`- **Binding warning**: ${w}`);
    }
  }
  lines.push("");
  lines.push("## Size");
  const sz = report.gates.size;
  lines.push(`- Packed < 150 MiB: \`${sz.packedUnder150MiB}\` (${(sz.candidate ?? sz.baseline).wholeMiB ?? "n/a"} MiB)`);
  if (report.mode === "paired") {
    lines.push(
      `- Stripped runtime reduction (Excalidraw): \`${sz.runtimeReductionPct ?? "n/a"}%\` (50% objective met, reported separately: \`${sz.met50PctRuntimeObjective}\`)`,
    );
    lines.push(
      `- Whole executable delta (Excalidraw): \`${sz.wholeDeltaBytes ?? "n/a"} B\` (smaller: \`${sz.wholeSmaller}\`, moved bytes: \`${sz.movedBytesDetected}\`)`,
    );
    lines.push(
      `- Three-fixture size gate (counter, virtual-list, excalidraw): allSmaller=\`${sz.allThreeFixturesSmaller}\` | missing=\`${(sz.missingFixtures ?? []).join(", ") || "none"}\` | failed=\`${(sz.failedFixtures ?? []).join(", ") || "none"}\``,
    );
    if (sz.fixtures && Object.keys(sz.fixtures).length > 0) {
      for (const [fxName, fx] of Object.entries(sz.fixtures)) {
        lines.push(
          `  - **${fxName}**: baseline=${fx.baseline?.wholeMiB ?? "n/a"} MiB -> candidate=${fx.candidate?.wholeMiB ?? "n/a"} MiB (delta=${fx.wholeDeltaBytes ?? "n/a"} B, smaller=\`${fx.wholeSmaller}\`, runtimeReduction=\`${fx.runtimeReductionPct ?? "n/a"}%\`, 50%obj=\`${fx.met50PctRuntimeObjective}\`)`,
        );
      }
    }
  }
  lines.push("");
  lines.push("## Workloads");
  if (report.config) {
    const cfg = report.config;
    lines.push("", `Order \`${cfg.order}\`, bootstrap seed ${cfg.seed}, pan display ${cfg.panHz} Hz, typing display ${cfg.typingHz} Hz.`);
  }
  if (report.mode === "paired") {
    lines.push("", "Bootstrap intervals assume independent launch pairs. Typing compares run p95s. The pooled key latency and noise checks also apply.");
  }
  lines.push("", "RSS uses the larger of the sampled tree peak and root VmHWM plus maximum child RSS. These maxima can occur at different times. GPU allocations overlap other accounting and are reported separately.", "");
  for (const [key, wl] of Object.entries(report.workloads)) {
    if (!wl) continue;
    const diagNote = wl.diagnostic ? ` [diagnostic: ${wl.diagnostic}, excluded from release gate]` : "";
    lines.push(`- **${key}**: status=\`${wl.status}\`${diagNote}`);
    if (wl.baseline?.firstPresentedFrameMs) {
      lines.push(
        `  - baseline median: ${wl.baseline.firstPresentedFrameMs.median} ms (p95 ${wl.baseline.firstPresentedFrameMs.p95} ms, n=${wl.baseline.firstPresentedFrameMs.n}, cv=${wl.baseline.firstPresentedFrameMs.cv})`,
      );
    }
    if (wl.candidate?.firstPresentedFrameMs) {
      lines.push(
        `  - candidate median: ${wl.candidate.firstPresentedFrameMs.median} ms (p95 ${wl.candidate.firstPresentedFrameMs.p95} ms, n=${wl.candidate.firstPresentedFrameMs.n}, delta=${round(wl.paired?.firstPresentedFrameMs?.medianDeltaPct, 2) ?? "n/a"}%)`,
      );
    }
    if (wl.baseline?.firstWorkingInteractionMs?.n > 0) {
      lines.push(
        `  - baseline first working interaction median: ${wl.baseline.firstWorkingInteractionMs.median} ms (p95 ${wl.baseline.firstWorkingInteractionMs.p95} ms, n=${wl.baseline.firstWorkingInteractionMs.n})`,
      );
    }
    if (wl.candidate?.firstWorkingInteractionMs?.n > 0) {
      lines.push(
        `  - candidate first working interaction median: ${wl.candidate.firstWorkingInteractionMs.median} ms (p95 ${wl.candidate.firstWorkingInteractionMs.p95} ms, n=${wl.candidate.firstWorkingInteractionMs.n}, delta=${round(wl.paired?.firstWorkingInteractionMs?.medianDeltaPct, 2) ?? "n/a"}%)`,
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
        `  - candidate peak tree RSS median: ${mibVal} MiB (delta=${round(wl.paired?.peakProcessTreeRssBytes?.medianDeltaPct, 2) ?? "n/a"}%)`,
      );
    }
    if (wl.baseline?.medianDeadlineRatio !== undefined) {
      lines.push(
        `  - baseline pan on-time: min=${wl.baseline.minDeadlineRatio}, median=${wl.baseline.medianDeadlineRatio}, misses=${wl.baseline.frameBudgetMissesTotal}`,
      );
    }
    if (wl.candidate?.medianDeadlineRatio !== undefined) {
      lines.push(
        `  - candidate pan on-time: min=${wl.candidate.minDeadlineRatio}, median=${wl.candidate.medianDeadlineRatio}, misses=${wl.candidate.frameBudgetMissesTotal}`,
      );
    }
    for (const role of ["baseline", "candidate"]) {
      if (!wl[role]) continue;
      const uploads = (label, metrics) => {
        if (!metrics?.explicitCountersAvailable) {
          lines.push(`  - ${role} ${label} GPU uploads unavailable`);
          return;
        }
        lines.push(`  - ${role} ${label} GPU uploads across ${metrics.runs.length} runs and ${metrics.frameCount} frames — `
          + `${metrics.uploadCountTotal} writes, ${metrics.uploadBytesTotal} B (p95 per frame `
          + `${metrics.perFrameUploadCount.p95} writes, ${metrics.perFrameUploadBytes.p95} B)`);
      };
      if (key === "pan") uploads("pan", wl[role].gpuUploads);
      if (key === "typing") {
        for (const [target, stats] of Object.entries(wl[role].targets ?? {})) {
          uploads(`typing ${target}`, stats.gpuUploads);
        }
      }
    }
    if (wl.baseline?.targets?.excalidraw) {
      const t = wl.baseline.targets.excalidraw;
      lines.push(`  - baseline typing excalidraw: p50=${t.p50Ms} ms, p95=${t.p95Ms} ms, max=${t.maxMs} ms (n=${t.count})`);
    }
    if (wl.candidate?.targets?.excalidraw) {
      const t = wl.candidate.targets.excalidraw;
      lines.push(`  - candidate typing excalidraw: p50=${t.p50Ms} ms, p95=${t.p95Ms} ms, max=${t.maxMs} ms (n=${t.count})`);
    }
    lines.push(...workloadDetails(key, wl));
  }
  lines.push("");
  if (report.gates.blockers.length > 0) {
    lines.push("## Blockers");
    for (const b of report.gates.blockers) lines.push(`- ${b}`);
    lines.push("");
  }
  if (report.workloads.pan || report.workloads.typing) {
    lines.push("", "## GPU upload scope", "",
      "Counts cover nonempty Oxreact buffer initializations and texture payloads from latch through presentation. "
      + "Pan includes every frame attempt in the wheel window. Typing counts each distinct presented keydown frame once. "
      + "Bytes exclude texture row padding, GPU-only copies, readbacks and Vello-internal writes. Physical bus traffic is unmeasured.");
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

  const ledgerInputs = loadLedgerInputs(opts);
  const fixtureArtifacts = inspectFixtureArtifacts(opts);
  const releaseEvidence = loadOptionalJson(opts.releaseEvidence, "release-evidence");
  const traces = loadOptionalJson(opts.traces, "traces");

  const ingestedLedgersPreview = ingestLedgers(ledgerInputs.entries, {
    expectedBaselineVariant: baselineArtifact.variant,
    expectedCandidateVariant: candidateArtifact?.variant ?? null,
    expectedBaselineRuntimeSha256:
      baselineArtifact.runtimeSha256 ?? baselineArtifact.embeddedRuntimeBinding?.expectedRuntimeSha256 ?? null,
    expectedCandidateRuntimeSha256:
      candidateArtifact?.runtimeSha256 ?? candidateArtifact?.embeddedRuntimeBinding?.expectedRuntimeSha256 ?? null,
    fixtureArtifacts,
  });

  const releaseBinding = bindReleaseEvidence({
    baseline: baselineArtifact,
    candidate: candidateArtifact,
    environment,
    releaseEvidence,
    releaseEvidencePath: opts.releaseEvidence ? path.resolve(opts.releaseEvidence) : null,
    ledgerEntries: ingestedLedgersPreview.entries,
  });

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
          ...(opts.interactionSelector ? { selector: opts.interactionSelector } : {}),
          ...(opts.interactionVerifyJs ? { verifyJs: opts.interactionVerifyJs } : {}),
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
          ...(opts.interactionSelector ? { selector: opts.interactionSelector } : {}),
          ...(opts.interactionVerifyJs ? { verifyJs: opts.interactionVerifyJs } : {}),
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
          headlessRss: opts.headlessRss,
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
          headlessRss: opts.headlessRss,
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
      headlessRss: opts.headlessRss,
      panHz: opts.panHz,
      typingHz: opts.typingHz,
      interactionSelector: opts.interactionSelector,
      interactionVerifyJs: opts.interactionVerifyJs,
      memorySamples: opts.memorySamples,
      ledgerPaths: ledgerInputs.paths,
      releaseEvidence: opts.releaseEvidence ? path.resolve(opts.releaseEvidence) : null,
      requireThreeFixtures: opts.requireThreeFixtures,
      seed: opts.seed,
    },
    variantsCatalog: VARIANTS,
    environment,
    artifacts,
    pairVerification,
    releaseBinding,
    ingestedLedgers: ledgerInputs.entries.map((entry) => ({
      sourcePath: entry.__sourcePath,
      ...entry.__data,
    })),
    ...(Object.keys(fixtureArtifacts).length > 0 ? { fixtureArtifacts } : {}),
    build,
    workloads,
    traces,
    fixtures: null,
    gates: null,
  };

  report.gates = evaluateGates(report, {
    ledger: ledgerInputs.entries[0]?.__data ?? null,
    ledgers: ledgerInputs.entries,
    fixtureArtifacts,
    requireFullEvidence: true,
    requireThreeFixtures: opts.requireThreeFixtures,
  });
  report.fixtures = {
    sizes: report.gates.size.fixtures,
    allThreeFixturesSmaller: report.gates.size.allThreeFixturesSmaller,
    missingFixtures: report.gates.size.missingFixtures,
    failedFixtures: report.gates.size.failedFixtures,
  };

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
    const ledgerInputs = loadLedgerInputs(opts);
    const fixtureArtifacts = inspectFixtureArtifacts(opts);
    const releaseEvidence = loadOptionalJson(opts.releaseEvidence, "release-evidence");
    const ingested = ingestLedgers(ledgerInputs.entries, {
      expectedBaselineVariant: baseline.variant,
      expectedCandidateVariant: candidate?.variant ?? null,
      expectedBaselineRuntimeSha256:
        baseline.runtimeSha256 ?? baseline.embeddedRuntimeBinding?.expectedRuntimeSha256 ?? null,
      expectedCandidateRuntimeSha256:
        candidate?.runtimeSha256 ?? candidate?.embeddedRuntimeBinding?.expectedRuntimeSha256 ?? null,
      fixtureArtifacts,
    });
    const releaseBinding = bindReleaseEvidence({
      baseline,
      candidate,
      environment,
      releaseEvidence,
      releaseEvidencePath: opts.releaseEvidence ? path.resolve(opts.releaseEvidence) : null,
      ledgerEntries: ingested.entries,
    });
    const sizeVerification =
      ledgerInputs.entries.length > 0 || Object.keys(fixtureArtifacts).length > 0
        ? evaluateSizeComparison({
            baseline,
            candidate,
            ledgers: ledgerInputs.entries,
            fixtureArtifacts,
            requireThreeFixtures: opts.requireThreeFixtures ?? Boolean(candidate),
          })
        : null;
    const passed =
      pairVerification.passed &&
      releaseBinding.passed &&
      (sizeVerification ? sizeVerification.bindingErrors.length === 0 : true);
    const payload = {
      schemaVersion: SCHEMA_VERSION,
      passed,
      environment,
      artifacts: { baseline, candidate },
      pairVerification,
      releaseBinding,
      ...(sizeVerification ? { sizeVerification } : {}),
    };
    const text = `${JSON.stringify(payload, null, 2)}\n`;
    if (opts.out) {
      const dir = assertSafeOutputDir(opts.out);
      fs.mkdirSync(dir, { recursive: true });
      fs.writeFileSync(path.join(dir, "verify.json"), text);
    }
    process.stdout.write(text);
    return passed ? 0 : 1;
  }

  if (opts.command === "evaluate") {
    if (!opts.report) throw new Error("--report <path> is required for evaluate");
    const report = loadOptionalJson(opts.report, "report");
    const ledgerInputs = loadLedgerInputs(opts);
    const fixtureArtifacts = inspectFixtureArtifacts(opts);
    const releaseEvidence = loadOptionalJson(opts.releaseEvidence, "release-evidence");
    let targetReport = report;
    if (releaseEvidence) {
      const ingested = ingestLedgers(
        [...ledgerInputs.entries, ...(Array.isArray(report.ingestedLedgers) ? report.ingestedLedgers : [])],
        {
          expectedBaselineVariant: report.artifacts?.baseline?.variant ?? "A",
          expectedCandidateVariant: report.artifacts?.candidate?.variant ?? null,
          expectedBaselineRuntimeSha256:
            report.artifacts?.baseline?.runtimeSha256 ??
            report.artifacts?.baseline?.embeddedRuntimeBinding?.expectedRuntimeSha256 ??
            null,
          expectedCandidateRuntimeSha256:
            report.artifacts?.candidate?.runtimeSha256 ??
            report.artifacts?.candidate?.embeddedRuntimeBinding?.expectedRuntimeSha256 ??
            null,
          fixtureArtifacts,
        },
      );
      targetReport = {
        ...report,
        releaseBinding: bindReleaseEvidence({
          baseline: report.artifacts?.baseline,
          candidate: report.artifacts?.candidate ?? null,
          environment: report.environment,
          releaseEvidence,
          releaseEvidencePath: path.resolve(opts.releaseEvidence),
          ledgerEntries: ingested.entries,
        }),
      };
    }
    const gates = evaluateGates(targetReport, {
      ledger: ledgerInputs.entries[0]?.__data ?? null,
      ledgers: ledgerInputs.entries,
      fixtureArtifacts,
      requireFullEvidence: true,
      requireThreeFixtures: opts.requireThreeFixtures,
    });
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
    const repro = compareBenchmarkReports(first, second);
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
