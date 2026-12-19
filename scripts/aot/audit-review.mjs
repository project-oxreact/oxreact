// SPDX-License-Identifier: MIT
// End-to-end review of downloaded per-platform V8-exclusion audits. It checks
// report/trace internal consistency, expected platform bindings, module
// coverage, helper accounting and any available raw capture sidecar. It never
// executes a binary and emits a portable, path-free/poc-free summary suitable
// for committing as evidence notes.

import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

import { parseRuntimeTrace } from "./audit-parse.mjs";
import { verifyLegacyRawSidecar, verifyRawCapture } from "./audit-raw.mjs";

export const REVIEW_SCHEMA = "oxreact-v8-exclusion-review/1";

const PLATFORM_EXPECTATIONS = Object.freeze({
  "linux-x64": Object.freeze({
    platform: "linux",
    format: "elf",
    hostArch: "x86_64",
    collector: "loads-linux",
    helperAccounting: "strace-follow-forks",
    linkFormats: ["lld", "gnu"],
    legacyRawSidecarSuffix: ".strace",
    legacyRawFormat: "strace",
  }),
  "darwin-arm64": Object.freeze({
    platform: "macos",
    format: "macho",
    hostArch: "aarch64",
    collector: "loads-macos",
    helperAccounting: "process-tree-poll",
    linkFormats: ["apple", "lld"],
    legacyRawSidecarSuffix: ".dyld.log",
    legacyRawFormat: "dyld-log",
  }),
  "win32-x64": Object.freeze({
    platform: "windows",
    format: "pe",
    hostArch: "x86_64",
    collector: "loads-windows",
    helperAccounting: "process-tree-poll",
    linkFormats: ["msvc", "lld"],
    legacyRawSidecarSuffix: ".capture.json",
    legacyRawFormat: "windows-capture",
  }),
});

function readJson(file, label) {
  let text;
  try {
    text = fs.readFileSync(file, "utf8");
  } catch (error) {
    throw new Error(`missing ${label} ${file}: ${error.message}`);
  }
  try {
    return JSON.parse(text);
  } catch (error) {
    throw new Error(`${label} is not valid JSON (${file}): ${error.message}`);
  }
}

function isDigest(value) {
  return typeof value === "string" && /^[0-9a-f]{64}$/i.test(value);
}

function uuidValid(value) {
  return typeof value === "string" && /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/i.test(value);
}

function archIncludes(architecture, expected) {
  return typeof architecture === "string" && architecture.split(",").map((item) => item.trim()).includes(expected);
}

function check(issues, condition, message) {
  if (!condition) issues.push(message);
  return Boolean(condition);
}

function normalizeTracePathForCompare(filePath, platform) {
  if (platform === "windows") return String(filePath).replace(/\\/g, "/").toLowerCase();
  return path.posix.normalize(String(filePath));
}

function moduleKindCounts(modules) {
  const counts = {};
  for (const module of modules) {
    const kind = module?.kind ?? "unknown";
    counts[kind] = (counts[kind] ?? 0) + 1;
  }
  return counts;
}

function moduleFormatCounts(modules) {
  const counts = {};
  for (const module of modules) {
    const format = module?.format ?? "unknown";
    counts[format] = (counts[format] ?? 0) + 1;
  }
  return counts;
}

