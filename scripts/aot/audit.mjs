#!/usr/bin/env node
// SPDX-License-Identifier: MIT
// V8 exclusion auditor for M2-M8 candidate runtimes (oxreact-compact and
// feature variants). It inspects evidence only: Cargo metadata for the actual
// Rust dependency graph, static binary imports/markers, a matching linker map,
// and a complete runtime load trace that includes helper processes and every
// loaded module. Missing, malformed or inconsistent evidence fails closed.
//
// Usage:
//   node scripts/aot/audit.mjs --package oxreact-compact \
//     --binary target/dist/oxreact-compact \
//     --metadata target/aot/metadata.json \
//     --map target/aot/compact.map \
//     --trace target/aot/trace.json \
//     --milestone M2 [--target <triple>] [--json] [--out report.json]

import { inspectSystemImage } from "./dyld-cache.mjs";
import { verifyRawCapture } from "./audit-raw.mjs";
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

import {
  AuditInputError,
  canonicalPath,
  fileSha256,
  inspectBinaryFile,
  parseCargoMetadata,
  parseLinkMap,
  parseRuntimeTrace,
  sameFilePath,
  TRACE_SCHEMA,
} from "./audit-parse.mjs";

export const AUDIT_SCHEMA = "oxreact-v8-exclusion-audit/1";
export const MILESTONES = Object.freeze(["M2", "M3", "M4", "M5", "M6", "M7", "M8"]);
export const DEFAULT_PACKAGE = "oxreact-compact";
export const DEFAULT_MILESTONE = "M2";

// Every M2-M8 gate carries the V8 exclusion requirement forward: the actual
// Rust graph, static binary imports/markers, a matching link map, and a
// complete runtime load trace (including helper processes) must all be present
// and clean. Later milestones add their own evidence outside this auditor.
export const REQUIRED_EVIDENCE = Object.freeze({
  rustGraph: true,
  featureClosure: true,
  imports: true,
  linkMap: true,
  runtimeTrace: true,
  helpers: true,
});

const BINARY_FORMAT_PLATFORM = Object.freeze({ elf: "linux", macho: "macos", pe: "windows" });
const PLATFORM_BINARY_FORMAT = Object.freeze({ linux: "elf", macos: "macho", windows: "pe" });
const TARGET_ARCH_NAMES = new Map([
  ["x86_64", "x86_64"],
  ["amd64", "x86_64"],
  ["x64", "x86_64"],
  ["aarch64", "aarch64"],
  ["arm64", "aarch64"],
  ["i386", "x86"],
  ["i486", "x86"],
  ["i586", "x86"],
  ["i686", "x86"],
  ["x86", "x86"],
  ["arm", "arm"],
  ["armv7", "arm"],
  ["armv7a", "arm"],
  ["riscv64", "riscv64"],
  ["riscv64gc", "riscv64"],
  ["powerpc64", "powerpc64"],
  ["powerpc64le", "powerpc64"],
  ["s390x", "s390x"],
  ["loongarch64", "loongarch64"],
]);

function parseTargetTriple(value) {
  if (typeof value !== "string" || !value.trim()) return null;
  const triple = value.trim();
  const lower = triple.toLowerCase();
  const archKey = lower.split("-")[0];
  let arch = TARGET_ARCH_NAMES.get(archKey) ?? null;
  if (!arch) {
    for (const [prefix, mapped] of [
      ["aarch64", "aarch64"],
      ["arm64", "aarch64"],
      ["armv7", "arm"],
      ["x86_64", "x86_64"],
      ["riscv64", "riscv64"],
      ["powerpc64", "powerpc64"],
      ["loongarch64", "loongarch64"],
    ]) {
      if (archKey.startsWith(prefix)) {
        arch = mapped;
        break;
      }
    }
  }
  let os = null;
  if (/(?:^|-)(?:linux|android)(?:-|$)/.test(lower)) os = "linux";
  else if (/(?:^|-)darwin(?:-|$)/.test(lower) || lower.includes("apple-darwin")) os = "macos";
  else if (lower.includes("windows")) os = "windows";
  if (!arch || !os) return null;
  return { triple, os, arch };
}

function binaryArchitectures(architecture) {
  if (typeof architecture !== "string") return [];
  return architecture.split(",").map((item) => item.trim()).filter(Boolean).map((item) => TARGET_ARCH_NAMES.get(item) ?? item);
}

class UsageError extends Error {
  constructor(message) {
    super(message);
    this.name = "UsageError";
  }
}

export function normalizeMilestone(value = DEFAULT_MILESTONE) {
  const normalized = String(value).trim().toUpperCase();
  if (!MILESTONES.includes(normalized)) {
    throw new UsageError(`unsupported milestone ${value}; expected one of ${MILESTONES.join(", ")}`);
  }
  return normalized;
}

function recordMissing(report, layer, message) {
  report.missingEvidence.push({ layer, message });
}

function recordError(report, layer, error) {
  const code = error instanceof AuditInputError ? error.code : "invalid-evidence";
  if (code === "missing-file") {
    recordMissing(report, layer, error.message);
    return;
  }
  report.errors.push({ layer, code, message: error.message ?? String(error) });
}

function recordViolation(report, layer, kind, message, details = {}) {
  report.violations.push({ layer, kind, message, ...(Object.keys(details).length ? { details } : {}) });
}

function normalizePathForReport(value) {
  return value ? path.resolve(value) : null;
}

function makeCachedInspector() {
  const cache = new Map();
  return {
    inspect(filePath) {
      const key = canonicalPath(filePath);
      if (cache.has(key)) return cache.get(key);
      const result = inspectBinaryFile(filePath);
      cache.set(key, result);
      return result;
    },
    get(filePath) {
      return cache.get(canonicalPath(filePath)) ?? null;
    },
    clear() {
      cache.clear();
    },
  };
}

