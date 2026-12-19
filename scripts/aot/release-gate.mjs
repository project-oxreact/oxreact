#!/usr/bin/env node
// SPDX-License-Identifier: MIT
// Evaluate the M8 release gate from collected evidence: paired build evidence,
// smoke/negative tests, rollback rehearsal, V8-exclusion audit, compatibility
// matrix, M0/paired benchmark report, accessibility evidence, per-feature
// claims, and production artifact signing. Evaluation is fail-closed: absent
// or incomplete evidence yields `blocked`, a failing check yields `fail`, and
// only complete passing evidence yields `pass`. This script never promotes,
// publishes or modifies release outputs.

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { checkDesktopEvidence } from "./release-desktop.mjs";
import { buildDesktopSizeReport } from "./desktop-size.mjs";

import {
  DEFAULT_PLATFORMS,
  REQUIRED_SIGNING_CASES,
  SCHEMA,
  assertOutputFile,
  hostPlatformId,
  parseArgs,
  readJsonFile,
  repoRoot,
  sha256Buffer,
  sha256File,
  usageLine,
  validateDescriptor,
  writeJsonAtomic,
} from "./release-lib.mjs";

const CLI_SPEC = {
  "evidence-dir": { type: "string" },
  evidence: { type: "string", multiple: true },
  smoke: { type: "string", multiple: true },
  rollback: { type: "string", multiple: true },
  audit: { type: "string", multiple: true },
  matrix: { type: "string", multiple: true },
  benchmark: { type: "string", multiple: true },
  accessibility: { type: "string", multiple: true },
  traces: { type: "string", multiple: true },
  signing: { type: "string", multiple: true },
  feature: { type: "string", multiple: true },
  claim: { type: "string", multiple: true },
  platforms: { type: "string" },
  "run-dir": { type: "string", multiple: true },
  "previous-run-dir": { type: "string", multiple: true },
  "required-clean-runs": { type: "number" },
  out: { type: "string" },
  mode: { type: "string" },
  json: { type: "boolean" },
  "generated-at": { type: "string" },
};

const REQUIRED_SMOKE_POSITIVE = [
  "descriptor",
  "source-pack-eval",
  "bytecode-pack-eval",
  "reference-screenshot",
  "compact-bytecode-screenshot",
];
const REQUIRED_SMOKE_NEGATIVE = [
  "negative-missing-pack",
  "negative-truncated-pack",
  "negative-wrong-magic",
  "negative-corrupt-header",
  "negative-truncated-tail",
  "negative-bytecode-truncated",
  "negative-invalid-viewport",
  "negative-descriptor-exclusive",
  "negative-unknown-option",
  "negative-appended-corrupt",
];
const REQUIRED_ROLLBACK_CASES = [
  "initial-smoke",
  "update-apply",
  "update-smoke",
  "rollback-restore",
  "rollback-smoke",
  "update-failure-keeps-previous",
  "corrupt-update-rejected",
  "staging-cleanup",
];
const MATRIX_REQUIRED_LANES = [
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
];
const REACT_VERSIONS = ["18.3.1", "19.0.0", "19.3.1"];
const KNOWN_FEATURES = ["precalculation", "uiir", "compiled-roots"];
const BENCHMARK_ABSOLUTE_KEYS = ["startup", "typing", "pan", "memoryWarm", "packedSize"];
const BENCHMARK_RELATIVE_KEYS = ["startupCold", "startupWarm", "typingP95", "panOnTime", "memoryWarm"];
const BENCHMARK_REQUIRED_SIZE_FIXTURES = ["counter", "virtual-list", "excalidraw"];
const TRACE_REQUIRED_FIXTURES = ["counter", "conditional-counter", "virtual-list", "interaction-a11y"];
const REQUIRED_CLEAN_RUNS = 2;

/** Canonicalize platform labels from harnesses (`macos-arm64` -> `darwin-arm64`). */
export function normalizePlatformId(value) {
  if (typeof value !== "string") return null;
  const trimmed = value.trim().toLowerCase();
  if (!trimmed) return null;
  const dash = trimmed.lastIndexOf("-");
  if (dash <= 0 || dash === trimmed.length - 1) return null;
  const rawOs = trimmed.slice(0, dash);
  const rawArch = trimmed.slice(dash + 1);
  const os = { macos: "darwin", osx: "darwin", darwin: "darwin", windows: "win32", win: "win32", win32: "win32", linux: "linux" }[rawOs];
  const arch = { x64: "x64", x86_64: "x64", amd64: "x64", arm64: "arm64", aarch64: "arm64", x86: "x86", ia32: "x86" }[rawArch];
  return os && arch ? `${os}-${arch}` : null;
}

function normalizeRequiredPlatforms(platforms) {
  if (!platforms) return [...DEFAULT_PLATFORMS];
  const values = Array.isArray(platforms)
    ? platforms
    : String(platforms).split(",").map((value) => value.trim()).filter(Boolean);
  const normalized = [];
  for (const value of values) {
    const id = normalizePlatformId(value);
    if (!id) throw new Error(`unrecognized required platform ${JSON.stringify(value)}`);
    if (!normalized.includes(id)) normalized.push(id);
  }
  if (normalized.length === 0) throw new Error("at least one platform must be required");
  return normalized;
}

function reportPlatformId(report) {
  return normalizePlatformId(report?.platform) ??
    normalizePlatformId(report?.environment?.platformId) ??
    null;
}

function failingReportStatus(report) {
  if (!report || typeof report !== "object") return { positive: false, fail: false, blocked: false };
  const status = typeof report.status === "string" ? report.status.toLowerCase() : null;
  const verdict = typeof report.verdict === "string" ? report.verdict.toLowerCase() : null;
  const ok = report.ok;
  const fail = ok === false ||
    ["fail", "failing", "invalid", "error"].includes(status) ||
    ["fail", "failing", "invalid", "error"].includes(verdict);
  const blocked = !fail && (
    ["blocked", "missing-evidence", "inconclusive", "skipped", "pending"].includes(status) ||
    ["blocked", "missing-evidence", "inconclusive", "skipped", "pending"].includes(verdict)
  );
  const positive = ok === true || ["pass", "passing", "passed"].includes(status) || ["pass", "passing", "passed"].includes(verdict);
  return { positive, fail, blocked };
}

function gateStatusOutcome(status, label) {
  const normalized = typeof status === "string" ? status.toLowerCase() : "";
  if (["pass", "passed", "passing"].includes(normalized)) return "pass";
  if (["fail", "failed", "failing", "invalid", "error"].includes(normalized)) return "fail";
  if (["missing", "missing-evidence", "blocked", "inconclusive", "skipped", "pending"].includes(normalized)) return "blocked";
  return "fail";
}

function statusRank(status) {
  return { pass: 0, "not-claimed": 0, blocked: 1, fail: 2 }[status] ?? 2;
}

class Criterion {
  constructor(id, category, title) {
    this.id = id;
    this.category = category;
    this.title = title;
    this.failures = [];
    this.missing = [];
    this.details = [];
    this.evidence = [];
    this.informational = [];
  }
  pass(detail, evidence) {
    if (detail) this.details.push(detail);
    if (evidence) this.evidence.push(evidence);
    return this;
  }
  fail(detail, evidence) {
    if (detail) this.failures.push(detail);
    if (evidence) this.evidence.push(evidence);
    return this;
  }
  block(detail, evidence) {
    if (detail) this.missing.push(detail);
    if (evidence) this.evidence.push(evidence);
    return this;
  }
  check(condition, failDetail, missingDetail = failDetail) {
    if (condition) return true;
    return missingDetail ? this.fail(failDetail) : this.fail(failDetail);
  }
  note(detail) {
    this.informational.push(detail);
    return this;
  }
  get status() {
    if (this.failures.length > 0) return "fail";
    if (this.missing.length > 0) return "blocked";
    return "pass";
  }
  toJson() {
    return {
      id: this.id,
      category: this.category,
      title: this.title,
      status: this.status,
      details: this.details,
      failures: this.failures,
      missingEvidence: this.missing,
      evidence: this.evidence,
      informational: this.informational,
    };
  }
}

function fileInfo(filePath) {
  return { path: path.resolve(filePath), size: fs.statSync(filePath).size, sha256: sha256File(filePath) };
}

function safeLoadJson(filePath, label, failures = null) {
  try {
    const info = fileInfo(filePath);
    const json = readJsonFile(filePath);
    return { ok: true, path: info.path, info, json };
  } catch (error) {
    if (failures) failures.push(`${label}: ${error.message}`);
    return { ok: false, path: path.resolve(filePath), error: error.message };
  }
}

function discoverUnder(dir, names) {
  const found = [];
  if (!dir || !fs.existsSync(dir)) return found;
  for (const name of names) {
    const candidate = path.join(dir, name);
    if (fs.existsSync(candidate) && fs.statSync(candidate).isFile()) {
      found.push(path.resolve(candidate));
    }
  }
  return found;
}

function uniquePaths(paths) {
  return [...new Set(paths.map((entry) => path.resolve(entry)))];
}

function collectReportSet({ explicit, dir, platformDirs, standaloneNames, label }) {
  const files = [];
  for (const file of explicit ?? []) files.push(path.resolve(file));
  if (dir) {
    for (const pattern of standaloneNames) {
      const candidate = path.join(dir, pattern);
      if (fs.existsSync(candidate) && fs.statSync(candidate).isFile()) files.push(path.resolve(candidate));
      else if (pattern.includes("*")) {
        const base = path.dirname(candidate);
        const match = path.basename(candidate).replace(/[.+?^${}()|[\]\\]/g, "\\$&").replace(/\*/g, ".*");
        if (fs.existsSync(base)) {
          const regex = new RegExp(`^${match}$`);
          for (const name of fs.readdirSync(base)) {
            if (regex.test(name)) {
              const full = path.join(base, name);
              if (fs.statSync(full).isFile()) files.push(path.resolve(full));
            }
          }
        }
      }
    }
    for (const entry of platformDirs) {
      for (const name of standaloneNames) {
        if (name.includes("*")) continue;
        const candidate = path.join(entry.dir, name);
        if (fs.existsSync(candidate) && fs.statSync(candidate).isFile()) files.push(path.resolve(candidate));
      }
    }
  }
  return { files: uniquePaths(files), label };
}

function discoverPlatformDir(dir) {
  if (!dir || !fs.existsSync(dir) || !fs.statSync(dir).isDirectory()) return [];
  const entries = [];
  for (const name of fs.readdirSync(dir).sort()) {
    const full = path.join(dir, name);
    if (!fs.statSync(full).isDirectory()) continue;
    const record = { dir: full, name };
    for (const kind of ["evidence", "smoke", "rollback"]) {
      const candidate = path.join(full, `${kind}.json`);
      if (fs.existsSync(candidate) && fs.statSync(candidate).isFile()) record[kind] = path.resolve(candidate);
    }
    if (record.evidence || record.smoke || record.rollback) entries.push(record);
  }
  return entries;
}

function resolveEvidenceInputs(options) {
  const dir = options["evidence-dir"] ? path.resolve(options["evidence-dir"]) : null;
  const platformDirs = discoverPlatformDir(dir);
  const byPlatform = { evidence: new Map(), smoke: new Map(), rollback: new Map() };
  const errors = [];

  for (const kind of ["evidence", "smoke", "rollback"]) {
    const explicit = uniquePaths(options[kind] ?? []);
    const discovered = platformDirs.map((entry) => entry[kind]).filter(Boolean);
    const all = uniquePaths([...explicit, ...discovered]);
    for (const file of all) {
      let json = null;
      try {
        json = readJsonFile(file);
      } catch (error) {
        errors.push(`${kind} report ${file}: ${error.message}`);
        byPlatform[kind].set(`invalid:${file}`, { file, error: error.message });
        continue;
      }
      const platform = typeof json?.platform === "string" ? json.platform : null;
      if (!platform) {
        errors.push(`${kind} report ${file} has no platform field`);
        byPlatform[kind].set(`invalid:${file}`, { file, json, error: "missing platform field" });
        continue;
      }
      if (byPlatform[kind].has(platform)) {
        errors.push(`duplicate ${kind} report for platform ${platform}: ${byPlatform[kind].get(platform).file} and ${file}`);
        byPlatform[kind].set(platform, { file, json, duplicate: true });
      } else {
        byPlatform[kind].set(platform, { file, json });
      }
    }
  }
  const audits = collectReportSet({
    explicit: options.audit,
    dir,
    platformDirs,
    standaloneNames: ["audit.json", "audit-*.json"],
    label: "audit",
  }).files;
  const matrices = collectReportSet({
    explicit: options.matrix,
    dir,
    platformDirs,
    standaloneNames: ["matrix.json", "matrix-report.json", "matrix-*.json"],
    label: "matrix",
  }).files;
  const benchmarks = collectReportSet({
    explicit: options.benchmark,
    dir,
    platformDirs,
    standaloneNames: ["benchmark.json", "benchmark-report.json", "benchmark-*/report.json", "benchmark/report.json"],
    label: "benchmark",
  }).files;
  const accessibility = collectReportSet({
    explicit: options.accessibility,
    dir,
    platformDirs,
    standaloneNames: ["accessibility.json", "accessibility-report.json"],
    label: "accessibility",
  }).files;
  const traces = collectReportSet({
    explicit: options.traces,
    dir,
    platformDirs,
    standaloneNames: ["traces-source.json", "traces-bytecode.json", "traces.json", "traces-*.json"],
    label: "traces",
  }).files;
  const signing = collectReportSet({
    explicit: options.signing,
    dir,
    platformDirs,
    standaloneNames: ["signing.json", "signing-report.json"],
    label: "signing",
  }).files;
  const features = collectReportSet({
    explicit: options.feature,
    dir,
    platformDirs,
    standaloneNames: ["feature-*.json", "features/*.json", "features/*/*.json"],
    label: "feature",
  }).files.filter(file => path.basename(file) !== "feature-claims.json");
  return { dir, platformDirs, byPlatform, audits, matrices, benchmarks, accessibility, traces, signing, features, errors };
}

// Count runs from original harness records, never the time or location of
// this evaluation. Fingerprint observations separately from their timestamps.
const RUN_STAGES = ["build", "smoke", "rollback", "source", "bytecode", "matrix", "benchmark"];

function recordStage(evidence, stage, report, observations) {
  if (!evidence || !report) return;
  const stages = evidence.stages;
  if (Object.hasOwn(stages, stage)) {
    stages[stage] = null; // Multiple reports cannot establish which run was measured.
    return;
  }
  const generatedAt = report.generatedAt;
  const time = typeof generatedAt === "string" ? Date.parse(generatedAt) : NaN;
  const valid = Number.isFinite(time) && new Date(time).toISOString() === generatedAt;
  const digest = Array.isArray(observations) && observations.some(value => Number.isFinite(value) && value > 0)
    ? sha256Buffer(JSON.stringify(observations)) : null;
  stages[stage] = { generatedAt: valid ? generatedAt : null, digest };
}