export function reviewPlatformDir({ dir, platformId }) {
  const expected = PLATFORM_EXPECTATIONS[platformId];
  if (!expected) throw new Error(`unsupported platform id ${platformId}`);
  const issues = [];
  const notes = [];
  const auditPath = path.join(dir, "audit.json");
  const tracePath = path.join(dir, "runtime-load-trace.json");
  const report = readJson(auditPath, "audit report");
  const trace = parseRuntimeTrace(tracePath);
  const traceJson = readJson(tracePath, "runtime trace");

  check(issues, report.schema === "oxreact-v8-exclusion-audit/1", "unexpected audit report schema");
  check(issues, report.milestone === "M8", `audit milestone is ${report.milestone}, expected M8`);
  check(issues, report.package === "oxreact-compact", `audit package is ${report.package}`);
  check(issues, report.verdict === "pass" && report.passed === true, "audit verdict is not pass");
  check(issues, report.violations?.length === 0, "audit report has violations");
  check(issues, report.missingEvidence?.length === 0, "audit report has missing evidence");
  check(issues, report.errors?.length === 0, "audit report has errors");
  for (const key of ["rustGraph", "featureClosure", "imports", "linkMap", "runtimeTrace", "helpers"]) {
    check(issues, report.requiredEvidence?.[key] === true, `requiredEvidence.${key} is not true`);
  }

  const evidence = report.evidence ?? {};
  for (const layer of ["rustGraph", "binary", "imports", "linkMap", "runtimeTrace"]) {
    check(issues, evidence[layer]?.provided === true, `evidence.${layer} is not provided`);
    check(issues, evidence[layer]?.status === "pass", `evidence.${layer} status is ${evidence[layer]?.status}`);
  }
  const graph = evidence.rustGraph ?? {};
  check(issues, graph.v8Detected === false, "rust graph flags V8");
  check(issues, Array.isArray(graph.v8Crates) && graph.v8Crates.length === 0, "rust graph has V8 crates");
  check(issues, Array.isArray(graph.v8Sources) && graph.v8Sources.length === 0, "rust graph has V8 sources");
  check(issues, graph.featureClosure?.verified === true, "production feature closure is not verified");
  check(issues, graph.featureClosure?.violations?.length === 0, "production feature closure has violations");

  const binary = evidence.binary ?? {};
  check(issues, binary.v8Detected === false, "binary evidence flags V8");
  check(issues, binary.format === expected.format, `binary format ${binary.format} != ${expected.format}`);
  check(issues, archIncludes(binary.architecture, expected.hostArch), `binary architecture ${binary.architecture} != ${expected.hostArch}`);
  check(issues, isDigest(binary.sha256), "binary sha256 is missing");
  check(issues, binary.markerScan?.complete === true, "binary marker scan is incomplete");
  check(issues, binary.markerScan?.bytesScanned === binary.sizeBytes, "binary marker scan bytes do not match size");
  check(issues, binary.markerScan?.findings?.length === 0, "binary marker scan has findings");

  const imports = evidence.imports ?? {};
  check(issues, imports.v8Detected === false, "import inspection flags V8");
  check(issues, imports.v8Libraries?.length === 0, "binary imports V8 libraries");
  check(issues, imports.v8Symbols?.length === 0, "binary imports V8 symbols");
  const linkMap = evidence.linkMap ?? {};
  check(issues, linkMap.v8Detected === false, "link map flags V8");
  check(issues, linkMap.findings?.length === 0, "link map has findings");
  check(issues, linkMap.scanComplete === true, "link map scan is incomplete");
  check(issues, expected.linkFormats.includes(linkMap.format), `link map format ${linkMap.format} is unexpected`);

  const traceEvidence = evidence.runtimeTrace ?? {};
  check(issues, traceEvidence.platform === expected.platform, `trace platform ${traceEvidence.platform} != ${expected.platform}`);
  check(issues, traceEvidence.complete === true, "trace evidence is not complete");
  check(issues, traceEvidence.mainExeMatched === true, "trace main executable is not matched");
  check(issues, traceEvidence.v8Detected === false, "trace evidence flags V8");
  check(issues, traceEvidence.collector?.name === expected.collector, `collector ${traceEvidence.collector?.name} != ${expected.collector}`);
  check(issues, traceEvidence.collector?.hostPlatform === expected.platform, "collector hostPlatform does not match");
  check(issues, traceEvidence.collector?.hostArch === expected.hostArch, "collector hostArch does not match");
  check(issues, traceEvidence.collector?.helperAccounting === expected.helperAccounting, "collector helperAccounting does not match");
  check(issues, traceEvidence.collector?.timedOut === false, "collector timed out");
  check(issues, traceEvidence.collector?.exitCode === 0, "collector exitCode is not zero");
  check(issues, trace.platform === expected.platform, "parsed trace platform does not match");
  check(issues, trace.complete === true, "parsed trace is not complete");
  check(issues, trace.collector.version === "1" || trace.collector.version === "2", "unsupported collector version");

  const traceFileSha = crypto.createHash("sha256").update(fs.readFileSync(tracePath)).digest("hex");
  const traceFileBytes = fs.statSync(tracePath).size;
  let traceDigestBound = false;
  if (typeof traceEvidence.traceSha256 === "string") {
    check(issues, traceEvidence.traceSha256 === traceFileSha, "audit report traceSha256 does not match trace file");
    check(issues, traceEvidence.traceBytes === traceFileBytes, "audit report traceBytes does not match trace file size");
    traceDigestBound = traceEvidence.traceSha256 === traceFileSha && traceEvidence.traceBytes === traceFileBytes;
  } else {
    notes.push("audit report predates traceSha256/traceBytes binding; trace digest was recomputed for this review only");
  }

  const rootTraceProcess = trace.processes.find((proc) => proc.pid === trace.rootPid);
  check(issues, rootTraceProcess?.sha256 === binary.sha256, "trace root digest does not match audited binary");
  check(issues, normalizeTracePathForCompare(rootTraceProcess?.exe ?? "", expected.platform).endsWith(
    expected.platform === "windows" ? "/oxreact-compact.exe" : "/oxreact-compact",
  ), "trace root executable name is not the compact runtime");
  check(issues, trace.processes.length === traceEvidence.processes?.length, "trace process count mismatch");
  check(issues, trace.processes.slice(1).every((proc) => proc.ppid === trace.rootPid || trace.processes.some((parent) => parent.pid === proc.ppid)), "trace process tree is not connected");
  check(issues, traceEvidence.helperCount === traceEvidence.helpers?.length, "helper count mismatch");
  check(issues, trace.processes.length - 1 === traceEvidence.helperCount, "non-root processes do not match helper count");
  check(issues, trace.processes.every((proc) => proc.loadedComplete === true), "process loaded capture is incomplete");
  check(issues, trace.processes.every((proc) => isDigest(proc.sha256)), "process digest is missing");

  const modules = traceEvidence.modules ?? [];
  check(issues, modules.every((module) => module.status === "pass" && module.v8Detected === false), "module inspection has failures");
  const expectedModuleFormat = expected.format;
  for (const module of modules) {
    if (module.kind === "dyld-cache") {
      check(issues, expected.platform === "macos", "dyld-cache module appears on non-macOS trace");
      check(issues, uuidValid(module.uuid), `dyld-cache module lacks UUID: ${module.path}`);
      continue;
    }
    check(issues, module.format === expectedModuleFormat, `module ${module.path} format ${module.format} != ${expectedModuleFormat}`);
    check(issues, archIncludes(module.architecture, expected.hostArch), `module ${module.path} architecture ${module.architecture} != ${expected.hostArch}`);
    check(issues, module.markerScan?.complete === true, `module marker scan incomplete: ${module.path}`);
    check(issues, module.markerScan?.bytesScanned === module.sizeBytes, `module marker scan bytes mismatch: ${module.path}`);
    check(issues, isDigest(module.sha256), `module digest missing: ${module.path}`);
  }
  const traceLoadedPaths = new Map();
  for (const proc of trace.processes) {
    for (const entry of proc.loaded) {
      const key = normalizeTracePathForCompare(entry.path, expected.platform);
      if (!traceLoadedPaths.has(key)) traceLoadedPaths.set(key, entry);
    }
  }
  const reportModuleByPath = new Map();
  for (const module of modules) {
    if (typeof module.path === "string") reportModuleByPath.set(normalizeTracePathForCompare(module.path, expected.platform), module);
    if (typeof module.resolvedPath === "string") reportModuleByPath.set(normalizeTracePathForCompare(module.resolvedPath, expected.platform), module);
  }
  let moduleDigestsVerified = true;
  for (const [key, entry] of traceLoadedPaths) {
    const module = reportModuleByPath.get(key);
    if (!module) {
      check(issues, false, `trace loaded module missing from report modules: ${entry.path}`);
      moduleDigestsVerified = false;
      continue;
    }
    if (module.kind !== entry.kind) {
      check(issues, false, `trace loaded module kind mismatch: ${entry.path}`);
      moduleDigestsVerified = false;
    }
    if (module.sha256 !== entry.sha256) {
      check(issues, false, `trace loaded module digest mismatch: ${entry.path}`);
      moduleDigestsVerified = false;
    }
    if (entry.kind === "dyld-cache" && module.uuid !== entry.uuid) {
      check(issues, false, `trace loaded dyld-cache UUID mismatch: ${entry.path}`);
      moduleDigestsVerified = false;
    }
  }
  let processDigestsVerified = true;
  const traceProcessPaths = new Set();
  for (const proc of trace.processes) {
    const key = normalizeTracePathForCompare(proc.exe, expected.platform);
    traceProcessPaths.add(key);
    const module = reportModuleByPath.get(key);
    if (!module) {
      check(issues, false, "trace process executable missing from report modules");
      processDigestsVerified = false;
      continue;
    }
    if (module.sha256 !== proc.sha256) {
      check(issues, false, `trace process executable digest mismatch: ${proc.exe}`);
      processDigestsVerified = false;
    }
  }
  check(issues, modules.length === traceLoadedPaths.size + [...traceProcessPaths].filter((key) => !traceLoadedPaths.has(key)).length,
    "report module count does not match trace loaded modules and processes");

  const summary = report.summary ?? {};
  check(issues, summary.layerStatus?.rustGraph === "pass" && summary.layerStatus?.binary === "pass" &&
    summary.layerStatus?.imports === "pass" && summary.layerStatus?.linkMap === "pass" &&
    summary.layerStatus?.runtimeTrace === "pass", "summary layerStatus is not all pass");
  check(issues, summary.platform === expected.platform, "summary platform mismatch");
  check(issues, summary.checkedPackages === graph.reachableCount, "summary package count mismatch");
  check(issues, summary.featureClosureVerified === true, "summary feature closure not verified");
  check(issues, summary.checkedProcesses === trace.processes.length, "summary process count mismatch");
  check(issues, summary.helperProcesses === trace.processes.length - 1, "summary helper count mismatch");
  check(issues, summary.checkedModules === modules.length, "summary module count mismatch");
  check(issues, summary.v8Findings === 0, "summary reports v8 findings");
  check(issues, summary.missingEvidence === 0 && summary.errors === 0 && summary.violations === 0, "summary reports failures");

  const sanitizeRawContent = (content) => {
    if (!content || typeof content !== "object") return null;
    const clean = {};
    for (const [key, value] of Object.entries(content)) {
      if (typeof value === "number" || typeof value === "boolean" || value === null) clean[key] = value;
    }
    return clean;
  };
  let rawReview;
  if (trace.collector.version === "2") {
    try {
      const verified = verifyRawCapture(trace, tracePath);
      rawReview = { mode: "bound", verified: verified.verified === true, format: verified.format, bytes: verified.bytes, sha256: verified.sha256, content: sanitizeRawContent(verified.content), issues: [] };
      check(issues, rawReview.verified === true, "raw capture verification failed");
    } catch (error) {
      rawReview = { mode: "bound", verified: false, issues: [error.message] };
      issues.push(`raw capture verification failed: ${error.message}`);
    }
  } else {
    const sidecarPath = tracePath + expected.legacyRawSidecarSuffix;
    try {
      const sidecar = verifyLegacyRawSidecar(trace, sidecarPath, expected.legacyRawFormat);
      rawReview = {
        mode: sidecar.provided ? "legacy-consistent" : "legacy-unbound",
        verified: null,
        bound: false,
        sidecarPresent: sidecar.provided,
        consistent: sidecar.consistent,
        format: sidecar.format ?? expected.legacyRawFormat,
        bytes: sidecar.bytes ?? null,
        sha256: sidecar.sha256 ?? null,
        content: sanitizeRawContent(sidecar.content),
        issues: [],
      };
      if (sidecar.provided) notes.push("collector version 1: conventional raw sidecar is present and content-consistent, but the trace itself has no digest binding to it");
      else notes.push(`collector version 1: no ${expected.legacyRawFormat} raw sidecar was downloaded; raw capture binding unavailable`);
    } catch (error) {
      rawReview = { mode: "legacy-mismatch", verified: false, bound: false, sidecarPresent: true, consistent: false, issues: [error.message] };
      issues.push(`legacy raw sidecar is inconsistent: ${error.message}`);
    }
  }

  const moduleCountsByKind = moduleKindCounts(modules);
  const moduleCountsByFormat = moduleFormatCounts(modules);
  const markerScansComplete = modules.filter((module) => module.kind !== "dyld-cache").every((module) =>
    module.markerScan?.complete === true && module.markerScan?.bytesScanned === module.sizeBytes);
  const moduleAccounting = traceEvidence.moduleAccounting ?? null;
  const processAccounting = traceEvidence.processAccounting ?? null;
  if (moduleAccounting) {
    check(issues, moduleAccounting.processDigestsVerified === processDigestsVerified, "moduleAccounting.processDigestsVerified mismatch");
    check(issues, moduleAccounting.moduleDigestsVerified === moduleDigestsVerified, "moduleAccounting.moduleDigestsVerified mismatch");
    check(issues, moduleAccounting.markerScansComplete === markerScansComplete && markerScansComplete === true, "moduleAccounting.markerScansComplete mismatch");
    check(issues, moduleAccounting.loadedEntries === trace.processes.reduce((sum, proc) => sum + proc.loaded.length, 0), "moduleAccounting.loadedEntries mismatch");
    check(issues, moduleAccounting.uniqueModules === modules.length, "moduleAccounting.uniqueModules mismatch");
  } else {
    notes.push("audit report predates moduleAccounting fields; module coverage and digests were verified directly from the report and trace");
  }
  if (processAccounting) {
    check(issues, processAccounting.processCount === trace.processes.length, "processAccounting.processCount mismatch");
    check(issues, processAccounting.helperCount === trace.processes.length - 1, "processAccounting.helperCount mismatch");
  } else {
    notes.push("audit report predates processAccounting fields; helper accounting was verified directly from the trace and report");
  }

  const sanitized = {
    platformId,
    tracePlatform: expected.platform,
    binary: {
      format: binary.format,
      architecture: binary.architecture,
      bytes: binary.sizeBytes,
      sha256: binary.sha256,
    },
    audit: {
      schema: report.schema,
      milestone: report.milestone,
      package: report.package,
      verdict: report.verdict,
      passed: report.passed === true,
      target: report.target ?? null,
      packages: graph.reachableCount,
      activeFeatures: graph.featureClosure?.activeFeatures ?? [],
      featureClosureVerified: graph.featureClosure?.verified === true,
    },
    linkMap: {
      format: linkMap.format,
      bytesScanned: linkMap.bytesScanned,
      entries: linkMap.entries,
      mappedInputs: linkMap.mappedInputs,
      v8Detected: linkMap.v8Detected === false ? false : true,
    },
    imports: {
      format: imports.format,
      libraries: imports.libraries?.length ?? 0,
      symbolsScanned: imports.symbolsScanned ?? 0,
      v8Detected: imports.v8Detected === false ? false : true,
    },
    runtime: {
      collector: {
        name: trace.collector.name,
        version: trace.collector.version,
        mechanism: trace.collector.mechanism,
        helperAccounting: trace.collector.helperAccounting,
        hostPlatform: trace.collector.hostPlatform,
        hostArch: trace.collector.hostArch,
      },
      processCount: trace.processes.length,
      helperCount: trace.processes.length - 1,
      loadedEntries: trace.processes.reduce((sum, proc) => sum + proc.loaded.length, 0),
      uniqueModules: modules.length,
      moduleCountsByKind,
      moduleCountsByFormat,
      markerBytesScanned: modules.reduce((sum, module) => sum + (module.markerScan?.bytesScanned ?? 0), 0),
      processDigestsVerified,
      moduleDigestsVerified,
      markerScansComplete,
      traceDigestBound,
      rawCapture: rawReview,
    },
    checks: {
      reportConsistent: issues.length === 0,
      binaryBinding: rootTraceProcess?.sha256 === binary.sha256,
      allModulesInspected: modules.every((module) => module.status === "pass" && module.v8Detected === false),
      rawCaptureVerified: rawReview.mode === "bound" ? rawReview.verified === true : rawReview.mode === "legacy-consistent" ? true : null,
    },
    notes,
    issues,
  };
  return sanitized;
}