function forbiddenDataExecutable(filePath) {
  return /\.(?:so|dll|dylib|exe|sys|lib|a|tbd)(?:\.[0-9]+)*$/i.test(path.basename(filePath));
}

function fileHasExecutableMagic(filePath) {
  let fd;
  try {
    fd = fs.openSync(filePath, "r");
    const magic = Buffer.alloc(4);
    const read = fs.readSync(fd, magic, 0, 4, 0);
    if (read >= 4 && magic[0] === 0x7f && magic[1] === 0x45 && magic[2] === 0x4c && magic[3] === 0x46) return true;
    if (read >= 2 && magic[0] === 0x4d && magic[1] === 0x5a) return true;
    if (read >= 4) {
      const key = magic.toString("hex");
      if (new Set(["cefaedfe", "feedface", "cffaedfe", "feedfacf", "cafebabe", "bebafeca", "cafebabf", "bfbafeca"]).has(key)) {
        return true;
      }
    }
    return false;
  } catch {
    return false;
  } finally {
    if (fd !== undefined) fs.closeSync(fd);
  }
}

function auditTrace(trace, options, mainBinary, inspector, rawCapture = null) {
  const result = {
    violations: [],
    errors: [],
    missing: [],
    evidence: null,
  };
  const expectedModuleFormat = PLATFORM_BINARY_FORMAT[trace.platform] ?? null;
  const expectedModuleArch = trace.collector?.hostArch ?? null;
  const addViolation = (kind, message, details = {}) => {
    result.violations.push({ layer: "runtimeTrace", kind, message, ...(Object.keys(details).length ? { details } : {}) });
  };
  const addError = (error) => {
    const code = error instanceof AuditInputError ? error.code : "invalid-evidence";
    if (code === "missing-file") {
      result.missing.push({ layer: "runtimeTrace", message: error.message });
    } else {
      result.errors.push({ layer: "runtimeTrace", code, message: error.message ?? String(error) });
    }
  };

  const uniqueModules = new Map();
  const violationKeys = new Set();
  let processDigestsVerified = true;
  let moduleDigestsVerified = true;
  let markerScansComplete = true;
  const auditModule = (filePath, kind, context) => {
    const key = canonicalPath(filePath);
    const cacheKey = `${kind === "data" ? "data" : "module"}:${key}`;
    if (uniqueModules.has(cacheKey)) {
      return uniqueModules.get(cacheKey);
    }
    if (kind === "data") {
      let stat;
      try {
        stat = fs.statSync(filePath);
      } catch (error) {
        addError(
          new AuditInputError(
            `missing runtime trace data file ${filePath}: ${error.message}`,
            error?.code === "ENOENT" ? "missing-file" : "unreadable-evidence",
          ),
        );
        const record = {
          path: filePath,
          resolvedPath: key,
          kind: "data",
          status: "invalid",
          skipped: true,
          v8Detected: false,
          error: `cannot stat data file: ${error.message}`,
        };
        uniqueModules.set(cacheKey, record);
        return record;
      }
      if (!stat.isFile()) {
        addError(new AuditInputError(`runtime trace data path is not a regular file: ${filePath}`));
        const record = {
          path: filePath,
          resolvedPath: key,
          kind: "data",
          status: "invalid",
          skipped: true,
          v8Detected: false,
          error: "not a regular file",
        };
        uniqueModules.set(cacheKey, record);
        return record;
      }
      if (forbiddenDataExecutable(filePath) || fileHasExecutableMagic(filePath)) {
        const violationKey = `data-executable:${key}`;
        if (!violationKeys.has(violationKey)) {
          violationKeys.add(violationKey);
          addViolation(
            "loaded-data-is-executable",
            `trace declares executable/library ${filePath} as data in ${context} (fail closed)`,
            { path: filePath, pid: context.pid, role: context.role },
          );
        }
        const record = {
          path: filePath,
          resolvedPath: key,
          kind: "data",
          status: "invalid",
          skipped: true,
          v8Detected: false,
        };
        uniqueModules.set(cacheKey, record);
        return record;
      }
      const record = {
        path: filePath,
        resolvedPath: key,
        kind: "data",
        status: "pass",
        skipped: true,
        v8Detected: false,
      };
      uniqueModules.set(cacheKey, record);
      return record;
    }
    try {
      const audit = inspector.inspect(filePath);
      const scanComplete =
        audit.markerScan.complete === true &&
        audit.markerScan.bytesScanned === audit.sizeBytes &&
        typeof audit.sha256 === "string";
      const record = {
        path: filePath,
        resolvedPath: key,
        kind,
        status: audit.v8Detected || !scanComplete ? "fail" : "pass",
        skipped: false,
        format: audit.format,
        architecture: audit.architecture,
        stripped: audit.stripped,
        sizeBytes: audit.sizeBytes,
        sha256: audit.sha256,
        markerScanComplete: scanComplete,
        v8Detected: audit.v8Detected,
        findings: audit.v8Findings.slice(0, 16).map((finding) => {
          const copy = { ...finding };
          if (typeof copy.context === "string") copy.context = copy.context.slice(0, 120);
          return copy;
        }),
        imports: {
          v8Libraries: audit.imports.v8Libraries.slice(0, 8),
          v8Symbols: audit.imports.v8Symbols.slice(0, 8),
        },
        markerScan: {
          complete: audit.markerScan.complete,
          bytesScanned: audit.markerScan.bytesScanned,
          findings: audit.markerScan.findings.slice(0, 8),
        },
      };
      if (!scanComplete) {
        markerScansComplete = false;
        const scanKey = `marker-scan-incomplete:${key}`;
        if (!violationKeys.has(scanKey)) {
          violationKeys.add(scanKey);
          addViolation(
            "marker-scan-incomplete",
            `binary marker scan for ${filePath} did not cover every byte (${audit.markerScan.bytesScanned}/${audit.sizeBytes})`,
            { path: filePath, bytesScanned: audit.markerScan.bytesScanned, sizeBytes: audit.sizeBytes },
          );
        }
      }
      if (expectedModuleFormat && audit.format !== expectedModuleFormat) {
        record.status = "fail";
        const formatKey = `module-format:${key}:${audit.format}`;
        if (!violationKeys.has(formatKey)) {
          violationKeys.add(formatKey);
          addViolation(
            "trace-module-format-mismatch",
            `module ${filePath} has format ${audit.format} but trace platform ${trace.platform} expects ${expectedModuleFormat}`,
            { path: filePath, format: audit.format, expectedFormat: expectedModuleFormat, pid: context.pid, role: context.role },
          );
        }
      }
      if (expectedModuleArch && audit.architecture && !binaryArchitectures(audit.architecture).includes(expectedModuleArch)) {
        record.status = "fail";
        const archKey = `module-arch:${key}:${audit.architecture}`;
        if (!violationKeys.has(archKey)) {
          violationKeys.add(archKey);
          addViolation(
            "trace-module-architecture-mismatch",
            `module ${filePath} has architecture ${audit.architecture} which does not include trace host architecture ${expectedModuleArch}`,
            { path: filePath, architecture: audit.architecture, expectedArch: expectedModuleArch, pid: context.pid, role: context.role },
          );
        }
      }
      uniqueModules.set(cacheKey, record);
      if (record.v8Detected) {
        for (const finding of audit.v8Findings.slice(0, 8)) {
          const findingKey = `${key}:${finding.source}:${finding.marker ?? finding.name ?? finding.reason ?? ""}`;
          if (violationKeys.has(findingKey)) continue;
          violationKeys.add(findingKey);
          const detail =
            finding.source === "binary-marker"
              ? `${finding.marker} at offset ${finding.offset}`
              : finding.source === "import-library"
                ? `${finding.name} (${finding.reason})`
                : `${finding.name} (${finding.reason})`;
          addViolation(
            `v8-${finding.source}`,
            `V8 ${finding.source} detected in ${context.role} module ${filePath}: ${detail}`,
            {
              processPid: context.pid,
              processRole: context.role,
              path: filePath,
              ...finding,
            },
          );
        }
      }
      return record;
    } catch (error) {
      addError(error);
      const record = {
        path: filePath,
        resolvedPath: key,
        kind,
        status: "invalid",
        skipped: false,
        v8Detected: false,
        error: error.message ?? String(error),
      };
      uniqueModules.set(cacheKey, record);
      return record;
    }
  };

  if (mainBinary) {
    const expectedPlatform = BINARY_FORMAT_PLATFORM[mainBinary.format];
    if (expectedPlatform && trace.platform !== expectedPlatform) {
      addViolation(
        "trace-platform-mismatch",
        `runtime trace platform ${trace.platform} does not match audited binary format ${mainBinary.format} (expected ${expectedPlatform})`,
        { tracePlatform: trace.platform, binaryFormat: mainBinary.format, expectedPlatform },
      );
    }
    const hostArch = trace.collector.hostArch;
    if (mainBinary.architecture && !binaryArchitectures(mainBinary.architecture).includes(hostArch)) {
      addViolation(
        "trace-architecture-mismatch",
        `runtime trace collector host architecture ${hostArch} does not match audited binary architecture ${mainBinary.architecture}`,
        { traceArch: hostArch, binaryArch: mainBinary.architecture },
      );
    }
  }
  if (trace.collector.exitCode !== 0) {
    addViolation(
      "trace-exit-nonzero",
      `runtime trace collector recorded nonzero exit code ${trace.collector.exitCode}`,
      { exitCode: trace.collector.exitCode },
    );
  }
  if (trace.rootProcess.exitCode !== 0) {
    addViolation(
      "trace-root-exit-nonzero",
      `runtime trace root process exited with code ${trace.rootProcess.exitCode}`,
      { exitCode: trace.rootProcess.exitCode },
    );
  }
  if (trace.collector.exitCode !== trace.rootProcess.exitCode) {
    addViolation(
      "trace-exit-mismatch",
      `runtime trace collector exit code ${trace.collector.exitCode} does not match root process exit code ${trace.rootProcess.exitCode}`,
      { collectorExitCode: trace.collector.exitCode, processExitCode: trace.rootProcess.exitCode },
    );
  }
  if (!sameFilePath(trace.collector.resolvedCommand0, trace.rootProcess.resolvedExe)) {
    addViolation(
      "trace-command-mismatch",
      `runtime trace collector command ${trace.collector.resolvedCommand0} does not match root executable ${trace.rootProcess.resolvedExe}`,
      { command: trace.collector.command, traceExe: trace.rootProcess.resolvedExe },
    );
  }

  const rootProcess = trace.rootProcess;
  let mainExeMatched = null;
  if (mainBinary) {
    const pathMatches = sameFilePath(rootProcess.resolvedExe, options.binary);
    const traceDigest = rootProcess.sha256 ? rootProcess.sha256.toLowerCase() : null;
    const binaryDigest = mainBinary.sha256 ? mainBinary.sha256.toLowerCase() : null;
    const digestMatches = traceDigest && binaryDigest ? traceDigest === binaryDigest : false;
    if (!pathMatches) {
      addViolation(
        "trace-main-mismatch",
        `trace root executable ${rootProcess.resolvedExe} does not match audited binary ${path.resolve(options.binary)}`,
        { tracePath: rootProcess.resolvedExe, binaryPath: normalizePathForReport(options.binary) },
      );
    }
    if (!binaryDigest) {
      addViolation(
        "trace-digest-unverifiable",
        "audited binary digest is unavailable because the full binary scan did not complete",
        { traceDigest, binaryPath: normalizePathForReport(options.binary) },
      );
    } else if (!digestMatches) {
      addViolation(
        "trace-digest-mismatch",
        `main process digest ${traceDigest} in trace does not match audited binary digest ${binaryDigest}`,
        { tracePath: rootProcess.resolvedExe, binaryPath: normalizePathForReport(options.binary) },
      );
    }
    mainExeMatched = pathMatches && digestMatches;
  }

  const processes = [];
  const modules = [];
  let modulesSkippedData = 0;
  let dataExecutableInvalid = false;

  const processRecords = new Map();
  for (const proc of trace.processes) {
    const role = proc.pid === trace.rootPid ? "main" : proc.role;
    const exeAudit = auditModule(proc.resolvedExe, "executable", {
      pid: proc.pid,
      role,
      source: "process-exe",
    });
    if (!exeAudit.sha256 || !proc.sha256 || proc.sha256.toLowerCase() !== exeAudit.sha256.toLowerCase()) {
      processDigestsVerified = false;
      if (exeAudit.sha256 && proc.sha256) {
        addViolation(
          "trace-process-digest-mismatch",
          `process executable digest in trace for ${proc.exe} does not match inspected file`,
          { pid: proc.pid, path: proc.exe, traceDigest: proc.sha256, actualDigest: exeAudit.sha256 },
        );
      } else {
        addViolation(
          "trace-process-digest-unverifiable",
          `process executable digest in trace for ${proc.exe} could not be verified`,
          { pid: proc.pid, path: proc.exe },
        );
      }
    }
    let loadedStatus = "pass";
    const loaded = [];
    for (const entry of proc.loaded) {
      if (entry.kind === "data") {
        const dataRecord = auditModule(entry.resolvedPath, "data", {
          pid: proc.pid,
          role,
          source: "loaded",
        });
        modulesSkippedData++;
        if (dataRecord.status !== "pass") {
          loadedStatus = "fail";
          dataExecutableInvalid = true;
        }
        loaded.push({ path: entry.path, resolvedPath: entry.resolvedPath, kind: "data", status: dataRecord.status });
        continue;
      }
      if (entry.kind === "dyld-cache") {
        try {
          const cacheKey = JSON.stringify(["dyld-cache", entry.path, entry.uuid]);
          const record = uniqueModules.get(cacheKey) ?? {
            path: entry.path, resolvedPath: entry.path, kind: entry.kind,
            ...inspectSystemImage(entry.path, entry.uuid),
          };
          record.status = record.v8Detected ? "fail" : "pass";
          uniqueModules.set(cacheKey, record);
          const digestMatches = entry.sha256 === record.sha256;
          if (!digestMatches) moduleDigestsVerified = false;
          if (record.v8Detected || !digestMatches) {
            addViolation("dyld-image", "unexpected dyld image content: " + entry.path, { findings: record.findings });
            loadedStatus = "fail";
          }
          loaded.push(record);
        } catch (error) {
          moduleDigestsVerified = false;
          addError(error);
          loadedStatus = "fail";
        }
        continue;
      }
      const record = auditModule(entry.resolvedPath, entry.kind, {
        pid: proc.pid,
        role,
        source: "loaded",
      });
      if (record.status !== "pass") loadedStatus = "fail";
      if (record.sha256 && entry.sha256 && entry.sha256.toLowerCase() !== record.sha256.toLowerCase()) {
        moduleDigestsVerified = false;
        addViolation(
          "trace-module-digest-mismatch",
          `loaded module digest in trace for ${entry.path} does not match inspected file`,
          { path: entry.path, traceDigest: entry.sha256, actualDigest: record.sha256 },
        );
        loadedStatus = "fail";
      } else if (!record.sha256 || !entry.sha256) {
        moduleDigestsVerified = false;
        addViolation(
          "trace-module-digest-unverifiable",
          `loaded module digest in trace for ${entry.path} could not be verified`,
          { path: entry.path },
        );
        loadedStatus = "fail";
      }
      loaded.push({
        path: entry.path,
        resolvedPath: entry.resolvedPath,
        kind: entry.kind,
        status: record.status,
        format: record.format ?? null,
        v8Detected: record.v8Detected === true,
      });
    }
    const processRecord = {
      pid: proc.pid,
      ppid: proc.ppid,
      role,
      state: proc.state,
      exe: proc.exe,
      resolvedExe: proc.resolvedExe,
      loadedComplete: true,
      loadedCount: proc.loaded.length,
      loadedSkippedData: proc.loaded.filter((entry) => entry.kind === "data").length,
      exeStatus: exeAudit.status,
      exeV8Detected: exeAudit.v8Detected === true,
      loadedStatus,
      argv: proc.argv,
      sha256: proc.sha256,
    };
    processRecords.set(proc.pid, processRecord);
    processes.push(processRecord);
  }
  for (const moduleRecord of uniqueModules.values()) {
    modules.push(moduleRecord);
  }
  modules.sort((a, b) => a.resolvedPath.localeCompare(b.resolvedPath));

  const helpers = processes.filter((proc) => proc.role === "helper");
  const anyV8 =
    processes.some((proc) => proc.exeV8Detected) ||
    modules.some((moduleRecord) => moduleRecord.v8Detected);
  const loadedEntries = trace.processes.reduce((sum, proc) => sum + proc.loaded.length, 0);
  const moduleFormats = {};
  for (const moduleRecord of modules) {
    if (moduleRecord.skipped) continue;
    const format = moduleRecord.format ?? "unknown";
    moduleFormats[format] = (moduleFormats[format] ?? 0) + 1;
  }
  const moduleAccounting = {
    processes: processes.length,
    helpers: helpers.length,
    loadedEntries,
    uniqueModules: modules.length,
    inspectedBinaryModules: modules.filter((record) => !record.skipped && record.kind !== "dyld-cache").length,
    dyldCacheImages: modules.filter((record) => record.kind === "dyld-cache").length,
    dataEntriesSkipped: modulesSkippedData,
    processDigestsVerified,
    moduleDigestsVerified,
    markerScansComplete,
    moduleFormats,
  };
  const anyFailure =
    anyV8 ||
    mainExeMatched === false ||
    dataExecutableInvalid ||
    !processDigestsVerified ||
    !moduleDigestsVerified ||
    !markerScansComplete ||
    processes.some((proc) => proc.exeStatus !== "pass" || proc.loadedStatus !== "pass") ||
    modules.some((moduleRecord) => moduleRecord.status !== "pass") ||
    result.violations.length > 0 ||
    result.errors.length > 0 ||
    result.missing.length > 0;

  result.evidence = {
    provided: true,
    status: anyFailure ? "fail" : "pass",
    path: normalizePathForReport(options.trace),
    schema: trace.schema,
    platform: trace.platform,
    target: trace.target ?? null,
    collector: trace.collector ?? null,
    collectorVersion: trace.collector?.version ?? null,
    collectorAccounting: trace.collector?.accounting ?? null,
    rawCapture: rawCapture ?? null,
    complete: trace.complete,
    rootPid: trace.rootPid,
    mainExeMatched,
    processes,
    helpers,
    helperCount: helpers.length,
    processAccounting: {
      rootPid: trace.rootPid,
      processCount: processes.length,
      helperCount: helpers.length,
      helperPids: helpers.map((proc) => proc.pid),
      helperAccounting: trace.collector?.helperAccounting ?? null,
    },
    modules,
    modulesSkippedData,
    moduleAccounting,
    v8Detected: anyV8,
  };
  return result;
}