function validateEvidencePlatform(criterion, platform, entry) {
  if (!entry) {
    criterion.block(`missing paired build evidence for ${platform}`);
    return null;
  }
  if (entry.error) {
    criterion.fail(`${platform} evidence unreadable: ${entry.error}`);
    return null;
  }
  if (entry.duplicate) {
    criterion.fail(`${platform} has duplicate evidence reports`);
    return null;
  }
  const report = entry.json;
  const pathInfo = fileInfo(entry.file);
  criterion.evidence.push(pathInfo);
  if (report.schema !== SCHEMA.evidence) {
    criterion.fail(`${platform} evidence has schema ${JSON.stringify(report.schema)}, expected ${SCHEMA.evidence}`);
    return null;
  }
  if (report.platform !== platform) {
    criterion.fail(`${platform} evidence is labeled ${JSON.stringify(report.platform)}`);
  }
  if (report.ok !== true) {
    criterion.fail(`${platform} evidence reports ok=false: ${(report.errors ?? []).join("; ")}`);
  }
  const compact = report.artifacts?.compact;
  const reference = report.artifacts?.reference;
  const digest = (value) => typeof value === "string" && /^[0-9a-f]{64}$/.test(value);
  if (!digest(compact?.artifact?.sha256) || !digest(reference?.artifact?.sha256)) {
    criterion.fail(`${platform} evidence lacks a valid compact or reference artifact digest`);
    return null;
  }
  if (compact && reference && compact.artifact.sha256 === reference.artifact.sha256) {
    criterion.fail(`${platform} compact and reference binaries share SHA-256 ${compact.artifact.sha256}`);
  }
  if (compact) {
    if (compact.formatMatchesHost !== true) criterion.fail(`${platform} compact executable format does not match host`);
    if (compact.expectedBuildCommand !== "cargo build --profile dist -p oxreact-compact --bin oxreact-compact") {
      criterion.fail(`${platform} compact evidence does not name the required dist build command`);
    }
    const descriptor = compact.descriptor?.descriptor;
    if (!descriptor) {
      criterion.fail(`${platform} compact evidence lacks --aot-descriptor output`);
    } else {
      const validation = validateDescriptor(descriptor, {
        expectedArch: compact.format?.arch,
        expectedOs: platform.startsWith("win") ? "windows" : platform.startsWith("darwin") ? "macos" : "linux",
      });
      if (!validation.ok) criterion.fail(`${platform} descriptor invalid: ${validation.errors.join("; ")}`);
    }
    if (compact.descriptor?.ok !== true) criterion.fail(`${platform} descriptor command did not succeed`);
  }
  if (reference) {
    if (reference.formatMatchesHost !== true) criterion.fail(`${platform} reference executable format does not match host`);
    if (reference.expectedBuildCommand !== "cargo build --profile dist -p oxreact-host --bin oxreact-runtime") {
      criterion.fail(`${platform} reference evidence does not name the required dist build command`);
    }
    if (reference.versionCheck?.ok !== true) criterion.fail(`${platform} reference --version check failed`);
  }
  const revision = report.source?.gitRevision;
  if (typeof revision !== "string" || !/^[0-9a-f]{7,40}$/.test(revision)) criterion.fail(`${platform} evidence has no valid git revision`);
  for (const lockName of ["Cargo.lock", "package-lock.json", "rust-toolchain.toml"]) {
    const lock = report.source?.lockfiles?.[lockName];
    if (lock?.present !== true || !digest(lock.sha256)) criterion.fail(`${platform} evidence is missing ${lockName} digest`);
  }
  for (const check of report.checks ?? []) {
    if (check.ok === false) criterion.fail(`${platform} evidence check ${check.id} failed: ${check.detail}`);
  }
  if (Array.isArray(report.errors) && report.errors.length > 0) {
    criterion.fail(`${platform} evidence errors: ${report.errors.join("; ")}`);
  }
  return {
    report,
    stages: {},
    file: entry.file,
    platform,
    compactSha: compact?.artifact?.sha256 ?? null,
    referenceSha: reference?.artifact?.sha256 ?? null,
    gitRevision: revision ?? null,
    cargoLockSha: report.source?.lockfiles?.["Cargo.lock"]?.sha256 ?? null,
    packageLockSha: report.source?.lockfiles?.["package-lock.json"]?.sha256 ?? null,
    rustToolchainSha: report.source?.lockfiles?.["rust-toolchain.toml"]?.sha256 ?? null,
    descriptor: compact?.descriptor?.descriptor ?? null,
  };
}

function validateSmokePlatform(criterion, platform, entry, evidence) {
  if (!entry) {
    criterion.block(`missing smoke report for ${platform}`);
    return;
  }
  if (entry.error) {
    criterion.fail(`${platform} smoke report unreadable: ${entry.error}`);
    return;
  }
  if (entry.duplicate) {
    criterion.fail(`${platform} has duplicate smoke reports`);
    return;
  }
  const report = entry.json;
  criterion.evidence.push(fileInfo(entry.file));
  if (report.schema !== SCHEMA.smoke) {
    criterion.fail(`${platform} smoke schema is ${JSON.stringify(report.schema)}`);
    return;
  }
  if (report.platform !== platform) criterion.fail(`${platform} smoke report is labeled ${JSON.stringify(report.platform)}`);
  if (!report.inputs?.compact?.sha256) {
    criterion.block(`${platform} smoke report is not bound to a compact artifact digest`);
  } else if (evidence?.compactSha && report.inputs.compact.sha256 !== evidence.compactSha) {
    criterion.fail(`${platform} smoke compact digest does not match evidence`);
  }
  if (!report.inputs?.reference?.sha256) {
    criterion.block(`${platform} smoke report is not bound to a reference artifact digest`);
  } else if (evidence?.referenceSha && report.inputs.reference.sha256 !== evidence.referenceSha) {
    criterion.fail(`${platform} smoke reference digest does not match evidence`);
  }
  const cases = new Map((report.cases ?? []).map((item) => [item.id, item]));
  const failed = (report.cases ?? []).filter((item) => item.status === "fail");
  const skippedRequired = (report.cases ?? []).filter((item) => item.required && item.status === "skipped");
  if (failed.length > 0) criterion.fail(`${platform} smoke failed cases: ${failed.map((item) => item.id).join(", ")}`);
  if (skippedRequired.length > 0) criterion.block(`${platform} smoke skipped required cases: ${skippedRequired.map((item) => item.id).join(", ")}`);
  if (report.ok !== true) criterion.block(`${platform} smoke report ok is not true`);
  if (report.complete !== true) criterion.block(`${platform} smoke report is incomplete`);
  if (report.summary?.failed !== 0) criterion.fail(`${platform} smoke summary reports ${report.summary?.failed} failed`);
  if (report.summary?.skipped !== 0) criterion.block(`${platform} smoke summary reports ${report.summary?.skipped} skipped`);
  for (const id of REQUIRED_SMOKE_POSITIVE) {
    const item = cases.get(id);
    if (!item) criterion.block(`${platform} smoke is missing required positive case ${id}`);
    else if (item.status !== "pass") criterion.block(`${platform} smoke positive case ${id} is ${item.status}`);
    if (item && (item.timedOut || item.signal !== null)) criterion.fail(`${platform} smoke case ${id} timed out or crashed`);
  }
  for (const id of REQUIRED_SMOKE_NEGATIVE) {
    const item = cases.get(id);
    if (!item) criterion.block(`${platform} smoke is missing required negative case ${id}`);
    else if (item.status !== "pass") criterion.block(`${platform} smoke negative case ${id} is ${item.status}`);
    if (item && (item.timedOut || item.signal !== null)) criterion.fail(`${platform} smoke negative case ${id} timed out or crashed`);
  }
  const source = cases.get("source-pack-eval");
  if (source?.status === "pass" && source?.observed?.bytecodeManifest === true) {
    criterion.fail(`${platform} source-pack-eval unexpectedly carried a bytecode manifest`);
  }
  const bytecode = cases.get("bytecode-pack-eval");
  if (bytecode?.status === "pass" && bytecode?.observed?.bytecodeManifest !== true) {
    criterion.fail(`${platform} bytecode-pack-eval did not exercise a bytecode manifest`);
  }
  if (report.screenshots?.dimensionsMatch !== true) {
    criterion.block(`${platform} smoke screenshots lack matching dimensions or were not produced`);
  }
  if (report.options?.noGpu === true) criterion.block(`${platform} smoke ran with --no-gpu`);
  criterion.pass(`${platform}: ${report.summary?.passed ?? 0} smoke/negative cases passed`, report.summary ?? null);
}

function validateRollbackPlatform(criterion, platform, entry, evidence) {
  if (!entry) {
    criterion.block(`missing rollback report for ${platform}`);
    return;
  }
  if (entry.error) {
    criterion.fail(`${platform} rollback report unreadable: ${entry.error}`);
    return;
  }
  if (entry.duplicate) {
    criterion.fail(`${platform} has duplicate rollback reports`);
    return;
  }
  const report = entry.json;
  criterion.evidence.push(fileInfo(entry.file));
  if (report.schema !== SCHEMA.rollback) {
    criterion.fail(`${platform} rollback schema is ${JSON.stringify(report.schema)}`);
    return;
  }
  if (report.platform !== platform) criterion.fail(`${platform} rollback report is labeled ${JSON.stringify(report.platform)}`);
  if (!report.inputs?.compact?.sha256) {
    criterion.block(`${platform} rollback report is not bound to a compact artifact digest`);
  } else if (evidence?.compactSha && report.inputs.compact.sha256 !== evidence.compactSha) {
    criterion.fail(`${platform} rollback compact digest does not match evidence`);
  }
  if (report.artifacts?.reference) {
    if (!report.inputs?.reference?.sha256) {
      criterion.block(`${platform} rollback report is not bound to a reference artifact digest`);
    } else if (evidence?.referenceSha && report.inputs.reference.sha256 !== evidence.referenceSha) {
      criterion.fail(`${platform} rollback reference digest does not match evidence`);
    }
  }
  const cases = new Map((report.cases ?? []).map((item) => [item.id, item]));
  const failed = (report.cases ?? []).filter((item) => item.status === "fail");
  const skippedRequired = (report.cases ?? []).filter((item) => item.required && item.status === "skipped");
  if (failed.length > 0) criterion.fail(`${platform} rollback failed cases: ${failed.map((item) => item.id).join(", ")}`);
  if (skippedRequired.length > 0) criterion.block(`${platform} rollback skipped required cases: ${skippedRequired.map((item) => item.id).join(", ")}`);
  if (report.ok !== true) criterion.block(`${platform} rollback report ok is not true`);
  if (report.complete !== true) criterion.block(`${platform} rollback report is incomplete`);
  if (report.summary?.failed !== 0) criterion.fail(`${platform} rollback summary reports failure`);
  if (report.summary?.skipped !== 0) criterion.block(`${platform} rollback summary reports skipped cases`);
  if (report.cleanup?.workDirRemoved !== true) criterion.fail(`${platform} rollback disposable workspace cleanup was not confirmed`);
  for (const artifactName of ["compact", "reference"]) {
    if (artifactName === "reference" && !report.artifacts?.reference) continue;
    const artifact = report.artifacts?.[artifactName];
    if (!artifact) {
      criterion.block(`${platform} rollback lacks ${artifactName} artifact evidence`);
      continue;
    }
    if (artifact.passed !== true) criterion.fail(`${platform} rollback ${artifactName} rehearsal did not pass`);
    if (artifact.restoredMatchesPrevious !== true) criterion.fail(`${platform} rollback ${artifactName} did not restore the previous fixture byte-for-byte`);
    if (artifact.noStaleStaging !== true) criterion.fail(`${platform} rollback ${artifactName} left staging entries`);
    for (const id of REQUIRED_ROLLBACK_CASES) {
      const fullId = `${artifactName}:${id}`;
      const item = cases.get(fullId);
      if (!item) criterion.block(`${platform} rollback is missing case ${fullId}`);
      else if (item.status !== "pass") criterion.block(`${platform} rollback case ${fullId} is ${item.status}`);
    }
  }
  for (const id of REQUIRED_SIGNING_CASES) {
    const item = cases.get(id);
    if (!item) criterion.block(`${platform} rollback is missing required signing case ${id}`);
    else if (item.status !== "pass") criterion.block(`${platform} rollback signing case ${id} is ${item.status}`);
    if (item && (item.timedOut || item.signal)) criterion.fail(`${platform} rollback signing case ${id} timed out or crashed`);
  }
  const signing = report.signedFixture;
  const observed = signing?.observed ?? null;
  const tamperKeys = ["artifact", "manifest", "signature", "wrongKey", "wrongApp", "wrongVersion", "wrongTarget"];
  const missingTamper = tamperKeys.filter((key) => observed?.tamperChecks?.[key] !== true);
  if (signing?.status === "pass" && observed?.ephemeralKeyRemoved === true && observed?.signatureVerified === true) {
    if (missingTamper.length > 0) {
      criterion.fail(`${platform} signed fixture did not confirm tamper rejection for: ${missingTamper.join(", ")}`);
    } else if (
      observed?.signedInstall?.restoredMatchesInitial !== true ||
      observed?.signedInstall?.tamperRejectedBeforeInstall !== true ||
      observed?.signedInstall?.noStaleStaging !== true ||
      typeof observed?.signedInstall?.runtime !== "string"
    ) {
      criterion.fail(`${platform} signed install/update/rollback rehearsal evidence is incomplete`);
    } else {
      criterion.pass(`${platform}: ephemeral ML-DSA-65 signing, tamper rejection and signed ${observed.signedInstall.runtime} install/update/rollback validated`, observed);
    }
  } else if (signing?.status === "fail") {
    criterion.fail(`${platform} ephemeral signed fixture failed: ${signing.detail}`);
  } else {
    criterion.block(`${platform} ephemeral signed fixture was not executed`);
  }
  criterion.pass(`${platform}: rollback restoration and failure injection passed`, report.summary ?? null);
}

function validateAudit(criterion, auditFiles, requiredPlatforms, evidenceByPlatform) {
  if (auditFiles.length === 0) {
    criterion.block("no V8-exclusion audit report supplied (audit.mjs --milestone M8 report per platform)");
    return;
  }
  const coverage = new Map();
  for (const file of auditFiles) {
    const loaded = safeLoadJson(file, "audit report", criterion.failures);
    if (!loaded.ok) continue;
    const report = loaded.json;
    criterion.evidence.push(loaded.info);
    if (report.schema !== "oxreact-v8-exclusion-audit/1") {
      criterion.fail(`${file}: unexpected audit schema ${JSON.stringify(report.schema)}`);
      continue;
    }
    if (report.milestone !== "M8") criterion.fail(`${file}: audit milestone is ${report.milestone}, expected M8`);
    if (report.package !== "oxreact-compact") criterion.fail(`${file}: audit package is ${report.package}`);
    if (report.passed !== true || report.verdict !== "pass") {
      const detail = [
        ...(report.blockers ?? []),
        ...(report.errors ?? []).map((item) => `${item.layer}: ${item.message}`),
        ...(report.violations ?? []).map((item) => `${item.layer}: ${item.message}`),
        ...(report.missingEvidence ?? []).map((item) => `${item.layer}: ${item.message}`),
      ].join("; ");
      criterion.fail(`${file}: V8 exclusion audit failed (verdict=${report.verdict}) ${detail}`);
      continue;
    }
    if (!Array.isArray(report.missingEvidence) || report.missingEvidence.length > 0) criterion.fail(`${file}: audit has missing evidence`);
    if (!Array.isArray(report.violations) || report.violations.length > 0) criterion.fail(`${file}: audit has V8 violations`);
    if (!Array.isArray(report.errors) || report.errors.length > 0) criterion.fail(`${file}: audit has errors`);
    for (const key of ["rustGraph", "imports", "linkMap", "runtimeTrace", "helpers"]) {
      if (report.requiredEvidence?.[key] !== true) {
        criterion.fail(`${file}: audit required evidence ${key} is not satisfied`);
      }
    }
    for (const [key, value] of Object.entries(report.requiredEvidence ?? {})) {
      if (value !== true) criterion.fail(`${file}: audit required evidence ${key} is not satisfied`);
    }
    if (report.evidence?.binary?.v8Detected !== false) {
      criterion.fail(`${file}: audit binary evidence does not confirm v8Detected=false`);
    }
    if (typeof report.summary?.v8Findings === "number" && report.summary.v8Findings !== 0) {
      criterion.fail(`${file}: audit summary reports ${report.summary.v8Findings} V8 finding(s)`);
    }
    const sha = report.evidence?.binary?.sha256 ?? null;
    const platform = requiredPlatforms.find((name) => evidenceByPlatform.get(name)?.compactSha === sha);
    if (!platform) {
      criterion.fail(`${file}: audited binary digest ${JSON.stringify(sha)} does not match any required platform compact binary`);
      continue;
    }
    if (!coverage.has(platform)) coverage.set(platform, []);
    coverage.get(platform).push(file);
    criterion.pass(`${platform}: audit ${report.target ?? "sat"} passed with ${report.summary?.checkedPackages ?? "?"} packages, ${report.summary?.checkedProcesses ?? "?"} processes, ${report.summary?.helperProcesses ?? "?"} helpers`);
  }
  for (const platform of requiredPlatforms) {
    if (!coverage.has(platform)) criterion.block(`no passing M8 V8-exclusion audit matches the compact binary for ${platform}`);
  }
}