export function reviewRoot(rootDir, { platformIds = Object.keys(PLATFORM_EXPECTATIONS) } = {}) {
  const platforms = [];
  for (const platformId of platformIds) {
    const dir = path.join(rootDir, platformId);
    if (!fs.existsSync(dir)) throw new Error(`missing platform directory ${dir}`);
    platforms.push(reviewPlatformDir({ dir, platformId }));
  }
  const issues = platforms.flatMap((platform) => platform.issues.map((issue) => `${platform.platformId}: ${issue}`));
  return {
    schema: REVIEW_SCHEMA,
    generatedAt: new Date().toISOString(),
    scope: "Downloaded three-platform M8 V8-exclusion audit reports and runtime load traces; reports and traces are checked for internal consistency without executing binaries. Paths, pids and host-specific details are omitted.",
    limitations: [
      "Current downloaded collectors are version 1. Future version 2 collectors bind the trace to a raw capture sidecar by file name, SHA-256 and byte count, and the parser/auditor verify the sidecar content against process/helper/module accounting. Linux and Windows version 1 sidecars present here were content-checked; no macOS raw dyld log sidecar was downloaded for the version 1 run.",
      "All three downloaded real runs spawned zero helper processes. Helper accounting is fail-closed in the collectors and auditors and is covered by real Linux helper tests plus macOS/Windows host tests; these checks do not claim a real CI helper spawn occurred in the saved artifacts.",
    ],
    summary: {
      platforms: platforms.length,
      allPassing: issues.length === 0,
      reportsPassing: platforms.filter((platform) => platform.audit.passed).length,
      totalProcesses: platforms.reduce((sum, platform) => sum + platform.runtime.processCount, 0),
      totalHelpers: platforms.reduce((sum, platform) => sum + platform.runtime.helperCount, 0),
      totalUniqueModules: platforms.reduce((sum, platform) => sum + platform.runtime.uniqueModules, 0),
      rawCaptureBoundPlatforms: platforms.filter((platform) => platform.runtime.rawCapture.mode === "bound").length,
      legacyRawSidecarConsistentPlatforms: platforms.filter((platform) => platform.runtime.rawCapture.mode === "legacy-consistent").length,
      legacyRawUnboundPlatforms: platforms.filter((platform) => platform.runtime.rawCapture.mode !== "bound" && platform.runtime.rawCapture.mode !== "legacy-consistent").map((platform) => platform.platformId),
    },
    platforms,
    issues,
  };
}