export function runAudit(options = {}) {
  const milestone = normalizeMilestone(options.milestone ?? DEFAULT_MILESTONE);
  const packageName = options.packageName ?? options.package ?? DEFAULT_PACKAGE;
  const binaryPath = options.binary ?? null;
  const metadataPath = options.metadata ?? options.cargoMetadata ?? null;
  const linkMapPath = options.linkMap ?? options.map ?? null;
  const tracePath = options.trace ?? options.runtimeTrace ?? null;
  const target = options.target ?? null;

  if (typeof packageName !== "string" || !packageName.trim()) {
    throw new UsageError("package name must be a non-empty string");
  }

  const report = {
    schema: AUDIT_SCHEMA,
    milestone,
    package: packageName,
    target,
    verdict: "fail",
    passed: false,
    requiredEvidence: { ...REQUIRED_EVIDENCE },
    evidence: {},
    violations: [],
    missingEvidence: [],
    errors: [],
    summary: {},
  };
  const inspector = makeCachedInspector();

  // 1. Actual Rust dependency graph.
  let graph = null;
  if (!metadataPath) {
    report.evidence.rustGraph = { provided: false, status: "missing" };
    recordMissing(report, "rustGraph", "cargo metadata not provided (--metadata)");
  } else {
    try {
      graph = parseCargoMetadata(metadataPath, packageName, {
        noDefaultFeatures: options.noDefaultFeatures === true || options.no_default_features === true,
        features: options.features ?? options.expectedFeatures,
        forbidFeatures: options.forbidFeatures ?? options.forbiddenFeatures,
      });
      const closureViolations = graph.featureClosure?.violations ?? [];
      report.evidence.rustGraph = {
        provided: true,
        status: graph.v8Detected || closureViolations.length > 0 ? "fail" : "pass",
        path: normalizePathForReport(metadataPath),
        ...graph,
      };
      for (const crate of graph.v8Crates) {
        recordViolation(
          report,
          "rustGraph",
          "v8-crate",
          `resolved Rust graph reaches V8 crate ${crate.name}@${crate.version ?? "?"} via ${crate.chain.join(" -> ")}`,
          crate,
        );
      }
      for (const source of graph.v8Sources) {
        recordViolation(
          report,
          "rustGraph",
          "v8-source",
          `resolved Rust package ${source.name} comes from a rusty_v8 source tree: ${source.path}`,
          source,
        );
      }
      for (const violation of closureViolations) {
        recordViolation(report, "rustGraph", "feature-closure", violation.message, {
          code: violation.code,
          ...(violation.details ?? {}),
        });
      }
    } catch (error) {
      report.evidence.rustGraph = {
        provided: true,
        status: error instanceof AuditInputError && error.code === "missing-file" ? "missing" : "invalid",
        path: normalizePathForReport(metadataPath),
        error: error.message ?? String(error),
      };
      recordError(report, "rustGraph", error);
    }
  }

  // 2. Binary marker scan and import table. The binary is never executed.
  let mainBinary = null;
  if (!binaryPath) {
    report.evidence.binary = { provided: false, status: "missing" };
    report.evidence.imports = { provided: false, status: "missing" };
    recordMissing(report, "imports", "binary artifact not provided (--binary)");
  } else {
    try {
      mainBinary = inspector.inspect(binaryPath);
      const markerFail = mainBinary.markerScan.findings.length > 0;
      const importFail =
        mainBinary.imports.v8Libraries.length > 0 || mainBinary.imports.v8Symbols.length > 0;
      report.evidence.binary = {
        provided: true,
        status: markerFail ? "fail" : "pass",
        path: normalizePathForReport(binaryPath),
        format: mainBinary.format,
        architecture: mainBinary.architecture,
        bits: mainBinary.bits,
        endian: mainBinary.endian,
        stripped: mainBinary.stripped,
        sizeBytes: mainBinary.sizeBytes,
        sha256: mainBinary.sha256,
        markerScan: mainBinary.markerScan,
        v8Detected: markerFail,
        error: null,
      };
      report.evidence.imports = {
        provided: true,
        status: importFail ? "fail" : "pass",
        path: normalizePathForReport(binaryPath),
        format: mainBinary.format,
        libraries: mainBinary.imports.libraries,
        symbolsScanned: mainBinary.imports.symbolsScanned,
        v8Libraries: mainBinary.imports.v8Libraries,
        v8Symbols: mainBinary.imports.v8Symbols,
        v8Detected: importFail,
        error: null,
      };
      for (const finding of mainBinary.markerScan.findings) {
        recordViolation(
          report,
          "binary",
          "v8-binary-marker",
          `V8 marker ${finding.marker} found in binary at offset ${finding.offset}`,
          finding,
        );
      }
      for (const entry of mainBinary.imports.v8Libraries) {
        recordViolation(
          report,
          "imports",
          "v8-import-library",
          `binary imports V8-bearing library ${entry.name} (${entry.reason})`,
          entry,
        );
      }
      for (const entry of mainBinary.imports.v8Symbols) {
        recordViolation(
          report,
          "imports",
          "v8-import-symbol",
          `binary imports V8 symbol ${entry.name} (${entry.reason})`,
          entry,
        );
      }
    } catch (error) {
      const status = error instanceof AuditInputError && error.code === "missing-file" ? "missing" : "invalid";
      report.evidence.binary = {
        provided: true,
        status,
        path: normalizePathForReport(binaryPath),
        error: error.message ?? String(error),
      };
      report.evidence.imports = {
        provided: true,
        status,
        path: normalizePathForReport(binaryPath),
        error: error.message ?? String(error),
      };
      recordError(report, "imports", error);
    }
  }

  // 3. Linker map.
  if (!linkMapPath) {
    report.evidence.linkMap = { provided: false, status: "missing" };
    recordMissing(report, "linkMap", "linker map not provided (--map/--link-map)");
  } else {
    try {
      const mapResult = parseLinkMap(linkMapPath);
      report.evidence.linkMap = {
        provided: true,
        status: mapResult.v8Detected ? "fail" : "pass",
        path: normalizePathForReport(linkMapPath),
        ...mapResult,
        error: null,
      };
      for (const finding of mapResult.findings) {
        recordViolation(
          report,
          "linkMap",
          `v8-${finding.kind}`,
          `link map line ${finding.line} contains V8 ${finding.kind === "map-input" ? "input" : "symbol"}: ${finding.match}`,
          { line: finding.line, kind: finding.kind, match: finding.match, lineText: finding.lineText },
        );
      }
    } catch (error) {
      report.evidence.linkMap = {
        provided: true,
        status: error instanceof AuditInputError && error.code === "missing-file" ? "missing" : "invalid",
        path: normalizePathForReport(linkMapPath),
        error: error.message ?? String(error),
      };
      recordError(report, "linkMap", error);
    }
  }

  // 4. Complete runtime load trace, including helper processes and modules.
  if (!tracePath) {
    report.evidence.runtimeTrace = { provided: false, status: "missing" };
    recordMissing(report, "runtimeTrace", "runtime load trace not provided (--trace)");
  } else {
    try {
      const trace = parseRuntimeTrace(tracePath);
      const rawCapture = verifyRawCapture(trace, tracePath);
      const traceResult = auditTrace(trace, { binary: binaryPath, trace: tracePath }, mainBinary, inspector, rawCapture);
      traceResult.evidence.traceSha256 = fileSha256(tracePath);
      traceResult.evidence.traceBytes = fs.statSync(tracePath).size;
      report.evidence.runtimeTrace = traceResult.evidence;
      report.violations.push(...traceResult.violations);
      report.errors.push(...traceResult.errors);
      report.missingEvidence.push(...traceResult.missing);
    } catch (error) {
      report.evidence.runtimeTrace = {
        provided: true,
        status: error instanceof AuditInputError && error.code === "missing-file" ? "missing" : "invalid",
        path: normalizePathForReport(tracePath),
        error: error.message ?? String(error),
        schema: TRACE_SCHEMA,
      };
      recordError(report, "runtimeTrace", error);
    }
  }

  // 4b. Cross-target binding: if a target triple is claimed (on the command
  // line or in the trace), it must agree with the binary format/architecture
  // and the trace platform. Unrecognised triples fail closed.
  const claimedTarget = typeof target === "string" && target.trim() ? target.trim() : null;
  const targetInfo = claimedTarget ? parseTargetTriple(claimedTarget) : null;
  if (claimedTarget && !targetInfo) {
    recordViolation(report, "target", "unrecognized-target", `unrecognized target triple ${JSON.stringify(claimedTarget)}`);
  }
  const traceEvidence = report.evidence.runtimeTrace;
  const traceTarget = typeof traceEvidence?.target === "string" ? traceEvidence.target.trim() : null;
  const traceTargetInfo = traceTarget ? parseTargetTriple(traceTarget) : null;
  if (traceTarget && !traceTargetInfo) {
    recordViolation(report, "target", "unrecognized-trace-target", `runtime trace carries unrecognized target triple ${JSON.stringify(traceTarget)}`);
  }
  if (targetInfo && traceTargetInfo && targetInfo.triple !== traceTargetInfo.triple) {
    recordViolation(
      report,
      "target",
      "target-trace-mismatch",
      `runtime trace target ${traceTargetInfo.triple} does not match requested target ${targetInfo.triple}`,
      { requestedTarget: targetInfo.triple, traceTarget: traceTargetInfo.triple },
    );
  }
  const effectiveTarget = targetInfo ?? traceTargetInfo;
  if (effectiveTarget && report.evidence.runtimeTrace?.provided) {
    const binaryFormat = report.evidence.binary?.format ?? null;
    const expectedFormat = { linux: "elf", macos: "macho", windows: "pe" }[effectiveTarget.os];
    if (binaryFormat && expectedFormat && binaryFormat !== expectedFormat) {
      recordViolation(
        report,
        "target",
        "target-format-mismatch",
        `target ${effectiveTarget.triple} expects ${expectedFormat} but audited binary is ${binaryFormat}`,
        { target: effectiveTarget.triple, expectedFormat, binaryFormat },
      );
    }
    const binaryArch = report.evidence.binary?.architecture ?? null;
    if (binaryArch && !binaryArchitectures(binaryArch).includes(effectiveTarget.arch)) {
      recordViolation(
        report,
        "target",
        "target-architecture-mismatch",
        `target ${effectiveTarget.triple} expects architecture ${effectiveTarget.arch} but audited binary is ${binaryArch}`,
        { target: effectiveTarget.triple, expectedArch: effectiveTarget.arch, binaryArch },
      );
    }
    if (traceEvidence.platform && traceEvidence.platform !== effectiveTarget.os) {
      recordViolation(
        report,
        "target",
        "target-platform-mismatch",
        `target ${effectiveTarget.triple} expects trace platform ${effectiveTarget.os} but trace platform is ${traceEvidence.platform}`,
        { target: effectiveTarget.triple, expectedPlatform: effectiveTarget.os, tracePlatform: traceEvidence.platform },
      );
    }
  }

  const layerStatus = {
    rustGraph: report.evidence.rustGraph?.status ?? "missing",
    binary: report.evidence.binary?.status ?? "missing",
    imports: report.evidence.imports?.status ?? "missing",
    linkMap: report.evidence.linkMap?.status ?? "missing",
    runtimeTrace: report.evidence.runtimeTrace?.status ?? "missing",
  };
  const requiredLayers = ["rustGraph", "imports", "linkMap", "runtimeTrace"];
  const allRequiredPass =
    requiredLayers.every((layer) => layerStatus[layer] === "pass") &&
    layerStatus.binary !== "fail" &&
    layerStatus.binary !== "invalid" &&
    layerStatus.binary !== "missing";
  const passed =
    allRequiredPass &&
    report.missingEvidence.length === 0 &&
    report.violations.length === 0 &&
    report.errors.length === 0;
  report.passed = passed;
  report.verdict = passed ? "pass" : "fail";

  const v8Findings =
    report.violations.filter((violation) => violation.kind.startsWith("v8-")).length;
  report.summary = {
    layerStatus,
    platform: traceEvidence?.platform ?? null,
    checkedPackages: graph ? graph.reachableCount : 0,
    featureClosureVerified: graph ? graph.featureClosure?.verified === true : false,
    checkedProcesses: Array.isArray(traceEvidence?.processes) ? traceEvidence.processes.length : 0,
    helperProcesses: Array.isArray(traceEvidence?.helpers) ? traceEvidence.helpers.length : 0,
    checkedModules: Array.isArray(traceEvidence?.modules) ? traceEvidence.modules.length : 0,
    v8Findings,
    missingEvidence: report.missingEvidence.length,
    errors: report.errors.length,
    violations: report.violations.length,
  };
  return report;
}