const MATRIX_LANE_OWNERS = Object.freeze({
  "react-inventory": "react",
  "wpt-dom": "react",
  "wpt-ui": "react",
  "wpt-canvas": "react",
  "wpt-scrollbars": "react",
  "react-apps": "apps",
  "interactive-apps": "apps",
  "library-apps": "apps",
  "workbench": "apps",
  "frames": "apps",
  "excalidraw": "excal",
  negatives: "negatives",
});

function matrixGatePrefix(text) {
  const match = String(text ?? "").match(/^\s*([A-Za-z0-9_-]+)\s*:/);
  if (!match) return null;
  const key = match[1];
  if (MATRIX_LANE_OWNERS[key]) return key;
  if (["accessibility", "accessibilityAndInput", "accessibility-and-input"].includes(key)) return key;
  return null;
}

function evidenceStatusDetail(report) {
  const parts = [];
  for (const item of report?.firstDivergences ?? []) {
    if (typeof item === "string") parts.push(item);
    else if (item && typeof item === "object") {
      parts.push([item.fixtureId, item.comparison, item.kind, item.checkpoint, item.detail].filter(Boolean).join("/"));
    }
  }
  for (const item of report?.failures ?? []) if (typeof item === "string") parts.push(item);
  return parts.filter(Boolean).slice(0, 4).join("; ");
}

function validateAccessibilityReport(a11y, state, {
  file,
  report,
  platformHint = null,
  locationPlatform = null,
  evidenceByPlatform,
  requiredPlatforms,
  embedded = false,
}) {
  if (!report || typeof report !== "object" || Array.isArray(report)) {
    a11y.fail(`${file}: accessibility evidence is not a JSON object`);
    state.failed = true;
    return;
  }
  const rawPlatform = report.platform ?? report.environment?.platformId ?? platformHint;
  const platform = normalizePlatformId(rawPlatform) ?? normalizePlatformId(platformHint);
  if (!platform) {
    a11y.block(`${file}: accessibility evidence has no recognized platform identifier`);
    return;
  }
  if (locationPlatform && normalizePlatformId(locationPlatform) !== platform) {
    a11y.fail(`${file}: accessibility evidence platform ${JSON.stringify(rawPlatform ?? platform)} is in the ${locationPlatform} evidence directory`);
    state.failed = true;
    return;
  }
  if (platformHint && normalizePlatformId(platformHint) !== platform) {
    a11y.fail(`${file}: accessibility evidence platform ${JSON.stringify(rawPlatform ?? platform)} does not match ${JSON.stringify(platformHint)}`);
    state.failed = true;
    return;
  }
  if (!requiredPlatforms.includes(platform)) {
    a11y.fail(`${file}: accessibility evidence platform ${JSON.stringify(rawPlatform ?? platform)} is not a required platform`);
    state.failed = true;
    return;
  }
  state.attempted?.add(platform);
  let bindingBlocked = false;
  let bindingFailed = false;
  const expected = evidenceByPlatform.get(platform) ?? null;
  const compactSha = report.binary?.sha256 ?? report.runtime?.sha256 ?? report.binaries?.compact?.sha256 ?? null;
  if (compactSha) {
    if (!expected?.compactSha) {
      a11y.block(`${file}: accessibility evidence for ${platform} cannot be bound without paired build evidence`);
      bindingBlocked = true;
    } else if (compactSha !== expected.compactSha) {
      a11y.fail(`${file}: accessibility compact digest ${compactSha} does not match release compact ${expected.compactSha} for ${platform}`);
      state.failed = true;
      bindingFailed = true;
    }
  } else if (!embedded) {
    a11y.block(`${file}: accessibility evidence for ${platform} lacks compact artifact digest binding`);
    bindingBlocked = true;
  }
  const gitRevision = report.gitRevision ?? report.environment?.gitRevision ?? null;
  if (gitRevision) {
    if (expected?.gitRevision && gitRevision !== expected.gitRevision) {
      a11y.fail(`${file}: accessibility git revision ${gitRevision} differs from release evidence ${expected.gitRevision} for ${platform}`);
      state.failed = true;
      bindingFailed = true;
    }
  } else if (!embedded) {
    a11y.block(`${file}: accessibility evidence for ${platform} lacks git revision binding`);
    bindingBlocked = true;
  }
  if (report.variant !== undefined && !["B", "C"].includes(report.variant)) {
    a11y.fail(`${file}: accessibility variant ${JSON.stringify(report.variant)} is not compact source/bytecode for ${platform}`);
    state.failed = true;
    bindingFailed = true;
  }
  if (report.targetEngine !== undefined && report.targetEngine !== "compact") {
    a11y.fail(`${file}: accessibility targetEngine ${JSON.stringify(report.targetEngine)} is not compact for ${platform}`);
    state.failed = true;
    bindingFailed = true;
  }
  if (report.categories && typeof report.categories === "object") {
    for (const [name, category] of Object.entries(report.categories)) {
      if (!category || typeof category !== "object") continue;
      const categoryStatus = typeof category.status === "string" ? category.status.toLowerCase() : "";
      if (["fail", "failing"].includes(categoryStatus) || (Number.isFinite(category.failed) && category.failed > 0)) {
        a11y.fail(`${file}: accessibility category ${name} failed for ${platform}${Array.isArray(category.failures) && category.failures.length ? `: ${category.failures.slice(0, 2).join("; ")}` : ""}`);
        state.failed = true;
      } else if (["blocked", "missing-evidence"].includes(categoryStatus)) {
        a11y.block(`${file}: accessibility category ${name} is ${categoryStatus} for ${platform}`);
        bindingBlocked = true;
      }
      if (Number.isFinite(category.unsupported) && category.unsupported > 0) {
        a11y.block(`${file}: accessibility category ${name} has ${category.unsupported} unsupported required check(s) for ${platform}`);
        bindingBlocked = true;
      }
    }
  }
  if (Array.isArray(report.unsupportedCapabilities) && report.unsupportedCapabilities.length > 0) {
    a11y.block(`${file}: accessibility evidence for ${platform} reports unsupported required capabilities: ${report.unsupportedCapabilities.slice(0, 3).join("; ")}`);
    bindingBlocked = true;
  }
  if (Array.isArray(report.firstDivergences) && report.firstDivergences.length > 0) {
    a11y.fail(`${file}: accessibility evidence for ${platform} has divergences: ${evidenceStatusDetail(report)}`);
    state.failed = true;
  }
  if (Array.isArray(report.missingEvidence) && report.missingEvidence.length > 0) {
    a11y.block(`${file}: accessibility evidence for ${platform} has missing evidence: ${report.missingEvidence.slice(0, 3).join("; ")}`);
    bindingBlocked = true;
  }
  const status = failingReportStatus(report);
  const detail = evidenceStatusDetail(report);
  if (status.fail) {
    a11y.fail(`${file}: accessibility/input evidence for ${platform} did not pass${detail ? `: ${detail}` : ""}`);
    state.failed = true;
    return;
  }
  if (status.blocked || !status.positive) {
    a11y.block(`${file}: accessibility/input evidence for ${platform} is incomplete or blocked${detail ? `: ${detail}` : ""}`);
    return;
  }
  if (bindingFailed || bindingBlocked) return;
  state.passed.add(platform);
  a11y.pass(`${platform}: accessibility/input evidence passed from ${file}`);
}

// The matrix verdict alone does not show that the native and Node sub-lanes
// actually ran. Keep these promotion checks separate from domain diagnostics.
function coversMatrix(lanes) {
  const complete = (actual, expected) => Number.isSafeInteger(actual) && actual > 0 && actual === expected;
  if (!MATRIX_REQUIRED_LANES.every(name => lanes[name]?.status === "passing" && !lanes[name].zeroCaseFailure)) return false;
  const versions = lanes["react-inventory"].versions;
  if (!Array.isArray(versions) || !versions.every(v => v?.nodeLane?.status === "passing" && v.runtimeLane?.status === "passing")) return false;
  const ui = lanes["wpt-ui"];
  const scroll = lanes["wpt-scrollbars"];
  if (![ui, scroll, lanes["wpt-canvas"]].every(lane => lane.engine === "native")) return false;
  if (ui.nodeLane?.status !== "passing" || ![lanes["wpt-dom"], ui, ui.nodeLane, lanes["wpt-canvas"]]
      .every(lane => complete(lane.totalFiles, lane.expectedFiles))) return false;
  if (!complete(scroll.harnessFiles, scroll.expectedHarnessFiles) || !complete(scroll.pairsTotal, scroll.expectedPairs)) return false;
  for (const name of ["react-apps", "interactive-apps", "library-apps", "workbench"]) {
    const lane = lanes[name];
    if (!complete(lane.passed, lane.total) || !Array.isArray(lane.apps) ||
        lane.apps.length !== lane.total || !lane.apps.every(app => app?.pass === true)) return false;
  }
  const frames = lanes.frames;
  if (frames.framePreview?.pass !== true || frames.iframesReftest?.pass !== true || !Array.isArray(frames.compatTests) ||
      !["frame-focus.test.mjs", "frame-menu.test.mjs"].every(file =>
        frames.compatTests.some(test => test?.file === file && test.pass === true))) return false;
  const { cases, passed, total } = lanes.negatives;
  return complete(passed, total) && Array.isArray(cases) && cases.length === total &&
    cases.every(item => item?.pass === true) &&
    cases.filter(item => item.category === "aot-corruption" && item.compact?.ran === true).length >= 6;
}