export function formatSummaryMarkdown(review) {
  const lines = [];
  lines.push(`# Three-platform V8-exclusion audit review`);
  lines.push("");
  lines.push(`Schema: \`${review.schema}\``);
  lines.push(`Generated: ${review.generatedAt}`);
  lines.push("");
  lines.push(review.scope);
  lines.push("");
  lines.push(`Result: **${review.summary.allPassing ? "PASS" : "FAIL"}** (${review.summary.reportsPassing}/${review.summary.platforms} reports passing).`);
  lines.push("");
  lines.push("| Platform | Binary | Audit | Packages | Processes / helpers | Modules (kinds) | Marker bytes | Helper accounting | Raw capture |");
  lines.push("| --- | --- | --- | ---: | ---: | --- | ---: | --- | --- |");
  for (const platform of review.platforms) {
    const kinds = Object.entries(platform.runtime.moduleCountsByKind).map(([kind, count]) => `${kind}:${count}`).join(", ");
    const raw = platform.runtime.rawCapture.mode === "bound"
      ? (platform.runtime.rawCapture.verified ? "bound, verified" : "bound, FAILED")
      : platform.runtime.rawCapture.mode === "legacy-consistent"
        ? "v1 trace; sidecar content consistent, not hash-bound"
        : platform.runtime.rawCapture.mode === "legacy-unbound"
          ? "v1 trace; no raw sidecar"
          : "FAILED";
    lines.push(`| ${platform.platformId} | ${platform.binary.format}/${platform.binary.architecture}, ${platform.binary.bytes} B | ${platform.audit.verdict} (${platform.audit.milestone}) | ${platform.audit.packages} | ${platform.runtime.processCount} / ${platform.runtime.helperCount} | ${platform.runtime.uniqueModules} (${kinds}) | ${platform.runtime.markerBytesScanned} | ${platform.runtime.collector.helperAccounting} | ${raw} |`);
  }
  lines.push("");
  lines.push("Checks performed on every platform:");
  lines.push("- Audit report schema/milestone/package/verdict, required evidence, empty violations/missing/errors.");
  lines.push("- Rust graph has no V8 crates/sources; production feature closure verified; binary imports and marker scan clean/complete.");
  lines.push("- Linker map format matches platform and has no V8 inputs/symbols.");
  lines.push("- Trace root digest matches audited binary; process tree connected; helper count matches non-root processes; process and loaded-module digests verified.");
  lines.push("- Every trace process executable and loaded module appears in the inspected module list; module formats/architectures match platform; marker scans cover every module.");
  lines.push("- Collector provenance matches platform/mechanism/helper accounting; trace file digest binding or legacy recomputation checked; raw capture binding or legacy conventional sidecar consistency checked where available.");
  lines.push("");
  if (review.limitations?.length > 0) {
    lines.push("Scope and limitations:");
    for (const limitation of review.limitations) lines.push(`- ${limitation}`);
    lines.push("");
  }
  const notes = review.platforms.flatMap((platform) => platform.notes.map((note) => `- ${platform.platformId}: ${note}`));
  if (notes.length > 0) {
    lines.push("Residual limits / notes:");
    lines.push(...notes);
  }
  if (review.issues.length > 0) {
    lines.push("");
    lines.push("Issues:");
    for (const issue of review.issues) lines.push(`- ${issue}`);
  }
  lines.push("");
  return lines.join("\n");
}

