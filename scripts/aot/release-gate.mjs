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

import {
  DEFAULT_PLATFORMS,
  REQUIRED_SIGNING_CASES,
  SCHEMA,
  assertOutputFile,
  hostPlatformId,
  parseArgs,
  readJsonFile,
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
  signing: { type: "string", multiple: true },
  feature: { type: "string", multiple: true },
  claim: { type: "string", multiple: true },
  platforms: { type: "string" },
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
  }).files;
  return { dir, platformDirs, byPlatform, audits, matrices, benchmarks, accessibility, signing, features, errors };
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
  if (!compact?.artifact?.sha256) criterion.fail(`${platform} evidence lacks compact artifact digest`);
  if (!reference?.artifact?.sha256) criterion.fail(`${platform} evidence lacks reference artifact digest`);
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
  if (!revision) criterion.fail(`${platform} evidence has no git revision`);
  for (const lockName of ["Cargo.lock", "package-lock.json", "rust-toolchain.toml"]) {
    if (!report.source?.lockfiles?.[lockName]?.present) criterion.fail(`${platform} evidence is missing ${lockName} digest`);
  }
  for (const check of report.checks ?? []) {
    if (check.ok === false) criterion.fail(`${platform} evidence check ${check.id} failed: ${check.detail}`);
  }
  if (Array.isArray(report.errors) && report.errors.length > 0) {
    criterion.fail(`${platform} evidence errors: ${report.errors.join("; ")}`);
  }
  return {
    report,
    file: entry.file,
    platform,
    compactSha: compact?.artifact?.sha256 ?? null,
    referenceSha: reference?.artifact?.sha256 ?? null,
    gitRevision: revision ?? null,
    cargoLockSha: report.source?.lockfiles?.["Cargo.lock"]?.sha256 ?? null,
    packageLockSha: report.source?.lockfiles?.["package-lock.json"]?.sha256 ?? null,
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

function validateMatrix(criteria, matrixFiles, requiredPlatforms, evidenceByPlatform, accessibilityFiles) {
  const { react, apps, excal, a11y, negatives } = criteria;
  const all = [react, apps, excal, a11y, negatives];
  if (matrixFiles.length === 0) {
    const message = "no compatibility matrix report supplied (matrix.mjs --milestone M8 --require-complete report)";
    for (const criterion of all) criterion.block(message);
    return null;
  }
  let best = null;
  const coveredPlatforms = new Set();
  const accessibilityEvidence = { explicit: false, matrix: false, failed: false };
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
    const domains = report.domains ?? {};
    const checkLanes = (criterion, names) => {
      for (const lane of names) {
        const data = lanes[lane];
        if (!data) {
          criterion.block(`matrix lane ${lane} is missing`);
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
        const entry = versions.find((item) => item.version === version);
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
      const aotCases = (negativesLane.cases ?? []).filter((item) => item.category === "aot-corruption");
      if (aotCases.length === 0) negatives.block("matrix negatives report has no AOT corruption cases");
      for (const item of aotCases) {
        if (item.compact?.ran !== true) negatives.block(`AOT negative ${item.id} did not run against the live compact runtime`);
      }
    }

    // Accessibility/input evidence can be attached to the matrix report.
    const a11yField = report.accessibility ?? report.accessibilityAndInput ?? null;
    if (a11yField) {
      const passing = a11yField.ok === true || a11yField.status === "passing" || a11yField.verdict === "pass";
      if (passing) {
        accessibilityEvidence.matrix = true;
        a11y.pass(`accessibility/input evidence passed in matrix report ${file}`);
      } else {
        accessibilityEvidence.failed = true;
        a11y.fail(`${file}: accessibility/input evidence in matrix report did not pass`);
      }
    } else if (domains.accessibilityAndInput) {
      const domain = domains.accessibilityAndInput;
      if (domain.status === "pass" && domain.source && domain.source !== "not-supplied") {
        accessibilityEvidence.matrix = true;
        a11y.pass(`accessibility/input domain passed in matrix report ${file} (${domain.source})`);
      } else if (["fail", "failing"].includes(domain.status)) {
        accessibilityEvidence.failed = true;
        a11y.fail(`${file}: accessibility/input domain in matrix report failed`);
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
      continue;
    }
    a11y.evidence.push(info);
    const passing = report.ok === true || report.status === "passing" || report.verdict === "pass";
    if (passing) {
      accessibilityEvidence.explicit = true;
      a11y.pass(`accessibility/input evidence passed from ${file}`);
    } else {
      accessibilityEvidence.failed = true;
      a11y.fail(`${file}: accessibility/input comparison evidence did not pass`);
    }
  }
  if (!accessibilityEvidence.failed && !accessibilityEvidence.explicit && !accessibilityEvidence.matrix) {
    a11y.block("no accessibility/input comparison evidence supplied (matrix report has no accessibility field and no --accessibility report was given)");
  }
  return best;
}

function validateBenchmark(criteria, benchmarkFiles, requiredPlatforms, evidenceByPlatform) {
  const { perf, relative, size } = criteria;
  const all = [perf, relative, size];
  if (benchmarkFiles.length === 0) {
    for (const criterion of all) criterion.block("no M0/paired benchmark report supplied (benchmark.mjs --out <dir>)");
    return { sizeObjective50Met: null, fixtureSizeVerdict: null, candidateReport: null };
  }
  let sizeObjective50Met = null;
  let fixtureSizeVerdict = null;
  let candidateReport = null;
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
    const reportPlatform = report.releaseBinding?.platform ??
      report.environment?.host?.platformId ??
      (report.environment?.host?.platform && report.environment?.host?.arch
        ? `${report.environment.host.platform}-${report.environment.host.arch}`
        : null);
    if (!reportPlatform || !requiredPlatforms.includes(reportPlatform)) {
      const message = `${file}: benchmark report platform ${JSON.stringify(reportPlatform)} does not identify a required platform (${requiredPlatforms.join(", ")})`;
      for (const criterion of all) criterion.block(message);
      continue;
    }
    coveredPlatforms.add(reportPlatform);
    const expectedEvidence = evidenceByPlatform.get(reportPlatform) ?? null;
    const bindingFailures = [];
    const bindingMissing = [];
    if (baseline.runtimeSha256) {
      if (expectedEvidence?.referenceSha && baseline.runtimeSha256 !== expectedEvidence.referenceSha) {
        bindingFailures.push(`baseline runtime SHA-256 ${baseline.runtimeSha256} does not match release reference ${expectedEvidence.referenceSha}`);
      }
    } else {
      bindingMissing.push("baseline artifact lacks runtimeSha256");
    }
    if (candidate.runtimeSha256) {
      if (expectedEvidence?.compactSha && candidate.runtimeSha256 !== expectedEvidence.compactSha) {
        bindingFailures.push(`candidate runtime SHA-256 ${candidate.runtimeSha256} does not match release compact ${expectedEvidence.compactSha}`);
      }
    } else {
      bindingMissing.push("candidate artifact lacks runtimeSha256");
    }
    const releaseBinding = report.releaseBinding ?? null;
    if (releaseBinding) {
      if (Array.isArray(releaseBinding.errors) && releaseBinding.errors.length > 0) {
        bindingFailures.push(`release binding errors: ${releaseBinding.errors.join("; ")}`);
      }
      if (releaseBinding.platform && releaseBinding.platform !== reportPlatform) {
        bindingFailures.push(`release binding platform ${JSON.stringify(releaseBinding.platform)} differs from report platform ${JSON.stringify(reportPlatform)}`);
      }
      if (releaseBinding.bound !== true) {
        if (releaseBinding.evidenceProvided === true || releaseBinding.evidenceFile) {
          bindingFailures.push("release evidence binding did not pass");
        } else {
          bindingMissing.push("benchmark report release binding is unverified");
        }
      }
      if (releaseBinding.compact?.runtimeSha256 && expectedEvidence?.compactSha &&
        releaseBinding.compact.runtimeSha256 !== expectedEvidence.compactSha) {
        bindingFailures.push("release binding compact runtime digest differs from release evidence");
      }
      if (releaseBinding.reference?.runtimeSha256 && expectedEvidence?.referenceSha &&
        releaseBinding.reference.runtimeSha256 !== expectedEvidence.referenceSha) {
        bindingFailures.push("release binding reference runtime digest differs from release evidence");
      }
    } else {
      perf.note(`benchmark report ${file} has no releaseBinding object; bound directly by runtime digests and platform`);
    }
    if (typeof report.environment?.git?.head === "string" && expectedEvidence?.gitRevision &&
      report.environment.git.head !== expectedEvidence.gitRevision) {
      bindingFailures.push(`benchmark git revision ${report.environment.git.head} differs from release evidence ${expectedEvidence.gitRevision}`);
    }
    if (bindingFailures.length > 0) {
      const message = `${file}: ${bindingFailures.join("; ")}`;
      for (const criterion of all) criterion.fail(message);
      continue;
    }
    if (bindingMissing.length > 0) {
      const message = `${file}: ${bindingMissing.join("; ")}`;
      for (const criterion of all) criterion.block(message);
      continue;
    }
    const variantFailures = [];
    if (baseline.variant !== "A") variantFailures.push(`baseline variant is ${baseline.variant}, expected A`);
    if (candidate.variant === "A") variantFailures.push("candidate is variant A, not a compact variant");
    if (baseline.engineId !== "v8") variantFailures.push(`baseline engine is ${baseline.engineId}, expected v8`);
    if (candidate.engineId === "v8" || candidate.engineId === "unknown") {
      variantFailures.push(`candidate engine is ${JSON.stringify(candidate.engineId)}, expected a non-V8 compact engine`);
    }
    if (report.pairVerification?.passed !== true) variantFailures.push("pair verification did not pass");
    if (variantFailures.length > 0) {
      const message = `${file}: ${variantFailures.join("; ")}`;
      for (const criterion of all) criterion.fail(message);
      continue;
    }
    const gates = report.gates ?? {};
    if (gates.verdict !== "pass" || gates.promotionAllowed !== true) {
      const detail = [...(gates.blockers ?? []), ...(gates.missingEvidence ?? [])].join("; ");
      const failing = gates.verdict === "fail" || gates.verdict === "invalid" ||
        gates.promotionVerdict === "fail" || (gates.blockers ?? []).length > 0;
      const message = `${file}: benchmark gates did not pass (verdict=${gates.verdict}, promotionAllowed=${gates.promotionAllowed}): ${detail}`;
      for (const criterion of all) {
        if (failing) criterion.fail(message);
        else criterion.block(message);
      }
      continue;
    }
    if ((gates.blockers ?? []).length > 0) {
      const message = `${file}: benchmark has blockers: ${gates.blockers.join("; ")}`;
      for (const criterion of all) criterion.fail(message);
      continue;
    }
    if ((gates.missingEvidence ?? []).length > 0) {
      const message = `${file}: benchmark has missing evidence: ${gates.missingEvidence.join("; ")}`;
      for (const criterion of all) criterion.block(message);
      continue;
    }
    if (gates.variant?.status !== "pass") {
      const message = `${file}: benchmark variant gate is ${gates.variant?.status ?? "missing"}`;
      for (const criterion of all) criterion.fail(message);
      continue;
    }
    if (gates.validity?.status !== "pass") {
      const message = `${file}: benchmark validity gate is ${gates.validity?.status ?? "missing"}`;
      for (const criterion of all) criterion.fail(message);
      continue;
    }
    if (gates.environment?.status === "invalid") {
      const message = `${file}: benchmark environment is invalid: ${(gates.environment.errors ?? []).join("; ")}`;
      for (const criterion of all) criterion.fail(message);
      continue;
    }

    // Performance: independent inspection of explicit absolute budget statuses.
    let perfOk = true;
    for (const key of BENCHMARK_ABSOLUTE_KEYS) {
      const entry = gates.absolute?.[key];
      if (!entry) {
        perf.block(`${file}: benchmark absolute budget ${key} is missing`);
        perfOk = false;
      } else if (entry.status !== "pass") {
        perf.fail(`${file}: benchmark absolute budget ${key} is ${entry.status}`);
        perfOk = false;
      }
    }
    if (perfOk) {
      perf.pass(`${file}: performance budgets passed (startup ${gates.absolute?.startup?.medianMs ?? "?"} ms, typing p95 ${gates.absolute?.typing?.targets?.excalidraw?.p95Ms ?? "?"} ms, pan on-time ${gates.absolute?.pan?.minDeadlineRatio ?? "?"}, memory ${gates.absolute?.memoryWarm?.medianPeakMiB ?? "?"} MiB, packed ${gates.absolute?.packedSize?.wholeMiB ?? "?"} MiB)`);
    }

    // Relative changes.
    let relativeOk = true;
    for (const key of BENCHMARK_RELATIVE_KEYS) {
      const entry = gates.relative?.[key];
      if (!entry) {
        relative.block(`${file}: benchmark relative gate ${key} is missing`);
        relativeOk = false;
      } else if (entry.status !== "pass") {
        relative.fail(`${file}: benchmark relative gate ${key} is ${entry.status}`);
        relativeOk = false;
      }
    }
    if (relativeOk) relative.pass(`${file}: relative startup/typing/pan/memory regression gates passed`);

    // Size deltas on Excalidraw plus counter and virtual-list fixtures.
    const sizeGates = gates.size ?? {};
    if (sizeGates.status !== "pass") {
      if (sizeGates.status === "fail") size.fail(`${file}: benchmark size gate is fail: ${(sizeGates.reasons ?? []).join("; ")}`);
      else size.block(`${file}: benchmark size gate is ${sizeGates.status ?? "missing"}`);
    } else if (sizeGates.wholeSmaller !== true) {
      size.fail(`${file}: Excalidraw complete distribution is not smaller than baseline`);
    } else {
      size.pass(`${file}: Excalidraw whole distribution smaller (${sizeGates.wholeDeltaBytes} bytes; runtime ${sizeGates.runtimeReductionPct}% reduction)`);
    }
    if (sizeObjective50Met === null && typeof sizeGates.met50PctRuntimeObjective === "boolean") {
      sizeObjective50Met = sizeGates.met50PctRuntimeObjective;
      size.note(`50% stripped runtime size objective met: ${sizeGates.met50PctRuntimeObjective} (reported separately)`);
    }
    const fixtures = sizeGates.fixtures ?? report.fixtures?.sizes ?? report.sizeFixtures ?? null;
    if (fixtures && typeof fixtures === "object") {
      const required = ["counter", "virtual-list"];
      const missingFixtures = [];
      const failedFixtures = [];
      for (const fixture of required) {
        const entry = fixtures[fixture] ?? fixtures[fixture.replace("-", "")] ?? null;
        if (!entry) {
          missingFixtures.push(fixture);
          continue;
        }
        const wholeSmaller = entry.wholeSmaller === true ||
          (typeof entry.wholeDeltaBytes === "number" && entry.wholeDeltaBytes < 0);
        if (!wholeSmaller) failedFixtures.push(fixture);
      }
      if (failedFixtures.length > 0) {
        size.fail(`${file}: complete distribution is not smaller for fixture(s) ${failedFixtures.join(", ")}`);
        fixtureSizeVerdict = false;
      } else if (missingFixtures.length > 0) {
        size.block(`${file}: size evidence for fixture(s) ${missingFixtures.join(", ")} is missing`);
      } else {
        size.pass(`${file}: counter and virtual-list complete distributions are smaller than baseline`);
        fixtureSizeVerdict = true;
      }
    } else if (fixtureSizeVerdict === null) {
      size.block(`${file}: counter and virtual-list size deltas are missing from the benchmark report`);
    }

    perf.pass(`${file}: candidate variant ${candidate.variant} paired against baseline variant A on ${reportPlatform} (${report.environment?.host?.platform ?? "unknown host"})`);
    if (!candidateReport) candidateReport = { file, report };
  }
  for (const platform of requiredPlatforms) {
    if (!coveredPlatforms.has(platform)) {
      const message = `no paired benchmark report covers required platform ${platform}`;
      for (const criterion of all) criterion.block(message);
    }
  }
  return { sizeObjective50Met, fixtureSizeVerdict, candidateReport };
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

export async function evaluateReleaseGate({
  "evidence-dir": evidenceDir,
  evidence,
  smoke,
  rollback,
  audit,
  matrix,
  benchmark,
  accessibility,
  signing,
  feature,
  claim,
  platforms,
  out,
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
    signing,
    feature,
    claim,
  };
  const requiredPlatforms = platforms
    ? String(platforms).split(",").map((value) => value.trim()).filter(Boolean)
    : [...DEFAULT_PLATFORMS];
  if (requiredPlatforms.length === 0) throw new Error("at least one platform must be required");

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
        const list = Array.isArray(raw?.claims)
          ? raw.claims
          : raw?.features && typeof raw.features === "object"
            ? Object.keys(raw.features).filter((key) => raw.features[key] === true)
            : Array.isArray(raw?.features) ? raw.features : [];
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
      evidenceCriterion.pass(`${platform}: compact ${data.compactSha.slice(0, 16)}… (${data.report.artifacts.compact.artifact.size} B), reference ${data.referenceSha.slice(0, 16)}… (${data.report.artifacts.reference.artifact.size} B)`);
    }
  }
  for (const error of inputs.errors) evidenceCriterion.fail(`evidence input: ${error}`);
  const revisions = new Set([...evidenceByPlatform.values()].map((entry) => entry.gitRevision).filter(Boolean));
  const cargoLocks = new Set([...evidenceByPlatform.values()].map((entry) => entry.cargoLockSha).filter(Boolean));
  const packageLocks = new Set([...evidenceByPlatform.values()].map((entry) => entry.packageLockSha).filter(Boolean));
  if (evidenceByPlatform.size > 0) {
    if (revisions.size > 1) evidenceCriterion.fail(`platform evidence reports disagree on git revision (${[...revisions].join(", ")})`);
    if (cargoLocks.size > 1) evidenceCriterion.fail(`platform evidence reports disagree on Cargo.lock digest`);
    if (packageLocks.size > 1) evidenceCriterion.fail(`platform evidence reports disagree on package-lock.json digest`);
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
  );
  criteria.push(matrixReact, matrixApps, matrixExcal, matrixA11y, matrixNegatives);

  // 6. Performance and relative changes and size from the paired benchmark.
  const perfCriterion = new Criterion("performance", "performance", "Existing M0/Excalidraw absolute performance budgets");
  const relativeCriterion = new Criterion("relative-changes", "performance", "Relative startup, input latency, frame pacing and memory gates");
  const sizeCriterion = new Criterion("size", "size", "Smaller complete distributions and reported 50% runtime objective");
  const benchmarkResult = validateBenchmark(
    { perf: perfCriterion, relative: relativeCriterion, size: sizeCriterion },
    inputs.benchmarks,
    requiredPlatforms,
    evidenceByPlatform,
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
    promotionAllowed: overallStatus === "pass",
    replacesDefault: false,
    criteria: criteria.map((criterion) => criterion.toJson()),
    features: featureVerdicts,
    sizeObjective50Met: benchmarkResult.sizeObjective50Met,
    fixtureSizeVerdict: benchmarkResult.fixtureSizeVerdict ?? null,
    evidence: {
      platformEvidence: Object.fromEntries(
        [...evidenceByPlatform.entries()].map(([platform, data]) => [
          platform,
          {
            file: data.file,
            compactSha256: data.compactSha,
            referenceSha256: data.referenceSha,
            gitRevision: data.gitRevision,
            cargoLockSha256: data.cargoLockSha,
            packageLockSha256: data.packageLockSha,
            descriptor: data.descriptor,
          },
        ]),
      ),
      auditReports: inputs.audits.map((file) => ({ path: file, sha256: sha256File(file) })),
      matrixReports: inputs.matrices.map((file) => ({ path: file, sha256: sha256File(file) })),
      benchmarkReports: inputs.benchmarks.map((file) => ({ path: file, sha256: sha256File(file) })),
      accessibilityReports: inputs.accessibility.map((file) => ({ path: file, sha256: sha256File(file) })),
      signingReports: inputs.signing.map((file) => ({ path: file, sha256: sha256File(file) })),
    },
    errors,
    limitations,
  };
  if (out) writeJsonAtomic(assertOutputFile(out), report);
  return report;
}

function printSummary(report, destination) {
  const lines = [];
  lines.push(`release gate: ${report.verdict.toUpperCase()} (promotionAllowed=${report.promotionAllowed}, platforms=${report.requiredPlatforms.join(",")})`);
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

async function main(argv) {
  let args;
  try {
    args = parseArgs(argv, CLI_SPEC);
  } catch (error) {
    console.error(`release-gate: ${error.message}\n${usageLine("release-gate.mjs", "--evidence-dir <dir> [--evidence <json>] [--smoke <json>] [--rollback <json>] [--audit <json>] [--matrix <json>] [--benchmark <json>] [--accessibility <json>] [--signing <json>] [--feature <json>] [--claim <csv>] [--platforms <csv>] [--out <gate.json>] [--mode <enforce|report>] [--json]")}`);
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
    if (report.verdict === "pass") return 0;
    return report.verdict === "blocked" ? 2 : 1;
  } catch (error) {
    console.error(`release-gate: ${error.message}`);
    return 1;
  }
}

const isMain = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  process.exitCode = await main(process.argv.slice(2));
}