function validateMatrix(criteria, matrixFiles, requiredPlatforms, evidenceByPlatform, accessibilityFiles, accessibilityState) {
  const { react, apps, excal, a11y, negatives } = criteria;
  const all = [react, apps, excal, a11y, negatives];
  if (matrixFiles.length === 0) {
    const message = "no compatibility matrix report supplied (matrix.mjs --milestone M8 --require-complete report)";
    for (const criterion of all) criterion.block(message);
    return null;
  }
  let best = null;
  const coveredPlatforms = new Set();
  const accessibilityEvidence = accessibilityState;
  for (const file of matrixFiles) {
    let loaded;
    try {
      const info = fileInfo(file);
      const report = readJsonFile(file);
      loaded = { ok: true, info, report };
    } catch (error) {
      const message = `matrix report ${file}: ${error.message}`;
      for (const criterion of all) criterion.fail(message);
      continue;
    }
    const report = loaded.report;
    for (const criterion of all) criterion.evidence.push(loaded.info);
    const failAll = (message) => {
      for (const criterion of all) criterion.fail(message);
    };
    const blockAll = (message) => {
      for (const criterion of all) criterion.block(message);
    };
    if (report.schemaVersion !== 1) {
      failAll(`${file}: unexpected matrix schemaVersion ${JSON.stringify(report.schemaVersion)}`);
      continue;
    }
    const runtime = report.runtime ?? {};
    const verification = runtime.verification ?? {};
    const runtimeFailures = [];
    if (runtime.requestedKind !== "compact") runtimeFailures.push(`runtime kind is ${JSON.stringify(runtime.requestedKind)}, expected compact`);
    if (runtime.variant === "A") runtimeFailures.push("ran the V8 baseline variant A, not a compact variant");
    if (verification.valid !== true) runtimeFailures.push("runtime verification failed");
    if (verification.detectedEngine !== "quickjs-ng") runtimeFailures.push(`detected engine ${JSON.stringify(verification.detectedEngine)}, expected quickjs-ng`);
    const platform = requiredPlatforms.find((name) => evidenceByPlatform.get(name)?.compactSha === verification.sha256);
    if (!platform) {
      runtimeFailures.push(`runtime SHA-256 ${JSON.stringify(verification.sha256)} does not match any required platform compact binary`);
    }
    const evidence = evidenceByPlatform.get(platform);
    if (report.execution?.partial) runtimeFailures.push("interrupted matrix execution");
    if (report.environment?.repoCommit && report.environment.repoCommit !== evidence?.gitRevision) {
      runtimeFailures.push("matrix git revision differs from paired evidence");
    }
    if (report.environment?.platform && report.environment?.arch &&
      normalizePlatformId(`${report.environment.platform}-${report.environment.arch}`) !== platform) {
      runtimeFailures.push("matrix host differs from paired platform");
    }
    if (report.trackedResults?.unchanged !== true) runtimeFailures.push("tracked results were modified during the matrix run");
    if (runtimeFailures.length > 0) {
      failAll(`${file}: ${runtimeFailures.join("; ")}`);
      continue;
    }
    const gates = report.gates ?? {};
    if (gates.milestone !== "M8") {
      failAll(`${file}: matrix milestone is ${JSON.stringify(gates.milestone)}, expected M8`);
      continue;
    }
    coveredPlatforms.add(platform);
    const lanes = report.lanes ?? {};
    const durations = MATRIX_REQUIRED_LANES.map(name => lanes[name]?.durationMs).filter(Number.isFinite);
    recordStage(evidence, "matrix", report, durations);
    evidence.matrixComplete = gates.requireComplete === true && verification.runtimeKind === "compact" &&
      verification.variant === runtime.variant && coversMatrix(lanes);
    evidence.matrixVariant = runtime.variant;
    evidence.matrixRevision = report.environment?.repoCommit;
    const domains = report.domains ?? {};
    const checkLanes = (criterion, names) => {
      for (const lane of names) {
        const data = lanes[lane];
        if (!data) {
          criterion.block(`matrix lane ${lane} is missing`);
        } else if (data.partialFilter || data.partialSelection) {
          criterion.block(`matrix lane ${lane} has only partial coverage`);
        } else if (data.status === "passing") {
          criterion.pass(`matrix lane ${lane} passed`);
        } else if (data.status === "blocked") {
          criterion.block(`matrix lane ${lane} is blocked: ${data.reason ?? data.firstDivergence?.reason ?? "blocked"}`);
        } else {
          const reason = data.reason ?? data.firstDivergence?.reason ?? "";
          criterion.fail(`matrix lane ${lane} is ${data.status}${reason ? `: ${reason}` : ""}`);
        }
      }
    };
    checkLanes(react, ["react-inventory", "wpt-dom", "wpt-ui", "wpt-canvas", "wpt-scrollbars"]);
    checkLanes(apps, ["react-apps", "interactive-apps", "library-apps", "workbench", "frames"]);
    checkLanes(excal, ["excalidraw"]);
    checkLanes(negatives, ["negatives"]);

    // New matrix reports publish independent per-domain diagnostics. Keep
    // unrelated domains actionable when one lane (for example frames) fails.
    const applyDomain = (criterion, domainName, laneNames) => {
      const domain = domains[domainName];
      if (!domain || typeof domain !== "object") return;
      const laneStatuses = laneNames.map((lane) => lanes[lane]?.status ?? "missing");
      const lanesAllPass = laneStatuses.every((status) => status === "passing");
      if (["fail", "failing"].includes(domain.status) && lanesAllPass) {
        const detail = [
          ...(domain.blockers ?? []),
          domain.firstDivergence?.reason,
        ].filter(Boolean).slice(0, 3).join("; ");
        criterion.fail(`domain ${domainName} failed${detail ? `: ${detail}` : ""}`);
      } else if (["blocked", "missing-evidence"].includes(domain.status) && lanesAllPass) {
        const detail = [...(domain.missingEvidence ?? []), ...(domain.blockers ?? [])].slice(0, 3).join("; ");
        criterion.block(`domain ${domainName} is ${domain.status}${detail ? `: ${detail}` : ""}`);
      }
      if (["pass", "passing"].includes(domain.status)) {
        criterion.note(`domain ${domainName}: ${domain.status}`);
      }
    };
    applyDomain(react, "reactAndDom", ["react-inventory", "wpt-dom", "wpt-ui", "wpt-canvas", "wpt-scrollbars"]);
    applyDomain(apps, "existingApplications", ["react-apps", "interactive-apps", "library-apps", "workbench", "frames"]);
    applyDomain(excal, "excalidraw", ["excalidraw"]);
    applyDomain(negatives, "negatives", ["negatives"]);
    const nonFrame = domains.existingApplications?.nonFrameApps;
    if (nonFrame && typeof nonFrame === "object") {
      apps.note(`non-frame app lanes status=${nonFrame.status ?? "unknown"} (${nonFrame.passedApps ?? "?"}/${nonFrame.totalApps ?? "?"} apps)`);
    }

    const reactLane = lanes["react-inventory"];
    if (reactLane) {
      const versions = Array.isArray(reactLane.versions) ? reactLane.versions : [];
      for (const version of REACT_VERSIONS) {
        const entry = versions.find((item) => item?.version === version);
        if (!entry) {
          react.block(`React ${version} is missing from the inventory lane`);
        } else {
          if (entry.nodeLane?.executed !== true) react.block(`React ${version} Node lane was not executed`);
          if (entry.runtimeLane?.executed !== true) react.block(`React ${version} runtime lane was not executed`);
        }
      }
    }
    const excalLane = lanes["excalidraw"];
    if (excalLane) {
      if (excalLane.submodule?.clean !== true || excalLane.submodule?.matchesTag !== true) {
        excal.fail("vendor/excalidraw submodule is not clean at the pinned tag");
      }
      if (excalLane.e2e?.status === "passing" &&
          (excalLane.e2e.domComparison?.total !== 20 || excalLane.e2e.domComparison?.matched !== 20 ||
           excalLane.e2e.engines?.native?.passed !== 20)) excal.block("missing 20/20 Excalidraw checkpoints");
      if (excalLane.scenes?.status === "passing" &&
          (excalLane.scenes.total !== 10 || excalLane.scenes.passed !== 10)) excal.block("missing 10/10 Excalidraw scenes");
      if (excalLane.packaging?.pass === true) excal.pass("Excalidraw packaging passed");
      else if (excalLane.packaging?.pass === false) excal.fail("Excalidraw packaging check failed");
      else excal.block("Excalidraw packaging check is missing");
      for (const key of ["e2e", "scenes"]) {
        const status = excalLane[key]?.status;
        if (status === "passing") excal.pass(`Excalidraw ${key} passed`);
        else if (status === "blocked" || status === undefined || status === null) excal.block(`Excalidraw ${key} is ${status ?? "missing"}`);
        else excal.fail(`Excalidraw ${key} status is ${status}`);
      }
    }
    const negativesLane = lanes["negatives"];
    if (negativesLane && verification.runtimeKind === "compact") {
      const cases = Array.isArray(negativesLane.cases) ? negativesLane.cases : [];
      const aotCases = cases.filter((item) => item?.category === "aot-corruption");
      if (aotCases.length === 0) negatives.block("matrix negatives report has no AOT corruption cases");
      for (const item of aotCases) {
        if (item.compact?.ran !== true) negatives.block(`AOT negative ${item.id} did not run against the live compact runtime`);
      }
    }

    // Accessibility/input evidence attached to a platform-specific matrix
    // report certifies only that reporting platform.
    const a11yField = report.accessibility ?? report.accessibilityAndInput ?? null;
    if (a11yField) {
      validateAccessibilityReport(a11y, accessibilityEvidence, {
        file,
        report: a11yField,
        platformHint: platform,
        evidenceByPlatform,
        requiredPlatforms,
        embedded: true,
      });
    } else if (domains.accessibilityAndInput) {
      const domain = domains.accessibilityAndInput;
      accessibilityEvidence.attempted?.add(platform);
      if (domain.status === "pass" && domain.source && domain.source !== "not-supplied") {
        accessibilityEvidence.passed.add(platform);
        a11y.pass(`${platform}: accessibility/input domain passed in matrix report ${file} (${domain.source})`);
      } else if (["fail", "failing"].includes(domain.status)) {
        accessibilityEvidence.failed = true;
        a11y.fail(`${file}: accessibility/input domain in matrix report failed for ${platform}`);
      } else if (["blocked", "missing-evidence"].includes(domain.status)) {
        a11y.block(`${file}: accessibility/input domain in matrix report is ${domain.status} for ${platform}`);
      }
    }

    // Matrix gates may fail because one unrelated lane (for example frames)
    // failed. Evaluate every lane independently above, then apply gate status
    // only where it is not already explained by a specific lane criterion.
    const blockers = Array.isArray(gates.blockers) ? gates.blockers : [];
    const missingEvidence = Array.isArray(gates.missingEvidence) ? gates.missingEvidence : [];
    const gatePassed = gates.promotionAllowed === true && gates.promotionVerdict === "pass" && gates.verdict === "pass";
    if (gatePassed && blockers.length === 0 && missingEvidence.length === 0) {
      react.pass(`${file}: verified compact M8 matrix on ${platform} variant ${runtime.variant} (${Object.keys(lanes).length} lanes)`);
    } else {
      const detail = [...blockers, ...missingEvidence].join("; ");
      const failingGate = blockers.length > 0 ||
        gates.promotionVerdict === "fail" ||
        gates.verdict === "fail" ||
        gates.verdict === "invalid";
      const unmappedBlockers = blockers.filter((item) => !matrixGatePrefix(item));
      const unmappedMissing = missingEvidence.filter((item) => !matrixGatePrefix(item));
      for (const item of blockers) {
        const prefix = matrixGatePrefix(item);
        const owner = prefix ? MATRIX_LANE_OWNERS[prefix] : null;
        if (owner) {
          const criterion = criteria[owner];
          if (criterion.status === "pass") criterion.fail(`matrix gate blocker (${prefix}): ${item}`);
          else criterion.note(`matrix gate blocker (${prefix}): ${item}`);
        }
      }
      for (const item of missingEvidence) {
        const prefix = matrixGatePrefix(item);
        const owner = prefix ? MATRIX_LANE_OWNERS[prefix] : null;
        if (owner) {
          const criterion = criteria[owner];
          if (criterion.status === "pass") criterion.block(`matrix gate missing evidence (${prefix}): ${item}`);
          else criterion.note(`matrix gate missing evidence (${prefix}): ${item}`);
        }
      }
      const anyNonPass = all.some((criterion) => criterion.status !== "pass");
      if (unmappedBlockers.length > 0 || (failingGate && !anyNonPass)) {
        failAll(`${file}: matrix gates did not pass${detail ? `: ${detail}` : ""}`);
      } else if (!anyNonPass) {
        blockAll(`${file}: matrix promotion evidence is incomplete${detail ? `: ${detail}` : ""}`);
      }
      for (const criterion of all) {
        criterion.note(
          `matrix gate on ${platform}: verdict=${gates.verdict ?? "unknown"} promotion=${gates.promotionVerdict ?? "unknown"} allowed=${gates.promotionAllowed === true}`,
        );
      }
    }
    if (!best) best = { file, report, platform };
  }
  for (const platform of requiredPlatforms) {
    if (!coveredPlatforms.has(platform)) {
      const message = `no compact M8 compatibility matrix report covers required platform ${platform}`;
      for (const criterion of all) criterion.block(message);
    }
  }
  if (!best) {
    const message = "no valid compact M8 compatibility matrix report matched a required platform binary";
    for (const criterion of all) criterion.block(message);
  }

  for (const file of accessibilityFiles) {
    let info;
    let report;
    try {
      info = fileInfo(file);
      report = readJsonFile(file);
    } catch (error) {
      a11y.fail(`accessibility report ${file}: ${error.message}`);
      accessibilityEvidence.failed = true;
      continue;
    }
    a11y.evidence.push(info);
    const parentName = path.basename(path.dirname(path.resolve(file)));
    const locationPlatform = requiredPlatforms.includes(parentName) ? parentName : null;
    validateAccessibilityReport(a11y, accessibilityEvidence, {
      file,
      report,
      locationPlatform,
      evidenceByPlatform,
      requiredPlatforms,
      embedded: false,
    });
  }
  for (const platform of requiredPlatforms) {
    if (!accessibilityEvidence.passed.has(platform) && !accessibilityEvidence.attempted?.has(platform)) {
      a11y.block(`no passing platform-bound accessibility/input evidence covers required platform ${platform}`);
    }
  }
  if (accessibilityEvidence.failed) a11y.fail("one or more platform accessibility/input evidence reports failed");
  return best;
}

function traceReportKind(file, report) {
  const base = path.basename(file).toLowerCase();
  if (base.includes("source")) return { kind: "source", expectedVariant: "B" };
  if (base.includes("bytecode")) return { kind: "bytecode", expectedVariant: "C" };
  if (report?.variant === "B") return { kind: "source", expectedVariant: "B" };
  if (report?.variant === "C") return { kind: "bytecode", expectedVariant: "C" };
  return { kind: null, expectedVariant: null };
}

function validateTraces(criterion, traceFiles, requiredPlatforms, evidenceByPlatform) {
  if (traceFiles.length === 0) {
    criterion.block("no interaction trace reports supplied (expected traces-source.json and traces-bytecode.json per required platform)");
    return;
  }
  const covered = new Set();
  const attempted = new Set();
  for (const file of traceFiles) {
    let info;
    let report;
    try {
      info = fileInfo(file);
      report = readJsonFile(file);
    } catch (error) {
      criterion.fail(`trace report ${file}: ${error.message}`);
      continue;
    }
    criterion.evidence.push(info);
    if (!report || typeof report !== "object" || Array.isArray(report)) {
      criterion.fail(`${file}: trace report is not a JSON object`);
      continue;
    }
    if (report.schemaVersion !== 1) {
      criterion.fail(`${file}: unexpected trace report schemaVersion ${JSON.stringify(report.schemaVersion)}, expected 1`);
      continue;
    }
    const rawPlatform = report.platform ?? report.environment?.platformId ?? null;
    const platform = normalizePlatformId(rawPlatform);
    if (!platform) {
      criterion.fail(`${file}: trace report has no recognized platform identifier (${JSON.stringify(rawPlatform)})`);
      continue;
    }
    if (report.platform && report.environment?.platformId &&
      normalizePlatformId(report.environment.platformId) !== platform) {
      criterion.fail(`${file}: trace report platform ${JSON.stringify(report.platform)} disagrees with environment ${JSON.stringify(report.environment.platformId)}`);
      continue;
    }
    if (!requiredPlatforms.includes(platform)) {
      criterion.fail(`${file}: trace report platform ${JSON.stringify(rawPlatform)} is not a required platform`);
      continue;
    }
    const parentName = path.basename(path.dirname(path.resolve(file)));
    if (requiredPlatforms.includes(parentName) && parentName !== platform) {
      criterion.fail(`${file}: trace report platform ${JSON.stringify(rawPlatform)} is in the ${parentName} evidence directory`);
      continue;
    }
    const { kind, expectedVariant } = traceReportKind(file, report);
    if (!kind || !expectedVariant) {
      criterion.fail(`${file}: trace report variant ${JSON.stringify(report.variant)} is not compact source (B) or bytecode (C)`);
      continue;
    }
    if (report.variant !== expectedVariant) {
      criterion.fail(`${file}: ${kind} trace report has variant ${JSON.stringify(report.variant)}, expected ${expectedVariant}`);
      continue;
    }
    attempted.add(`${kind}:${platform}`);
    let bindingBlocked = false;
    let bindingFailed = false;
    const expected = evidenceByPlatform.get(platform) ?? null;
    recordStage(expected, kind, report, TRACE_REQUIRED_FIXTURES.map(name => report.stageTimings?.[name]?.totalRunMs));
    if (!report.binaries?.v8?.sha256) {
      criterion.block(`${file}: ${kind} trace lacks reference runtime digest`);
      bindingBlocked = true;
    }
    const compactSha = report.binaries?.compact?.sha256 ?? null;
    if (!compactSha) {
      criterion.block(`${file}: ${kind} trace report for ${platform} lacks compact artifact digest binding`);
      bindingBlocked = true;
    } else if (!expected?.compactSha) {
      criterion.block(`${file}: ${kind} trace report for ${platform} cannot be bound without paired build evidence`);
      bindingBlocked = true;
    } else if (compactSha !== expected.compactSha) {
      criterion.fail(`${file}: ${kind} trace compact digest ${compactSha} does not match release compact ${expected.compactSha} for ${platform}`);
      bindingFailed = true;
    }
    if (report.binaries?.v8?.sha256 && expected?.referenceSha &&
      report.binaries.v8.sha256 !== expected.referenceSha) {
      criterion.fail(`${file}: ${kind} trace reference digest ${report.binaries.v8.sha256} does not match release reference ${expected.referenceSha} for ${platform}`);
      bindingFailed = true;
    }
    const gitRevision = report.gitRevision ?? report.environment?.gitRevision ?? null;
    if (!gitRevision) {
      criterion.block(`${file}: ${kind} trace report for ${platform} lacks git revision binding`);
      bindingBlocked = true;
    } else if (expected?.gitRevision && gitRevision !== expected.gitRevision) {
      criterion.fail(`${file}: ${kind} trace git revision ${gitRevision} differs from release evidence ${expected.gitRevision} for ${platform}`);
      bindingFailed = true;
    }
    if (report.gitRevision && report.environment?.gitRevision && report.gitRevision !== report.environment.gitRevision) {
      criterion.fail(`${file}: trace report gitRevision disagrees with environment.gitRevision`);
      bindingFailed = true;
    }
    if (report.pixelChecks !== undefined && report.pixelChecks !== "enabled") {
      if (report.pixelChecks === "skipped" || report.pixelChecks === null) {
        criterion.block(`${file}: ${kind} trace report pixel checks are ${report.pixelChecks}`);
        bindingBlocked = true;
      } else {
        criterion.fail(`${file}: ${kind} trace report pixel checks are ${JSON.stringify(report.pixelChecks)}`);
        bindingFailed = true;
      }
    }
    if (Array.isArray(report.blockers) && report.blockers.length > 0) {
      criterion.fail(`${file}: trace report has blockers: ${report.blockers.slice(0, 3).join("; ")}`);
      bindingFailed = true;
    }
    if (report.summary && typeof report.summary === "object" && report.summary.acceptancePassed === false) {
      criterion.fail(`${file}: ${kind} trace acceptancePassed is false for ${platform}`);
      bindingFailed = true;
    }
    if (report.summary?.enginesRequested && Array.isArray(report.summary.enginesRequested)) {
      for (const engine of ["chromium", "v8", "compact"]) {
        if (!report.summary.enginesRequested.includes(engine)) {
          criterion.fail(`${file}: ${kind} trace enginesRequested omits ${engine} for ${platform}`);
          bindingFailed = true;
        }
      }
    }
    if (report.fixtures && typeof report.fixtures === "object" && !Array.isArray(report.fixtures)) {
      for (const fixture of TRACE_REQUIRED_FIXTURES) {
        const entry = report.fixtures[fixture];
        if (!entry) {
          criterion.block(`${file}: ${kind} trace report for ${platform} is missing required ${fixture} fixture evidence`);
          bindingBlocked = true;
          continue;
        }
        if (entry.pass !== true) {
          const reason = entry.comparisons && typeof entry.comparisons === "object"
            ? Object.entries(entry.comparisons)
              .filter(([, value]) => value && typeof value === "object" && value.pass === false)
              .map(([name]) => name)
              .join(", ")
            : "";
          criterion.fail(`${file}: ${kind} trace ${fixture} failed for ${platform}${reason ? ` (${reason})` : ""}`);
          bindingFailed = true;
        }
        for (const assertion of Array.isArray(entry.packAssertions) ? entry.packAssertions : []) {
          if (assertion && assertion.pass === false) {
            criterion.fail(`${file}: ${kind} trace ${fixture} pack assertion ${assertion.name ?? "?"} failed for ${platform}`);
            bindingFailed = true;
          }
        }
        if (entry.comparisons && typeof entry.comparisons === "object") {
          for (const [comparison, value] of Object.entries(entry.comparisons)) {
            if (value && typeof value === "object" && value.pass === false) {
              criterion.fail(`${file}: ${kind} trace ${fixture} comparison ${comparison} failed for ${platform}`);
              bindingFailed = true;
            }
          }
        }
      }
    } else {
      criterion.block(`${file}: ${kind} trace report for ${platform} lacks fixture coverage evidence`);
      bindingBlocked = true;
    }
    const status = failingReportStatus(report);
    const detail = evidenceStatusDetail(report);
    if (status.fail) {
      criterion.fail(`${file}: ${kind} trace report for ${platform} did not pass${detail ? `: ${detail}` : ""}`);
      continue;
    }
    if (status.blocked || !status.positive) {
      criterion.block(`${file}: ${kind} trace report for ${platform} is incomplete or blocked${detail ? `: ${detail}` : ""}`);
      continue;
    }
    if (bindingFailed || bindingBlocked) continue;
    covered.add(`${kind}:${platform}`);
    criterion.pass(`${platform}: ${kind} interaction traces passed from ${file}`);
  }
  for (const platform of requiredPlatforms) {
    for (const kind of ["source", "bytecode"]) {
      if (!covered.has(`${kind}:${platform}`) && !attempted.has(`${kind}:${platform}`)) {
        criterion.block(`no passing platform-bound ${kind} interaction trace report covers required platform ${platform}`);
      }
    }
  }
}