function parseArgs(argv) {
  const options = { root: path.resolve("target/aot/gates"), out: null, md: null, json: false };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--root") options.root = path.resolve(argv[++i] ?? "");
    else if (arg.startsWith("--root=")) options.root = path.resolve(arg.slice("--root=".length));
    else if (arg === "--out") options.out = path.resolve(argv[++i] ?? "");
    else if (arg.startsWith("--out=")) options.out = path.resolve(arg.slice("--out=".length));
    else if (arg === "--md") options.md = path.resolve(argv[++i] ?? "");
    else if (arg.startsWith("--md=")) options.md = path.resolve(arg.slice("--md=".length));
    else if (arg === "--json") options.json = true;
    else if (arg === "--help" || arg === "-h") options.help = true;
    else throw new Error(`unknown option ${arg}`);
  }
  return options;
}

function main(argv = process.argv.slice(2)) {
  let options;
  try {
    options = parseArgs(argv);
  } catch (error) {
    console.error(`audit-review: ${error.message}`);
    return 2;
  }
  if (options.help) {
    console.log("Usage: node scripts/aot/audit-review.mjs [--root <gates-dir>] [--out <summary.json>] [--md <summary.md>] [--json]");
    return 0;
  }
  try {
    const review = reviewRoot(options.root);
    if (options.out) {
      fs.mkdirSync(path.dirname(options.out), { recursive: true });
      fs.writeFileSync(options.out, `${JSON.stringify(review, null, 2)}\n`);
    }
    if (options.md) {
      fs.mkdirSync(path.dirname(options.md), { recursive: true });
      fs.writeFileSync(options.md, formatSummaryMarkdown(review));
    }
    if (options.json) process.stdout.write(`${JSON.stringify(review, null, 2)}\n`);
    else console.log(`audit-review: ${review.summary.allPassing ? "PASS" : "FAIL"} (${review.summary.platforms} platforms, ${review.summary.reportsPassing} passing, ${review.issues.length} issues)`);
    return review.summary.allPassing ? 0 : 1;
  } catch (error) {
    console.error(`audit-review: ${error.message}`);
    return 1;
  }
}

const isDirectRun =
  process.argv[1] &&
  import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href;

if (isDirectRun) process.exitCode = main();

export { main };