export function formatHumanReport(report) {
  const lines = [];
  lines.push(`V8 exclusion audit (${report.milestone}) for ${report.package}: ${report.verdict.toUpperCase()}`);
  if (report.target) lines.push(`target: ${report.target}`);
  for (const layer of ["rustGraph", "binary", "imports", "linkMap", "runtimeTrace"]) {
    const section = report.evidence[layer];
    let detail = "";
    if (layer === "rustGraph" && section?.provided && section.status !== "missing" && section.status !== "invalid") {
      detail = ` (${section.reachableCount} packages)`;
    } else if (layer === "binary" && section?.provided && section.format) {
      detail = ` (${section.format}${section.stripped ? ", stripped" : ""}${section.sizeBytes !== undefined ? `, ${section.sizeBytes} bytes` : ""})`;
    } else if (layer === "imports" && section?.provided && Array.isArray(section.libraries)) {
      detail = ` (${section.libraries.length} libraries)`;
    } else if (layer === "runtimeTrace" && section?.provided && Array.isArray(section.processes)) {
      detail = ` (${section.processes.length} processes, ${section.helperCount ?? 0} helpers, ${section.modules?.length ?? 0} modules)`;
    }
    const status = String(section?.status ?? "missing").toUpperCase();
    lines.push(`  ${layer}: ${status}${detail}${section?.error ? ` — ${section.error}` : ""}`);
  }
  if (report.missingEvidence.length > 0) {
    lines.push("Missing evidence:");
    for (const item of report.missingEvidence) lines.push(`  - [${item.layer}] ${item.message}`);
  }
  if (report.errors.length > 0) {
    lines.push("Errors:");
    for (const item of report.errors) lines.push(`  - [${item.layer}] ${item.code}: ${item.message}`);
  }
  if (report.violations.length > 0) {
    lines.push("V8 exclusion violations:");
    for (const item of report.violations) lines.push(`  - [${item.layer}] ${item.kind}: ${item.message}`);
  }
  return lines.join("\n");
}