// Only the original three-platform inputs can establish size independently.
// The desktop checker also validates the installer identity and compares each
// lockfile with this checkout. Never accept a precomputed size summary.
function validateDesktopSize(size, dir, platforms, paired) {
  if (!dir || platforms.length !== DEFAULT_PLATFORMS.length ||
      !DEFAULT_PLATFORMS.every(id => platforms.includes(id)) || !fs.existsSync(dir)) return null;
  let report;
  try {
    report = buildDesktopSizeReport({ evidenceDir: dir });
  } catch (error) {
    size.fail(`desktop size validation failed: ${error.message}`);
    return null;
  }
  const { completeDistribution, gate, summary } = report;
  // Historical ledgers can have a passing executable-only gate.
  if (!completeDistribution) {
    size.note("No complete desktop distributionSize records. Executable-only ledgers cannot establish installed size.");
    return null;
  }
  const missing = completeDistribution.missingMeasurements;
  const reasons = gate.reasons.slice(0, 3).join("; ");
  if (!completeDistribution.measured || summary.fixtureRuns !== 54) {
    const first = missing[0];
    const where = first ? ` (first missing or invalid: ${first.platform}/${first.fixture} ${first.variant})` : "";
    size.block(`desktop size needs 54 valid distributionSize measurements${where}`);
    // A missing row elsewhere must not hide an observed regression.
    for (const id of platforms) {
      for (const fixture of Object.values(completeDistribution.platforms[id].fixtures)) {
        if (fixture.gate.bothSmaller === false) size.fail(`${id}: ${fixture.gate.reasons.join("; ")}`);
      }
    }
    if (reasons) size.note(reasons);
    return null;
  }
  if (gate.status !== "pass" || completeDistribution.gate.status !== "pass") {
    size.fail(`desktop size check failed: ${reasons || "invalid measurements or provenance"}`);
    return null;
  }
  // The comparison tool permits exact LF/CRLF conversion for historical
  // reports. Release inputs must match the actual checkout byte for byte.
  for (const [name, lock] of Object.entries(report.provenance.lockfiles)) {
    const current = sha256File(path.join(repoRoot, name));
    if (platforms.some(id => lock.platforms[id].rawSha256 !== current)) {
      size.fail(`desktop size: ${name} differs from the checkout`);
      return null;
    }
  }
  for (const id of platforms) {
    const inputs = report.platforms[id].inputs;
    const file = path.join(dir, id, "evidence.json");
    if (paired.status !== "pass" || !paired.evidence.some(e => e.path === file && e.sha256 === inputs.evidence.sha256)) {
      size.fail(`${id}: desktop size requires the same validated paired build evidence`);
      return null;
    }
    for (const [name, key] of [["apps/fixtures.json", "fixtures"], ["installation.json", "installation"]]) {
      size.evidence.push({ path: path.join(dir, id, name), ...inputs[key] });
    }
  }
  size.pass("54 desktop measurements validated across three platforms. All 18 installed distributions and compressed download proxies are smaller for C than A.");
  size.note(`50% runtime size objective met across all desktops: ${gate.met50PctRuntimeObjective} (reported separately)`);
  return gate;
}

function validateBenchmark(criteria, benchmarkFiles, requiredPlatforms, evidenceByPlatform, desktopSize) {
  const { perf, relative, size } = criteria;
  const all = [perf, relative, size];
  // Desktop measurements cover absent benchmark files only. Every supplied
  // benchmark must still pass its own binding and size checks.
  const needBenchmark = desktopSize ? [perf, relative] : all;
  if (benchmarkFiles.length === 0) {
    for (const criterion of needBenchmark) criterion.block("no M0/paired benchmark report supplied (benchmark.mjs --out <dir>)");
    return desktopSize?.met50PctRuntimeObjective ?? null;
  }
  let sizeObjective50Met = desktopSize?.met50PctRuntimeObjective ?? null;
  const coveredPlatforms = new Set();
  for (const file of benchmarkFiles) {
    let info;
    let report;
    try {
      info = fileInfo(file);
      report = readJsonFile(file);
    } catch (error) {
      const message = `benchmark report ${file}: ${error.message}`;
      for (const criterion of all) criterion.fail(message);
      continue;
    }
    for (const criterion of all) criterion.evidence.push(info);
    if (report.schemaVersion !== 1) {
      const message = `${file}: unexpected benchmark schemaVersion ${JSON.stringify(report.schemaVersion)}`;
      for (const criterion of all) criterion.fail(message);
      continue;
    }
    if (report.mode !== "paired") {
      const message = `${file}: benchmark report is mode ${JSON.stringify(report.mode)}, not paired`;
      for (const criterion of all) criterion.block(message);
      continue;
    }
    const baseline = report.artifacts?.baseline;
    const candidate = report.artifacts?.candidate;
    if (!baseline || !candidate) {
      const message = `${file}: paired benchmark report lacks baseline or candidate artifacts`;
      for (const criterion of all) criterion.block(message);
      continue;
    }
    const reportPlatform = normalizePlatformId(report.releaseBinding?.platform) ??
      normalizePlatformId(report.environment?.host?.platformId) ??
      normalizePlatformId(report.environment?.host?.platform && report.environment?.host?.arch
        ? `${report.environment.host.platform}-${report.environment.host.arch}`
        : null);
    if (!reportPlatform || !requiredPlatforms.includes(reportPlatform)) {
      const message = `${file}: benchmark report platform ${JSON.stringify(reportPlatform)} does not identify a required platform (${requiredPlatforms.join(", ")})`;
      for (const criterion of all) criterion.block(message);
      continue;
    }
    coveredPlatforms.add(reportPlatform);
    const expectedEvidence = evidenceByPlatform.get(reportPlatform) ?? null;
    const frameTimes = ["startupCold", "startupWarm"].flatMap(workload =>
      ["baseline", "candidate"].flatMap(role => {
        const stats = report.workloads?.[workload]?.[role]?.firstPresentedFrameMs;
        return [stats?.min, stats?.median, stats?.mean, stats?.max];
      }));
    recordStage(expectedEvidence, "benchmark", report, frameTimes);
    if (expectedEvidence) {
      expectedEvidence.benchmarkVariant = candidate.variant;
      expectedEvidence.benchmarkRevision = report.releaseBinding?.gitRevision ?? report.environment?.git?.head;
    }
    const globalFailures = [];
    const globalMissing = [];

    // Variant, pairing, environment validity and artifact binding are global:
    // incomplete or invalid binding invalidates every benchmark criterion.
    if (baseline.variant !== "A") globalFailures.push(`baseline variant is ${baseline.variant}, expected A`);
    if (candidate.variant === "A") globalFailures.push("candidate is variant A, not a compact variant");
    if (baseline.engineId !== "v8") globalFailures.push(`baseline engine is ${baseline.engineId}, expected v8`);
    if (candidate.engineId === "v8" || candidate.engineId === "unknown") {
      globalFailures.push(`candidate engine is ${JSON.stringify(candidate.engineId)}, expected a non-V8 compact engine`);
    }
    if (report.pairVerification?.passed !== true) globalFailures.push("pair verification did not pass");

    if (!expectedEvidence?.compactSha || !expectedEvidence?.referenceSha) {
      globalMissing.push(`no paired release evidence digests for ${reportPlatform} to bind the benchmark`);
    }
    if (baseline.runtimeSha256) {
      if (expectedEvidence?.referenceSha && baseline.runtimeSha256 !== expectedEvidence.referenceSha) {
        globalFailures.push(`baseline runtime SHA-256 ${baseline.runtimeSha256} does not match release reference ${expectedEvidence.referenceSha}`);
      }
    } else {
      globalMissing.push("baseline artifact lacks runtimeSha256");
    }
    if (candidate.runtimeSha256) {
      if (expectedEvidence?.compactSha && candidate.runtimeSha256 !== expectedEvidence.compactSha) {
        globalFailures.push(`candidate runtime SHA-256 ${candidate.runtimeSha256} does not match release compact ${expectedEvidence.compactSha}`);
      }
    } else {
      globalMissing.push("candidate artifact lacks runtimeSha256");
    }
    const releaseBinding = report.releaseBinding ?? null;
    if (releaseBinding && typeof releaseBinding === "object" && !Array.isArray(releaseBinding)) {
      if (Array.isArray(releaseBinding.errors) && releaseBinding.errors.length > 0) {
        globalFailures.push(`release binding errors: ${releaseBinding.errors.join("; ")}`);
      }
      if (typeof releaseBinding.status === "string") {
        const bindingStatus = releaseBinding.status.toLowerCase();
        if (["fail", "failed", "failing", "invalid", "error"].includes(bindingStatus)) {
          globalFailures.push(`release binding status is ${releaseBinding.status}`);
        } else if (["blocked", "missing-evidence", "unverified", "unbound", "pending"].includes(bindingStatus)) {
          globalMissing.push(`release binding status is ${releaseBinding.status}`);
        }
      }
      const bindingPlatform = normalizePlatformId(releaseBinding.platform);
      if (releaseBinding.platform && bindingPlatform !== reportPlatform) {
        globalFailures.push(`release binding platform ${JSON.stringify(releaseBinding.platform)} differs from report platform ${JSON.stringify(reportPlatform)}`);
      }
      if (releaseBinding.bound !== true) {
        if (releaseBinding.evidenceProvided === true || releaseBinding.evidenceFile || releaseBinding.status === "invalid") {
          globalFailures.push("release evidence binding did not pass");
        } else {
          globalMissing.push("benchmark report release binding is unverified");
        }
      }
      if (releaseBinding.evidenceProvided === false) {
        globalMissing.push("benchmark report release binding has no release evidence provenance");
      }
      if (releaseBinding.passed === false) globalFailures.push("release binding self-check did not pass");
      for (const check of Array.isArray(releaseBinding.checks) ? releaseBinding.checks : []) {
        if (check && (check.passed === false || check.ok === false)) {
          globalFailures.push(`release binding check ${check.id ?? "?"} failed${check.detail ? `: ${check.detail}` : ""}`);
        }
      }
      if (releaseBinding.compact?.runtimeSha256 && expectedEvidence?.compactSha &&
        releaseBinding.compact.runtimeSha256 !== expectedEvidence.compactSha) {
        globalFailures.push("release binding compact runtime digest differs from release evidence");
      }
      if (releaseBinding.reference?.runtimeSha256 && expectedEvidence?.referenceSha &&
        releaseBinding.reference.runtimeSha256 !== expectedEvidence.referenceSha) {
        globalFailures.push("release binding reference runtime digest differs from release evidence");
      }
      if (typeof releaseBinding.gitRevision === "string" && expectedEvidence?.gitRevision &&
        releaseBinding.gitRevision !== expectedEvidence.gitRevision) {
        globalFailures.push(`release binding git revision ${releaseBinding.gitRevision} differs from release evidence ${expectedEvidence.gitRevision}`);
      }
      const bindingLocks = releaseBinding.lockfiles ?? {};
      if (typeof bindingLocks["Cargo.lock"] === "string" && expectedEvidence?.cargoLockSha &&
        bindingLocks["Cargo.lock"] !== expectedEvidence.cargoLockSha) {
        globalFailures.push("release binding Cargo.lock digest differs from release evidence");
      }
      if (typeof bindingLocks["package-lock.json"] === "string" && expectedEvidence?.packageLockSha &&
        bindingLocks["package-lock.json"] !== expectedEvidence.packageLockSha) {
        globalFailures.push("release binding package-lock.json digest differs from release evidence");
      }
    } else if (releaseBinding !== null && releaseBinding !== undefined) {
      globalFailures.push("benchmark releaseBinding is not an object");
    } else {
      perf.note(`benchmark report ${file} has no releaseBinding object; bound directly by runtime digests and platform`);
    }
    if (typeof report.environment?.git?.head === "string" && expectedEvidence?.gitRevision &&
      report.environment.git.head !== expectedEvidence.gitRevision) {
      globalFailures.push(`benchmark git revision ${report.environment.git.head} differs from release evidence ${expectedEvidence.gitRevision}`);
    }

    const gates = report.gates ?? {};
    if (typeof gates.verdict === "string" && gates.verdict.toLowerCase() === "invalid") {
      globalFailures.push(`benchmark aggregate verdict is invalid${(gates.blockers ?? []).length ? `: ${(gates.blockers ?? []).join("; ")}` : ""}`);
    }
    if (gates.validity && typeof gates.validity === "object") {
      const outcome = gateStatusOutcome(gates.validity.status, "validity");
      if (outcome === "fail") globalFailures.push(`benchmark validity gate failed${(gates.validity.errors ?? []).length ? `: ${(gates.validity.errors ?? []).join("; ")}` : ""}`);
      else if (outcome === "blocked") globalMissing.push(`benchmark validity gate is ${gates.validity.status ?? "missing"}`);
    }
    if (gates.variant && typeof gates.variant === "object") {
      const outcome = gateStatusOutcome(gates.variant.status, "variant");
      if (outcome === "fail") globalFailures.push(`benchmark variant gate failed${(gates.variant.errors ?? []).length ? `: ${(gates.variant.errors ?? []).join("; ")}` : ""}`);
      else if (outcome === "blocked") globalMissing.push(`benchmark variant gate is ${gates.variant.status ?? "missing"}`);
    }
    if (gates.environment && typeof gates.environment === "object") {
      const status = typeof gates.environment.status === "string" ? gates.environment.status.toLowerCase() : "";
      if (["fail", "failed", "failing", "invalid", "error"].includes(status)) {
        globalFailures.push(`benchmark environment is ${gates.environment.status}: ${(gates.environment.errors ?? []).join("; ")}`);
      } else if (["blocked", "missing", "missing-evidence", "inconclusive"].includes(status)) {
        globalMissing.push(`benchmark environment is ${gates.environment.status}`);
      }
    }
    const gateBinding = gates.releaseBinding;
    if (gateBinding && typeof gateBinding === "object") {
      if (Array.isArray(gateBinding.errors) && gateBinding.errors.length > 0) {
        globalFailures.push(`benchmark gates.releaseBinding errors: ${gateBinding.errors.join("; ")}`);
      }
      if (typeof gateBinding.status === "string" && gateBinding.status.toLowerCase() !== "pass") {
        const status = gateBinding.status.toLowerCase();
        if (["blocked", "missing-evidence", "unverified", "unbound", "pending"].includes(status)) {
          globalMissing.push(`benchmark gates.releaseBinding status is ${gateBinding.status}`);
        } else {
          globalFailures.push(`benchmark gates.releaseBinding status is ${gateBinding.status}`);
        }
      }
      if (gateBinding.bound === false) {
        globalFailures.push("benchmark gates.releaseBinding is not bound");
      }
      const bindingPlatform = normalizePlatformId(gateBinding.platform);
      if (gateBinding.platform && bindingPlatform !== reportPlatform) {
        globalFailures.push(`benchmark gates.releaseBinding platform ${JSON.stringify(gateBinding.platform)} differs from ${JSON.stringify(reportPlatform)}`);
      }
    }
    const globalBlockerPattern = /release[\s_-]*binding|evidence[\s_-]*binding|embedded[_\s-]?runtime|runtime\s+template|pair[_\s-]?verification|validity\s+gate|invalid\s+artifact|platform\s+mismatch|git\s+revision|lockfile|sha-?256|descriptor/i;
    for (const item of Array.isArray(gates.blockers) ? gates.blockers : []) {
      if (typeof item === "string" && globalBlockerPattern.test(item)) {
        globalFailures.push(`benchmark aggregate blocker: ${item}`);
      }
    }
    for (const item of Array.isArray(gates.missingEvidence) ? gates.missingEvidence : []) {
      if (typeof item === "string" && globalBlockerPattern.test(item)) {
        globalMissing.push(`benchmark aggregate missing evidence: ${item}`);
      }
    }
    if (globalFailures.length > 0 || globalMissing.length > 0) {
      if (globalFailures.length > 0) {
        const message = `${file}: ${globalFailures.join("; ")}`;
        for (const criterion of all) criterion.fail(message);
        if (globalMissing.length > 0) {
          for (const criterion of all) criterion.note(`${file}: additional incomplete binding: ${globalMissing.join("; ")}`);
        }
      } else {
        const message = `${file}: ${globalMissing.join("; ")}`;
        for (const criterion of all) criterion.block(message);
      }
      continue;
    }

    // The aggregate gates.verdict / promotionAllowed / blockers are an
    // aggregate across independent domains. Evaluate absolute performance,
    // relative changes and size directly so an unrelated failure (for example
    // relative startup latency) cannot mark a passing size gate as failed.
    for (const criterion of all) {
      criterion.note(`benchmark report ${file}: aggregate verdict=${gates.verdict ?? "unknown"} promotionAllowed=${gates.promotionAllowed === true}; independent gates evaluated directly`);
    }

    let perfIssues = 0;
    for (const key of BENCHMARK_ABSOLUTE_KEYS) {
      const entry = gates.absolute?.[key];
      if (!entry) {
        perf.block(`${file}: benchmark absolute budget ${key} is missing`);
        perfIssues += 1;
        continue;
      }
      const outcome = gateStatusOutcome(entry.status, key);
      if (outcome === "pass") continue;
      if (outcome === "fail") {
        perf.fail(`${file}: benchmark absolute budget ${key} is ${entry.status}${entry.reason ? `: ${entry.reason}` : ""}`);
      } else {
        perf.block(`${file}: benchmark absolute budget ${key} is ${entry.status ?? "missing"}${entry.reason ? `: ${entry.reason}` : ""}`);
      }
      perfIssues += 1;
    }
    if (perfIssues === 0) {
      perf.pass(`${file}: performance budgets passed (startup ${gates.absolute?.startup?.medianMs ?? "?"} ms, typing p95 ${gates.absolute?.typing?.targets?.excalidraw?.p95Ms ?? "?"} ms, pan on-time ${gates.absolute?.pan?.minDeadlineRatio ?? "?"}, memory ${gates.absolute?.memoryWarm?.medianPeakMiB ?? "?"} MiB, packed ${gates.absolute?.packedSize?.wholeMiB ?? "?"} MiB)`);
    }

    let relativeIssues = 0;
    for (const key of BENCHMARK_RELATIVE_KEYS) {
      const entry = gates.relative?.[key];
      if (!entry) {
        relative.block(`${file}: benchmark relative gate ${key} is missing`);
        relativeIssues += 1;
        continue;
      }
      const outcome = gateStatusOutcome(entry.status, key);
      if (outcome === "pass") continue;
      const reason = entry.reason ? `: ${entry.reason}` : "";
      if (outcome === "fail") relative.fail(`${file}: benchmark relative gate ${key} is ${entry.status}${reason}`);
      else relative.block(`${file}: benchmark relative gate ${key} is ${entry.status ?? "missing"}${reason}`);
      relativeIssues += 1;
    }
    if (relativeIssues === 0) {
      relative.pass(`${file}: relative startup/typing/pan/memory regression gates passed`);
    }

    if (desktopSize && candidate.variant !== "C") {
      size.fail(`${file}: candidate variant ${candidate.variant} conflicts with the measured desktop A-to-C comparison`);
    }
    const sizeGates = gates.size ?? null;
    if (!sizeGates || typeof sizeGates !== "object" || Array.isArray(sizeGates)) {
      size.block(`${file}: benchmark size gate is missing`);
    } else {
      const sizeOutcome = gateStatusOutcome(sizeGates.status, "size");
      if (sizeOutcome === "fail") {
        size.fail(`${file}: benchmark size gate is ${sizeGates.status}${(sizeGates.reasons ?? []).length ? `: ${(sizeGates.reasons ?? []).join("; ")}` : ""}`);
      } else if (sizeOutcome === "blocked") {
        size.block(`${file}: benchmark size gate is ${sizeGates.status ?? "missing"}${(sizeGates.reasons ?? []).length ? `: ${(sizeGates.reasons ?? []).join("; ")}` : ""}`);
      } else if (sizeGates.wholeSmaller !== true || (typeof sizeGates.wholeDeltaBytes === "number" && sizeGates.wholeDeltaBytes >= 0)) {
        size.fail(`${file}: Excalidraw complete distribution is not smaller than baseline`);
      } else {
        size.pass(`${file}: Excalidraw whole distribution smaller (${sizeGates.wholeDeltaBytes} bytes; runtime ${sizeGates.runtimeReductionPct}% reduction)`);
      }
      if (sizeGates.bindingErrors?.length) size.fail(`${file}: benchmark size reports binding errors`);
      if (sizeGates.installedSmaller === false || sizeGates.movedBytesDetected === true) {
        size.fail(`${file}: installed distribution is not smaller than baseline`);
      }
      if (Array.isArray(sizeGates.failedFixtures) && sizeGates.failedFixtures.length > 0) {
        size.fail(`${file}: benchmark reports failed size fixture(s) ${sizeGates.failedFixtures.join(", ")}`);
      }
      if (Array.isArray(sizeGates.missingFixtures) && sizeGates.missingFixtures.length > 0) {
        size.block(`${file}: benchmark reports missing size fixture(s) ${sizeGates.missingFixtures.join(", ")}`);
      }
      if (sizeGates.allThreeFixturesSmaller === false) {
        size.fail(`${file}: benchmark size gate reports allThreeFixturesSmaller=false`);
      }
      if (Array.isArray(sizeGates.requiredFixtures)) {
        const absentRequired = BENCHMARK_REQUIRED_SIZE_FIXTURES.filter((fixture) => !sizeGates.requiredFixtures.includes(fixture));
        if (absentRequired.length > 0) {
          size.block(`${file}: benchmark size gate does not require fixture(s) ${absentRequired.join(", ")}`);
        }
      }
      if (typeof sizeGates.met50PctRuntimeObjective === "boolean") {
        sizeObjective50Met = sizeObjective50Met !== false && sizeGates.met50PctRuntimeObjective;
        size.note(`50% stripped runtime size objective met: ${sizeGates.met50PctRuntimeObjective} (reported separately)`);
      }
      const fixtures = sizeGates.fixtures ?? report.fixtures?.sizes ?? report.sizeFixtures ?? null;
      if (fixtures && typeof fixtures === "object" && !Array.isArray(fixtures) && sizeOutcome === "pass") {
        const missingFixtures = [];
        const failedFixtures = [];
        for (const fixture of BENCHMARK_REQUIRED_SIZE_FIXTURES) {
          const entry = fixtures[fixture] ?? fixtures[fixture.replace("-", "")] ?? null;
          if (!entry) {
            if (fixture === "excalidraw" && sizeGates.wholeSmaller === true) continue;
            missingFixtures.push(fixture);
            continue;
          }
          if (entry.status !== undefined) {
            const entryOutcome = gateStatusOutcome(entry.status, fixture);
            if (entryOutcome === "fail") {
              failedFixtures.push(fixture);
              continue;
            }
            if (entryOutcome === "blocked") {
              missingFixtures.push(fixture);
              continue;
            }
          }
          const wholeSmaller = entry.wholeSmaller !== false && (typeof entry.wholeDeltaBytes === "number"
            ? entry.wholeDeltaBytes < 0 : entry.wholeSmaller === true);
          if (!wholeSmaller) failedFixtures.push(fixture);
          if (entry.installedSmaller === false || entry.movedBytesDetected === true) failedFixtures.push(`${fixture} installed`);
        }
        if (failedFixtures.length > 0) {
          size.fail(`${file}: complete distribution is not smaller for fixture(s) ${failedFixtures.join(", ")}`);
        }
        if (missingFixtures.length > 0) {
          size.block(`${file}: size evidence for fixture(s) ${missingFixtures.join(", ")} is missing`);
        }
        if (failedFixtures.length === 0 && missingFixtures.length === 0) {
          size.pass(`${file}: required counter, virtual-list and Excalidraw complete distributions are smaller than baseline`);
        }
        const allFixtures = Object.entries(fixtures).filter(([, entry]) => entry && typeof entry === "object");
        if (allFixtures.length > 0) {
          const smaller = allFixtures.filter(([, entry]) =>
            entry.wholeSmaller === true || (typeof entry.wholeDeltaBytes === "number" && entry.wholeDeltaBytes < 0)
          ).length;
          const names = allFixtures.map(([name]) => name).join(", ");
          size.note(`${file}: ${smaller}/${allFixtures.length} reported fixture distributions are smaller than baseline (${names})`);
        }
      } else if (sizeOutcome === "pass") {
        size.block(`${file}: counter, virtual-list and Excalidraw size deltas are missing from the benchmark report`);
      }
    }
    perf.note(`${file}: candidate variant ${candidate.variant} paired against baseline variant A on ${reportPlatform} (${report.environment?.host?.platform ?? "unknown host"})`);
  }
  for (const platform of requiredPlatforms) {
    if (!coveredPlatforms.has(platform)) {
      const message = `no paired benchmark report covers required platform ${platform}`;
      for (const criterion of needBenchmark) criterion.block(message);
    }
  }
  return sizeObjective50Met;
}

function validateSigning(criterion, signingFiles, requiredPlatforms) {
  if (signingFiles.length === 0) {
    criterion.block("no production signed-artifact report supplied; this opt-in workflow never signs or publishes artifacts");
    return;
  }
  let covered = new Map();
  for (const file of signingFiles) {
    const loaded = safeLoadJson(file, "signing report", criterion.failures);
    if (!loaded.ok) continue;
    const report = loaded.json;
    criterion.evidence.push(loaded.info);
    if (report.schema !== SCHEMA.signing) {
      criterion.fail(`${file}: unexpected signing schema ${JSON.stringify(report.schema)}`);
      continue;
    }
    if (report.production !== true) {
      criterion.fail(`${file}: signing report is not marked production=true`);
      continue;
    }
    if (report.signed !== true || report.verified !== true) {
      criterion.fail(`${file}: signing report does not confirm signed and verified production artifacts`);
      continue;
    }
    if (report.ephemeral === true) {
      criterion.fail(`${file}: ephemeral/test-key signatures are not production signing`);
      continue;
    }
    const artifacts = Array.isArray(report.artifacts) ? report.artifacts : [];
    if (artifacts.length === 0) {
      criterion.fail(`${file}: signing report has no signed artifacts`);
      continue;
    }
    for (const artifact of artifacts) {
      if (!requiredPlatforms.includes(artifact.platform)) continue;
      if (artifact.verified !== true || typeof artifact.signature !== "string" || artifact.signature.length === 0) {
        criterion.fail(`${file}: signed artifact for ${artifact.platform} lacks a verified signature`);
        continue;
      }
      if (typeof artifact.sha256 !== "string" || !/^[0-9a-f]{64}$/i.test(artifact.sha256)) {
        criterion.fail(`${file}: signed artifact for ${artifact.platform} lacks a SHA-256 digest`);
        continue;
      }
      if (!covered.has(artifact.platform)) covered.set(artifact.platform, []);
      covered.get(artifact.platform).push(artifact);
    }
  }
  for (const platform of requiredPlatforms) {
    if (!covered.has(platform)) criterion.block(`no production-signing report covers ${platform}`);
    else criterion.pass(`${platform}: production artifact signature verified (${covered.get(platform).length} artifact(s))`);
  }
}

function validateFeatures(featureFiles, claims, claimsErrors) {
  const features = {};
  const reports = new Map();
  for (const file of featureFiles) {
    try {
      const report = readJsonFile(file);
      if (!report || typeof report !== "object" || Array.isArray(report)) throw new Error("feature report is not a JSON object");
      if (report.schema !== SCHEMA.feature) throw new Error(`unexpected schema ${JSON.stringify(report.schema)}`);
      if (typeof report.feature !== "string" || report.feature.length === 0) throw new Error("missing feature id");
      if (!reports.has(report.feature)) reports.set(report.feature, []);
      reports.get(report.feature).push({ file: path.resolve(file), report });
    } catch (error) {
      claimsErrors.push(`feature report ${file}: ${error.message}`);
    }
  }
  for (const id of KNOWN_FEATURES) {
    const claimed = claims.has(id);
    if (!claimed) {
      features[id] = { id, claimed: false, status: "not-claimed", detail: "feature not claimed for promotion in this evaluation" };
      continue;
    }
    const entries = reports.get(id) ?? [];
    if (entries.length === 0) {
      features[id] = { id, claimed: true, status: "blocked", detail: "claimed feature has no feature evidence report" };
      continue;
    }
    let status = "pass";
    const details = [];
    for (const { file, report } of entries) {
      if (report.ok !== true) {
        status = "fail";
        details.push(`${file}: feature report ok is not true`);
      }
      if (Array.isArray(report.criteria)) {
        for (const item of report.criteria) {
          const passed = item?.ok === true || item?.status === "pass" || item?.status === "passed";
          if (!passed) {
            status = "fail";
            details.push(`${file}: criterion ${item?.id ?? "?"} did not pass`);
          }
        }
      }
    }
    features[id] = { id, claimed: true, status, detail: details.length > 0 ? details.join("; ") : `feature evidence passed (${entries.length} report(s))` };
  }
  for (const extra of reports.keys()) {
    if (!KNOWN_FEATURES.includes(extra)) {
      features[extra] = { id: extra, claimed: false, status: "not-claimed", detail: "unknown feature id in evidence; ignored for promotion" };
    }
  }
  return features;
}