function parseArgs(argv) {
  const options = {
    packageName: DEFAULT_PACKAGE,
    milestone: DEFAULT_MILESTONE,
    target: null,
    binary: null,
    metadata: null,
    linkMap: null,
    trace: null,
    featureClosure: false,
    features: [],
    forbidFeatures: [],
    out: null,
    json: false,
    help: false,
  };
  const takeValue = (index, arg, inlineValue) => {
    if (inlineValue !== undefined) return [inlineValue, index];
    if (index + 1 >= argv.length) throw new UsageError(`missing value for ${arg}`);
    return [argv[index + 1], index + 1];
  };
  for (let i = 0; i < argv.length; i++) {
    const arg = argv[i];
    if (!arg.startsWith("-") || arg === "-") throw new UsageError(`unexpected argument: ${arg}`);
    const eq = arg.indexOf("=");
    const flag = eq === -1 ? arg : arg.slice(0, eq);
    const inlineValue = eq === -1 ? undefined : arg.slice(eq + 1);
    switch (flag) {
      case "--help":
      case "-h":
        options.help = true;
        break;
      case "--json":
        options.json = true;
        break;
      case "--package": {
        const [value, next] = takeValue(i, flag, inlineValue);
        options.packageName = value;
        i = next;
        break;
      }
      case "--milestone": {
        const [value, next] = takeValue(i, flag, inlineValue);
        options.milestone = value;
        i = next;
        break;
      }
      case "--target": {
        const [value, next] = takeValue(i, flag, inlineValue);
        options.target = value;
        i = next;
        break;
      }
      case "--binary": {
        const [value, next] = takeValue(i, flag, inlineValue);
        options.binary = value;
        i = next;
        break;
      }
      case "--metadata":
      case "--cargo-metadata": {
        const [value, next] = takeValue(i, flag, inlineValue);
        options.metadata = value;
        i = next;
        break;
      }
      case "--map":
      case "--link-map":
      case "--linkmap": {
        const [value, next] = takeValue(i, flag, inlineValue);
        options.linkMap = value;
        i = next;
        break;
      }
      case "--trace":
      case "--runtime-trace": {
        const [value, next] = takeValue(i, flag, inlineValue);
        options.trace = value;
        i = next;
        break;
      }
      case "--no-default-features":
        options.noDefaultFeatures = true;
        break;
      case "--features": {
        const [value, next] = takeValue(i, flag, inlineValue);
        options.features.push(value);
        i = next;
        break;
      }
      case "--features-file":
        throw new UsageError("--features-file is not supported; pass --features <csv>");
      case "--forbid-features":
      case "--forbidden-features": {
        const [value, next] = takeValue(i, flag, inlineValue);
        options.forbidFeatures.push(value);
        i = next;
        break;
      }
      case "--out": {
        const [value, next] = takeValue(i, flag, inlineValue);
        options.out = value;
        i = next;
        break;
      }
      default:
        throw new UsageError(`unknown option: ${flag}`);
    }
  }
  return options;
}