async function evaluateGateRun({
  "evidence-dir": evidenceDir,
  evidence,
  smoke,
  rollback,
  audit,
  matrix,
  benchmark,
  accessibility,
  traces,
  signing,
  feature,
  claim,
  platforms,
  out: _out,
  generatedAt = new Date().toISOString(),
}) {
  const options = {
    "evidence-dir": evidenceDir,
    evidence,
    smoke,
    rollback,
    audit,
    matrix,
    benchmark,
    accessibility,
    traces,
    signing,
    feature,
    claim,
  };
  const requiredPlatforms = normalizeRequiredPlatforms(platforms);

  const inputs = resolveEvidenceInputs(options);
  const criteria = [];
  const evidenceByPlatform = new Map();
  const errors = [...inputs.errors];

  // Per-feature claims and reports.
  const claims = new Set();
  const claimsErrors = [];
  if (claim) {
    for (const value of claim) {
      for (const part of String(value).split(",").map((item) => item.trim()).filter(Boolean)) {
        if (!KNOWN_FEATURES.includes(part)) claimsErrors.push(`unknown claimed feature ${JSON.stringify(part)}`);
        else claims.add(part);
      }
    }
  }
  if (inputs.dir) {
    for (const name of ["features.json", "feature-claims.json"]) {
      const file = path.join(inputs.dir, name);
      if (!fs.existsSync(file)) continue;
      try {
        const raw = readJsonFile(file);
        const declared = raw?.claims ?? raw?.features;
        const list = Array.isArray(declared) ? declared
          : declared && typeof declared === "object"
            ? Object.keys(declared).filter(key => declared[key] === true)
            : null;
        if (!list) throw new Error("expected feature claims as an array or object");
        for (const id of list) {
          if (!KNOWN_FEATURES.includes(id)) claimsErrors.push(`${name}: unknown claimed feature ${JSON.stringify(id)}`);
          else claims.add(id);
        }
      } catch (error) {
        claimsErrors.push(`${name}: ${error.message}`);
      }
    }
  }

  // 1. Paired build evidence.
  const evidenceCriterion = new Criterion("paired-build-evidence", "build", "Paired V8 and compact dist builds with provenance");
  for (const platform of requiredPlatforms) {
    const entry = inputs.byPlatform.evidence.get(platform) ?? null;
    const data = validateEvidencePlatform(evidenceCriterion, platform, entry);
    if (data) {
      evidenceByPlatform.set(platform, data);
      recordStage(data, "build", data.report);
      for (const kind of ["smoke", "rollback"]) {
        const report = inputs.byPlatform[kind].get(platform)?.json;
        const durations = Array.isArray(report?.cases) ? report.cases.map(c => c?.durationMs).filter(Number.isFinite) : [];
        recordStage(data, kind, report, durations);
      }
      evidenceCriterion.pass(`${platform}: compact ${data.compactSha.slice(0, 16)}… (${data.report.artifacts.compact.artifact.size} B), reference ${data.referenceSha.slice(0, 16)}… (${data.report.artifacts.reference.artifact.size} B)`);
    }
  }
  for (const error of inputs.errors) evidenceCriterion.fail(`evidence input: ${error}`);
  const revisions = new Set([...evidenceByPlatform.values()].map((entry) => entry.gitRevision).filter(Boolean));
  const cargoLocks = new Set([...evidenceByPlatform.values()].map((entry) => entry.cargoLockSha).filter(Boolean));
  const packageLocks = new Set([...evidenceByPlatform.values()].map((entry) => entry.packageLockSha).filter(Boolean));
  const toolchains = new Set([...evidenceByPlatform.values()].map((entry) => entry.rustToolchainSha).filter(Boolean));
  if (evidenceByPlatform.size > 0) {
    if (revisions.size > 1) evidenceCriterion.fail(`platform evidence reports disagree on git revision (${[...revisions].join(", ")})`);
    if (cargoLocks.size > 1) evidenceCriterion.fail(`platform evidence reports disagree on Cargo.lock digest`);
    if (packageLocks.size > 1) evidenceCriterion.fail(`platform evidence reports disagree on package-lock.json digest`);
    if (toolchains.size > 1) evidenceCriterion.fail(`platform evidence reports disagree on rust-toolchain.toml digest`);
  }
  criteria.push(evidenceCriterion);

  // 2. Smoke and negative tests.
  const smokeCriterion = new Criterion("smoke-and-negatives", "build", "Smoke tests, negative artifact rejection and screenshot checks");
  for (const platform of requiredPlatforms) {
    validateSmokePlatform(
      smokeCriterion,
      platform,
      inputs.byPlatform.smoke.get(platform) ?? null,
      evidenceByPlatform.get(platform),
    );
  }
  // Remember which platforms ran on the software GPU adapter for the safety criterion.
  const softwareGpuPlatforms = [];
  for (const platform of requiredPlatforms) {
    const entry = inputs.byPlatform.smoke.get(platform);
    if (entry?.json?.options?.gpuAdapter === "software" && entry.json.options.noGpu !== true) {
      softwareGpuPlatforms.push(platform);
    }
  }
  criteria.push(smokeCriterion);

  // 3. Rollback rehearsal.
  const rollbackCriterion = new Criterion("rollback-rehearsal", "safety", "Disposable update/rollback rehearsal with injected failures");
  for (const platform of requiredPlatforms) {
    validateRollbackPlatform(
      rollbackCriterion,
      platform,
      inputs.byPlatform.rollback.get(platform) ?? null,
      evidenceByPlatform.get(platform),
    );
  }
  criteria.push(rollbackCriterion);
  const comparisons = new Criterion("packaged-apps", "compatibility", "Six applications packaged in all three runtime modes");
  const installation = new Criterion("offline-installation", "safety", "Native installation, damaged update, upgrade, rollback and reinstall");
  for (const platform of requiredPlatforms) {
    checkDesktopEvidence(platform, evidenceByPlatform.get(platform), comparisons, installation);
  }
  criteria.push(comparisons, installation);

  // 4. V8 exclusion audit.
  const auditCriterion = new Criterion("v8-exclusion", "safety", "V8 exclusion from graph, binary, map and runtime load trace");
  validateAudit(auditCriterion, inputs.audits, requiredPlatforms, evidenceByPlatform);
  criteria.push(auditCriterion);

  // 5. Compatibility matrix, split across the M8 release-check rows.
  const matrixReact = new Criterion("react-and-dom", "compatibility", "React 18/19 suites and applicable Web Platform Tests");
  const matrixApps = new Criterion("existing-applications", "compatibility", "Library, Workbench, frame-preview and app interaction checkpoints");
  const matrixExcal = new Criterion("excalidraw", "compatibility", "Unmodified Excalidraw 20/20 checkpoints and 10/10 scenes");
  const matrixA11y = new Criterion("accessibility-and-input", "compatibility", "Accessibility names, roles, state, keyboard, pointer and IME comparisons");
  const matrixNegatives = new Criterion("matrix-negatives", "safety", "Wrong-runtime and corruption negatives from the compatibility matrix");
  const accessibilityState = { passed: new Set(), attempted: new Set(), failed: false };
  validateMatrix(
    {
      react: matrixReact,
      apps: matrixApps,
      excal: matrixExcal,
      a11y: matrixA11y,
      negatives: matrixNegatives,
    },
    inputs.matrices,
    requiredPlatforms,
    evidenceByPlatform,
    inputs.accessibility,
    accessibilityState,
  );
  criteria.push(matrixReact, matrixApps, matrixExcal, matrixA11y, matrixNegatives);

  const tracesCriterion = new Criterion("interaction-traces", "compatibility", "Platform source and bytecode interaction traces with Chromium/V8 parity");
  validateTraces(tracesCriterion, inputs.traces, requiredPlatforms, evidenceByPlatform);
  criteria.push(tracesCriterion);

  // 6. Timed benchmarks and independent desktop distribution measurements.
  const perfCriterion = new Criterion("performance", "performance", "Existing M0/Excalidraw absolute performance budgets");
  const relativeCriterion = new Criterion("relative-changes", "performance", "Relative startup, input latency, frame pacing and memory gates");
  const sizeCriterion = new Criterion("size", "size", "Smaller complete distributions and reported 50% runtime objective");
  const desktopSize = validateDesktopSize(sizeCriterion, inputs.dir, requiredPlatforms, evidenceCriterion);
  const sizeObjective50Met = validateBenchmark(
    { perf: perfCriterion, relative: relativeCriterion, size: sizeCriterion },
    inputs.benchmarks,
    requiredPlatforms,
    evidenceByPlatform,
    desktopSize,
  );
  criteria.push(perfCriterion, relativeCriterion, sizeCriterion);

  // 7. Safety and portability (negative artifacts already in smoke, rollback,
  // software GPU fallback, and production signing handled separately).
  const safetyCriterion = new Criterion("safety-and-portability", "safety", "Malformed artifacts, teardown, software GPU fallback and previous-version recovery");
  if (smokeCriterion.status === "pass") safetyCriterion.pass("smoke negatives rejected malformed/truncated/corrupt packs without crash or hang");
  else if (smokeCriterion.status === "fail") safetyCriterion.fail("smoke negatives or teardown checks failed");
  else safetyCriterion.block("smoke negative evidence incomplete");
  if (rollbackCriterion.status === "pass") safetyCriterion.pass("disposable update/rollback rehearsal restored byte-identical previous fixtures");
  else if (rollbackCriterion.status === "fail") safetyCriterion.fail("rollback rehearsal failed");
  else safetyCriterion.block("rollback rehearsal evidence incomplete");
  if (matrixNegatives.status === "pass") safetyCriterion.pass("matrix wrong-runtime/corruption negatives passed");
  else if (matrixNegatives.status === "fail") safetyCriterion.fail("matrix wrong-runtime/corruption negatives failed");
  else safetyCriterion.block("matrix wrong-runtime/corruption negative evidence incomplete");
  if (softwareGpuPlatforms.length > 0) {
    safetyCriterion.pass(`software GPU fallback exercised on ${softwareGpuPlatforms.join(", ")}`);
  } else {
    safetyCriterion.block("no platform smoke report recorded software GPU adapter execution");
  }
  safetyCriterion.note("offline launch is not independently certified by this workflow (no network namespace isolation or packet-level assertion is performed)");
  criteria.push(safetyCriterion);

  // 8. Production signed artifacts.
  const signingCriterion = new Criterion("signed-artifacts", "release", "Production release artifacts signed and signature-verified on every platform");
  validateSigning(signingCriterion, inputs.signing, requiredPlatforms);
  criteria.push(signingCriterion);

  // Feature claims.
  const features = validateFeatures(inputs.features, claims, claimsErrors);
  const featureCriteria = [];
  for (const error of claimsErrors) {
    const criterion = new Criterion("feature-claims", "feature", "Feature promotion claims");
    criterion.fail(error);
    featureCriteria.push(criterion);
  }
  for (const id of KNOWN_FEATURES) {
    if (features[id]?.claimed) {
      const criterion = new Criterion(`feature-${id}`, "feature", `Claimed feature ${id} promotion evidence`);
      const feature = features[id];
      if (feature.status === "pass") criterion.pass(feature.detail);
      else if (feature.status === "fail") criterion.fail(feature.detail);
      else criterion.block(feature.detail);
      featureCriteria.push(criterion);
    }
  }
  criteria.push(...featureCriteria);

  const baseCriteria = criteria.filter((criterion) => !criterion.id.startsWith("feature-") && criterion.id !== "feature-claims");
  const overallStatus = baseCriteria.some((criterion) => criterion.status === "fail") ||
    featureCriteria.some((criterion) => criterion.status === "fail")
    ? "fail"
    : baseCriteria.some((criterion) => criterion.status === "blocked") ||
        featureCriteria.some((criterion) => criterion.status === "blocked")
      ? "blocked"
      : "pass";
  const compactRuntimeStatus = overallStatus === "pass" ? "pass" : overallStatus;
  const featureVerdicts = {
    "compact-runtime": {
      claimed: true,
      status: compactRuntimeStatus,
      detail: overallStatus === "pass"
        ? "all required M8 compact runtime criteria passed"
        : overallStatus === "fail"
          ? "one or more required M8 criteria failed"
          : "one or more required M8 evidence items are missing or blocked",
    },
    ...features,
  };

  const limitations = [
    "This workflow never publishes or uses production signing secrets; the signed-artifacts criterion remains blocked until a production signing report is supplied externally.",
    "Production signing verification is outside this workflow; ephemeral ML-DSA-65 fixture signing in the rollback report proves the signing/manifest tooling but is not production signing.",
    "Offline launch is exercised only by the separate application/matrix harnesses; this workflow does not isolate a network namespace or assert absence of network syscalls.",
    "Benchmark and compatibility matrix evidence must be supplied from their own harnesses; missing reports or incomplete lanes keep the gate blocked rather than passing by inference.",
  ];

  const report = {
    schema: SCHEMA.gate,
    generatedAt,
    platform: hostPlatformId(),
    mode: "evaluation",
    requiredPlatforms,
    verdict: overallStatus,
    promotionAllowed: false,
    replacesDefault: false,
    criteria: criteria.map((criterion) => criterion.toJson()),
    features: featureVerdicts,
    sizeObjective50Met,
    fixtureSizeVerdict: sizeCriterion.status === "blocked" ? null : sizeCriterion.status === "pass",
    evidence: {
      platformEvidence: Object.fromEntries(
        [...evidenceByPlatform.entries()].map(([platform, data]) => [
          platform,
          {
            file: data.file,
            workflowRun: data.report.source?.workflowRun ?? null,
            stages: data.stages,
            matrixComplete: data.matrixComplete,
            matrixVariant: data.matrixVariant,
            matrixRevision: data.matrixRevision,
            benchmarkVariant: data.benchmarkVariant,
            benchmarkRevision: data.benchmarkRevision,
            compactSha256: data.compactSha,
            referenceSha256: data.referenceSha,
            gitRevision: data.gitRevision,
            cargoLockSha256: data.cargoLockSha,
            packageLockSha256: data.packageLockSha,
            rustToolchainSha256: data.rustToolchainSha,
            descriptor: data.descriptor,
          },
        ]),
      ),
      auditReports: inputs.audits.map((file) => ({ path: file, sha256: sha256File(file) })),
      matrixReports: inputs.matrices.map((file) => ({ path: file, sha256: sha256File(file) })),
      benchmarkReports: inputs.benchmarks.map((file) => ({ path: file, sha256: sha256File(file) })),
      accessibilityReports: inputs.accessibility.map((file) => ({ path: file, sha256: sha256File(file) })),
      traceReports: inputs.traces.map((file) => ({ path: file, sha256: sha256File(file) })),
      signingReports: inputs.signing.map((file) => ({ path: file, sha256: sha256File(file) })),
    },
    errors,
    limitations,
  };
  return report;
}

function extractRunBinding(report) {
  const platforms = Array.isArray(report?.requiredPlatforms) ? [...report.requiredPlatforms].sort() : [];
  const byPlatform = {};
  for (const platform of platforms) {
    const entry = report?.evidence?.platformEvidence?.[platform] ?? null;
    byPlatform[platform] = {
      variant: entry?.matrixVariant ?? null,
      compactSha256: entry?.compactSha256 ?? null,
      referenceSha256: entry?.referenceSha256 ?? null,
      gitRevision: entry?.gitRevision ?? null,
      cargoLockSha256: entry?.cargoLockSha256 ?? null,
      packageLockSha256: entry?.packageLockSha256 ?? null,
      rustToolchainSha256: entry?.rustToolchainSha256 ?? null,
    };
  }
  const claims = Object.keys(report.features).filter(key => report.features[key].claimed).sort();
  return { platforms, byPlatform, claims };
}

// Diagnostic verdicts may cover a subset of platforms or legacy reports.
// Only full, independently collected desktop runs are eligible for promotion.
function readinessProblem(report) {
  if (report.verdict !== "pass") return `run verdict is ${report.verdict}`;
  if (!DEFAULT_PLATFORMS.every(p => report.requiredPlatforms.includes(p))) {
    return "release readiness requires all three desktop platforms";
  }
  const primary = report.evidence.platformEvidence[DEFAULT_PLATFORMS[0]];
  const first = primary.workflowRun;
  for (const platform of report.requiredPlatforms) {
    const evidence = report.evidence.platformEvidence[platform];
    if (!/^[0-9a-f]{40}$/.test(evidence.gitRevision)) return `${platform} needs a full Git revision`;
    const run = evidence.workflowRun;
    if (!run || ![run.id, run.number].every(v => typeof v === "string" && /^[1-9][0-9]*$/.test(v)) ||
        typeof run.workflow !== "string" || !run.workflow.trim()) {
      return `${platform} lacks a valid workflow run identity`;
    }
    if (!first || run.id !== first.id || run.number !== first.number || run.workflow !== first.workflow) {
      return `${platform} belongs to a different workflow run`;
    }
    if (!evidence.matrixComplete) return `${platform} lacks complete native compatibility results`;
    if (evidence.matrixRevision !== evidence.gitRevision || evidence.benchmarkRevision !== evidence.gitRevision) {
      return `${platform} matrix and benchmark must identify the paired revision`;
    }
    if (!["B", "C", "D", "E", "F"].includes(evidence.matrixVariant) ||
        evidence.matrixVariant !== evidence.benchmarkVariant || evidence.matrixVariant !== primary.matrixVariant) {
      return `${platform} matrix and benchmark must cover the same compact variant`;
    }
    for (const stage of RUN_STAGES) {
      const observation = evidence.stages[stage];
      if (!observation?.generatedAt || (stage !== "build" && !observation.digest)) {
        return `${platform} needs one dated ${stage} report with execution observations`;
      }
    }
  }
  return null;
}

function replayProblem(older, newer) {
  const before = older.evidence.platformEvidence;
  const after = newer.evidence.platformEvidence;
  const platform = DEFAULT_PLATFORMS[0];
  const previous = before[platform].workflowRun;
  const current = after[platform].workflowRun;
  if (current.workflow !== previous.workflow || BigInt(current.id) <= BigInt(previous.id) ||
      BigInt(current.number) !== BigInt(previous.number) + 1n) {
    return "expected distinct, consecutive workflow runs in increasing order";
  }
  for (const name of newer.requiredPlatforms) {
    for (const stage of RUN_STAGES) {
      const a = before[name].stages[stage];
      const b = after[name].stages[stage];
      if (a.generatedAt >= b.generatedAt) return `${name} ${stage} timestamp did not advance`;
      if (a.digest && a.digest === b.digest) return `${name} ${stage} observations were replayed`;
    }
  }
  return null;
}

function bindingDifferences(left, right) {
  const differences = [];
  if (left.claims.join(",") !== right.claims.join(",")) differences.push("feature claims differ");
  const platforms = new Set([...(left.platforms ?? []), ...(right.platforms ?? [])]);
  if (JSON.stringify(left.platforms ?? []) !== JSON.stringify(right.platforms ?? [])) {
    differences.push(`required platforms differ (${(left.platforms ?? []).join(",")} vs ${(right.platforms ?? []).join(",")})`);
  }
  for (const platform of [...platforms].sort()) {
    const a = left.byPlatform?.[platform];
    const b = right.byPlatform?.[platform];
    if (!a || !b) {
      differences.push(`${platform} binding is missing in one run`);
      continue;
    }
    for (const field of ["variant", "compactSha256", "referenceSha256", "gitRevision", "cargoLockSha256", "packageLockSha256", "rustToolchainSha256"]) {
      if ((a[field] ?? null) !== (b[field] ?? null)) {
        differences.push(`${platform} ${field} differs (${a[field] ?? "missing"} vs ${b[field] ?? "missing"})`);
      }
    }
  }
  return differences;
}

function summarizeRunForReadiness(entry) {
  if (!entry.report) {
    return {
      label: entry.label,
      path: entry.path,
      verdict: "fail",
      clean: false,
      cleanReason: `run evaluation failed: ${entry.error ?? "no report"}`,
      error: entry.error ?? "no report",
      requiredPlatforms: [],
      binding: { platforms: [], byPlatform: {} },
      nonPassCriteria: [],
      errors: [entry.error ?? "run evaluation failed"],
    };
  }
  const report = entry.report;
  const issue = readinessProblem(report);
  const nonPassCriteria = report.criteria.filter(c => c.status !== "pass").map(({ id, status }) => ({ id, status }));
  return {
    label: entry.label,
    path: entry.path,
    verdict: report.verdict,
    workflowRun: report.evidence.platformEvidence[report.requiredPlatforms[0]]?.workflowRun ?? null,
    clean: !issue,
    cleanReason: issue ?? "all required criteria and per-platform artifact bindings passed",
    requiredPlatforms: report.requiredPlatforms ?? [],
    binding: extractRunBinding(report),
    nonPassCriteria,
    errors: Array.isArray(report.errors) ? report.errors : [],
  };
}

function computeReleaseReadiness(runEntries, { requiredCleanRuns = REQUIRED_CLEAN_RUNS } = {}) {
  const runs = runEntries.map(summarizeRunForReadiness);
  const blockers = [];
  let consecutiveCleanRuns = 0;
  let bindingConsistent = true;
  for (let i = runs.length - 1; i >= 0; i--) {
    const run = runs[i];
    let issue = run.clean ? null : run.cleanReason;
    if (!issue && i + 1 < runs.length) {
      const next = runs[i + 1];
      const differences = bindingDifferences(run.binding, next.binding);
      if (differences.length) {
        issue = `runs do not bind the same source/artifacts: ${differences.slice(0, 6).join("; ")}`;
        if (consecutiveCleanRuns < requiredCleanRuns) bindingConsistent = false;
      } else if (run.path && run.path === next.path) {
        issue = "duplicate run path";
      } else {
        issue = replayProblem(runEntries[i].report, runEntries[i + 1].report);
      }
    }
    if (issue) {
      if (consecutiveCleanRuns < requiredCleanRuns) blockers.push(`${run.label}: ${issue}`);
      break;
    }
    consecutiveCleanRuns++;
  }
  const ready = consecutiveCleanRuns >= requiredCleanRuns;
  if (!ready) blockers.push(`requires ${requiredCleanRuns} consecutive clean runs; found ${consecutiveCleanRuns}`);
  const status = ready ? "ready" : runs.at(-1)?.verdict === "fail" ? "fail" : "blocked";
  return {
    requiredCleanRuns,
    totalRuns: runEntries.length,
    cleanRunCount: consecutiveCleanRuns,
    consecutiveCleanRuns,
    totalCleanRuns: runs.filter((run) => run.clean).length,
    ready,
    status,
    bindingConsistent,
    blockers,
    runs,
  };
}

function listRunDirs(value) {
  if (value === undefined || value === null) return [];
  if (Array.isArray(value)) return value.filter((item) => typeof item === "string" && item.length > 0).flatMap(listRunDirs);
  if (typeof value === "string") return value.split(",").map((item) => item.trim()).filter(Boolean);
  return [];
}

export async function evaluateReleaseGate(inputOptions = {}) {
  const generatedAt = inputOptions.generatedAt ?? inputOptions["generated-at"] ?? new Date().toISOString();
  const rawEvidenceDir = inputOptions["evidence-dir"] ?? inputOptions.evidenceDir ?? null;
  let evidenceDirs;
  if (Array.isArray(rawEvidenceDir)) {
    evidenceDirs = [...rawEvidenceDir];
  } else if (rawEvidenceDir) {
    if (typeof rawEvidenceDir === "string" && rawEvidenceDir.includes(",") && !fs.existsSync(rawEvidenceDir)) {
      evidenceDirs = listRunDirs(rawEvidenceDir);
    } else {
      evidenceDirs = [rawEvidenceDir];
    }
  } else {
    evidenceDirs = listRunDirs(inputOptions.evidenceDirs);
  }
  const runDirs = listRunDirs(inputOptions["run-dir"] ?? inputOptions.runDirs ?? inputOptions.runs);
  const currentDir = evidenceDirs.pop() ?? runDirs.pop() ?? null;
  const priorDirs = [
    ...listRunDirs(inputOptions["previous-run-dir"] ?? inputOptions.previousRunDirs),
    ...runDirs,
    ...evidenceDirs,
  ];
  const requiredCleanRuns = Number.isInteger(inputOptions["required-clean-runs"])
    ? Math.max(REQUIRED_CLEAN_RUNS, inputOptions["required-clean-runs"])
    : (Number.isInteger(inputOptions.requiredCleanRuns)
      ? Math.max(REQUIRED_CLEAN_RUNS, inputOptions.requiredCleanRuns)
      : REQUIRED_CLEAN_RUNS);
  const currentOptions = {
    ...inputOptions,
    "evidence-dir": currentDir,
    generatedAt,
  };
  const currentReport = await evaluateGateRun(currentOptions);
  const runEntries = [];
  for (const [index, priorDir] of priorDirs.entries()) {
    const resolvedPrior = path.resolve(priorDir);
    // A saved gate summary is not independently verifiable evidence. Always
    // run the same complete validators on the underlying inputs.
    if (!fs.statSync(resolvedPrior, { throwIfNoEntry: false })?.isDirectory()) {
      runEntries.push({ label: `previous-${index + 1}`, path: resolvedPrior, report: null,
        error: "expected an original evidence directory, not a gate summary" });
      continue;
    }
    // Do not leak any explicit current-run files into earlier evaluations.
    const priorOptions = {
      "evidence-dir": priorDir,
      platforms: inputOptions.platforms,
      claim: inputOptions.claim,
      generatedAt,
    };
    try {
      const priorReport = await evaluateGateRun(priorOptions);
      runEntries.push({ label: `previous-${index + 1}`, path: resolvedPrior, report: priorReport });
    } catch (error) {
      runEntries.push({ label: `previous-${index + 1}`, path: resolvedPrior, error: error.message, report: null });
    }
  }
  runEntries.push({
    label: "current",
    path: currentDir ? path.resolve(currentDir) : null,
    report: currentReport,
  });
  const readiness = computeReleaseReadiness(runEntries, { requiredCleanRuns });
  currentReport.releaseReadiness = readiness;
  currentReport.readiness = readiness;
  currentReport.releaseReady = readiness.ready;
  currentReport.requiredCleanRuns = readiness.requiredCleanRuns;
  currentReport.cleanRunCount = readiness.consecutiveCleanRuns;
  currentReport.promotionAllowed = currentReport.verdict === "pass" && readiness.ready;
  currentReport.limitations = [
    ...(currentReport.limitations ?? []),
    "Run identities and timings are supplied by the evidence producer. Use original reports from trusted workflow artifacts.",
    `Release readiness requires ${requiredCleanRuns} consecutive clean desktop workflows with matching revisions, artifact digests and claims. This evaluation has ${readiness.consecutiveCleanRuns}.`,
  ];
  if (inputOptions.out) writeJsonAtomic(assertOutputFile(inputOptions.out), currentReport);
  return currentReport;
}

function printSummary(report, destination) {
  const lines = [];
  lines.push(`release gate: ${report.verdict.toUpperCase()} (promotionAllowed=${report.promotionAllowed}, platforms=${report.requiredPlatforms.join(",")})`);
  if (report.releaseReadiness) {
    const readiness = report.releaseReadiness;
    lines.push(`  release readiness: ${String(readiness.status).toUpperCase()} (ready=${readiness.ready}, consecutiveCleanRuns=${readiness.consecutiveCleanRuns}/${readiness.requiredCleanRuns}, bindingConsistent=${readiness.bindingConsistent})`);
    for (const blocker of readiness.blockers.slice(0, 4)) lines.push(`      readiness: ${blocker}`);
  }
  for (const criterion of report.criteria) {
    lines.push(`  [${criterion.status}] ${criterion.id}: ${criterion.title}`);
    for (const failure of criterion.failures.slice(0, 3)) lines.push(`      fail: ${failure}`);
    for (const missing of criterion.missingEvidence.slice(0, 3)) lines.push(`      missing: ${missing}`);
  }
  for (const [id, feature] of Object.entries(report.features)) {
    lines.push(`  feature ${id}: ${feature.status} (claimed=${feature.claimed})`);
  }
  lines.push(`  size objective (50% stripped runtime): ${report.sizeObjective50Met === null ? "not reported" : report.sizeObjective50Met}`);
  if (report.errors.length > 0) {
    lines.push("  evaluation errors:");
    for (const error of report.errors) lines.push(`    - ${error}`);
  }
  if (destination) lines.push(`  report: ${destination} (${sha256File(destination)})`);
  process.stdout.write(`${lines.join("\n")}\n`);
}

function normalizeRepeatedEvidenceDirs(argv) {
  const occurrences = [];
  for (let index = 0; index < argv.length; index += 1) {
    const token = argv[index];
    if (token === "--evidence-dir") {
      occurrences.push({ index, kind: "separate", valueIndex: index + 1 });
      index += 1;
    } else if (token.startsWith("--evidence-dir=")) {
      occurrences.push({ index, kind: "equals" });
    }
  }
  if (occurrences.length <= 1) return argv;
  const rewritten = [...argv];
  for (const occurrence of occurrences.slice(0, -1)) {
    if (occurrence.kind === "separate") rewritten[occurrence.index] = "--previous-run-dir";
    else rewritten[occurrence.index] = rewritten[occurrence.index].replace("--evidence-dir=", "--previous-run-dir=");
  }
  return rewritten;
}

async function main(argv) {
  let args;
  try {
    args = parseArgs(normalizeRepeatedEvidenceDirs(argv), CLI_SPEC);
  } catch (error) {
    console.error(`release-gate: ${error.message}\n${usageLine("release-gate.mjs", "[--previous-run-dir <dir>] --evidence-dir <dir> [--required-clean-runs <n>] [--evidence <json>] [--smoke <json>] [--rollback <json>] [--audit <json>] [--matrix <json>] [--benchmark <json>] [--accessibility <json>] [--signing <json>] [--feature <json>] [--claim <csv>] [--platforms <csv>] [--out <gate.json>] [--mode <enforce|report>] [--json]")}`);
    return 2;
  }
  const mode = args.mode ?? "enforce";
  if (mode !== "enforce" && mode !== "report") {
    console.error(`release-gate: --mode must be enforce or report, got ${JSON.stringify(mode)}`);
    return 2;
  }
  try {
    const report = await evaluateReleaseGate(args);
    if (args.json) process.stdout.write(`${JSON.stringify(report, null, 2)}\n`);
    else printSummary(report, args.out ? assertOutputFile(args.out) : null);
    if (mode === "report") return 0;
    if (report.verdict === "fail") return 1;
    if (report.verdict === "blocked") return 2;
    return report.releaseReadiness?.ready === true ? 0 : 2;
  } catch (error) {
    console.error(`release-gate: ${error.message}`);
    return 1;
  }
}

const isMain = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  process.exitCode = await main(process.argv.slice(2));
}