function usageText() {
  return `Usage: node scripts/aot/audit.mjs [options]

V8 exclusion audit for Oxreact M2-M8 candidate runtimes (oxreact-compact).

Options:
  --package <name>     Cargo package to audit (default: ${DEFAULT_PACKAGE})
  --binary <path>      Candidate executable or runtime to inspect statically
  --metadata <path>    JSON from: cargo metadata --format-version 1 --locked
  --map <path>         Linker map matching the audited binary (alias: --link-map)
  --trace <path>       Complete normalized runtime load trace JSON (schema ${TRACE_SCHEMA})
  --milestone <M2-M8>  Milestone gate being checked (default: ${DEFAULT_MILESTONE})
  --target <triple>    Optional target triple checked against binary, trace and report
  --no-default-features
                       Require the production feature closure to exclude the
                       package default feature (for the window-only image)
  --features <csv>     Expected active features (with --no-default-features,
                       the complete allowed feature set)
  --forbid-features <csv>
                       Fail if any listed feature is active
  --json               Print the JSON report to stdout
  --out <path>         Write the JSON report to <path>
  -h, --help           Show this help

Exit codes: 0 pass, 1 V8 exclusion failure (including missing/invalid evidence), 2 usage error.`;
}

function writeReportOut(outPath, report) {
  const resolved = path.resolve(outPath);
  fs.mkdirSync(path.dirname(resolved), { recursive: true });
  fs.writeFileSync(resolved, `${JSON.stringify(report, null, 2)}\n`);
}

function main(argv = process.argv.slice(2)) {
  let options;
  try {
    options = parseArgs(argv);
  } catch (error) {
    if (error instanceof UsageError) {
      console.error(`audit: ${error.message}`);
      console.error("Run node scripts/aot/audit.mjs --help for usage.");
      return 2;
    }
    throw error;
  }
  if (options.help) {
    console.log(usageText());
    return 0;
  }
  let report;
  try {
    report = runAudit(options);
  } catch (error) {
    if (error instanceof UsageError) {
      console.error(`audit: ${error.message}`);
      return 2;
    }
    throw error;
  }
  if (options.out) writeReportOut(options.out, report);
  if (options.json) {
    process.stdout.write(`${JSON.stringify(report, null, 2)}\n`);
  } else {
    console.log(formatHumanReport(report));
  }
  return report.passed ? 0 : 1;
}

const isDirectRun =
  process.argv[1] &&
  import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href;

if (isDirectRun) {
  process.exitCode = main();
}

export { UsageError };
