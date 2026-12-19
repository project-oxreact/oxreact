// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";

import { measureDistributionSize } from "../../../scripts/aot/distribution-size.mjs";
import { evaluateReleaseGate } from "../../../scripts/aot/release-gate.mjs";
import { SCHEMA, sha256File } from "../../../scripts/aot/release-lib.mjs";
import {
  descriptorForHost,
  repoRoot,
  sha256,
  tempDir,
  writeJson,
} from "./helpers.mjs";

const PLATFORM = "linux-x64";
const COMPACT_SHA = "1".repeat(64);
const REFERENCE_SHA = "2".repeat(64);
const PLATFORM_SPECS = {
  "linux-x64": {
    descriptorOs: "linux", arch: "x86_64", rustArch: "x86_64", format: "elf", abi: "gnu",
    tracePlatform: "linux-x64", desktopOs: "linux", kind: "AppImage", target: "linux-x86_64",
    compactSha: COMPACT_SHA, referenceSha: REFERENCE_SHA, auditTarget: "x86_64-unknown-linux-gnu",
  },
  "darwin-arm64": {
    descriptorOs: "macos", arch: "aarch64", rustArch: "aarch64", format: "macho", abi: "apple",
    tracePlatform: "macos-arm64", desktopOs: "darwin", kind: "Dmg", target: "darwin-aarch64",
    compactSha: "3".repeat(64), referenceSha: "4".repeat(64), auditTarget: "aarch64-apple-darwin",
  },
  "win32-x64": {
    descriptorOs: "windows", arch: "x86_64", rustArch: "x86_64", format: "pe", abi: "msvc",
    tracePlatform: "windows-x64", desktopOs: "win32", kind: "Nsis", target: "windows-x86_64",
    compactSha: "5".repeat(64), referenceSha: "6".repeat(64), auditTarget: "x86_64-pc-windows-msvc",
  },
};
function platformSpec(platform = PLATFORM) {
  const spec = PLATFORM_SPECS[platform];
  if (!spec) throw new Error(`unsupported test platform ${platform}`);
  return spec;
}
function resolveMutation(value, platform = PLATFORM) {
  return typeof value === "function" ? value(platform) : value;
}

function evidenceReport(overrides = {}, platform = PLATFORM) {
  const spec = platformSpec(platform);
  const descriptor = descriptorForHost({ arch: spec.arch, os: spec.descriptorOs, abi: spec.abi });
  return {
    schema: SCHEMA.evidence,
    ok: true,
    generatedAt: "2026-12-19T00:00:00.000Z",
    platform,
    source: {
      gitRevision: "a".repeat(40),
      lockfiles: {
        "Cargo.lock": { present: true, sha256: "b".repeat(64) },
        "package-lock.json": { present: true, sha256: "c".repeat(64) },
        "rust-toolchain.toml": { present: true, sha256: "d".repeat(64) },
      },
    },
    artifacts: {
      compact: {
        artifact: { path: "/tmp/compact", size: 1000, sha256: spec.compactSha },
        format: { format: spec.format, arch: spec.rustArch, bits: 64, endian: "little" },
        expectedBuildCommand: "cargo build --profile dist -p oxreact-compact --bin oxreact-compact",
        formatMatchesHost: true,
        descriptor: { ok: true, descriptor, validation: { ok: true, errors: [] } },
      },
      reference: {
        artifact: { path: "/tmp/reference", size: 2000, sha256: spec.referenceSha },
        format: { format: spec.format, arch: spec.rustArch, bits: 64, endian: "little" },
        expectedBuildCommand: "cargo build --profile dist -p oxreact-host --bin oxreact-runtime",
        formatMatchesHost: true,
        versionCheck: { ok: true },
      },
    },
    checks: [],
    errors: [],
    ...resolveMutation(overrides, platform),
  };
}

function smokeReport(overrides = {}, platform = PLATFORM) {
  const spec = platformSpec(platform);
  const positive = ["descriptor", "source-pack-eval", "bytecode-pack-eval", "reference-screenshot", "compact-bytecode-screenshot"];
  const negative = [
    "negative-missing-pack", "negative-truncated-pack", "negative-wrong-magic",
    "negative-corrupt-header", "negative-truncated-tail", "negative-bytecode-truncated",
    "negative-invalid-viewport", "negative-descriptor-exclusive",
    "negative-unknown-option", "negative-appended-corrupt",
  ];
  const cases = [...positive.map((id) => ({ id, kind: "positive", required: true, status: "pass", passed: true, skipped: false, timedOut: false, signal: null, observed: {} })),
    ...negative.map((id) => ({ id, kind: "negative", required: true, status: "pass", passed: true, skipped: false, timedOut: false, signal: null, observed: {} }))];
  cases.find((entry) => entry.id === "source-pack-eval").observed = { bytecodeManifest: false };
  cases.find((entry) => entry.id === "bytecode-pack-eval").observed = { bytecodeManifest: true };
  return {
    schema: SCHEMA.smoke,
    ok: true,
    complete: true,
    generatedAt: "2026-12-19T00:00:00.000Z",
    platform,
    inputs: { compact: { sha256: spec.compactSha }, reference: { sha256: spec.referenceSha } },
    options: { gpuAdapter: "software", noGpu: false },
    screenshots: { dimensionsMatch: true },
    cases,
    summary: { total: cases.length, passed: cases.length, failed: 0, skipped: 0 },
    errors: [],
    ...resolveMutation(overrides, platform),
  };
}

function rollbackReport(overrides = {}, platform = PLATFORM) {
  const spec = platformSpec(platform);
  const required = ["initial-smoke", "update-apply", "update-smoke", "rollback-restore", "rollback-smoke", "update-failure-keeps-previous", "corrupt-update-rejected", "staging-cleanup"];
  const cases = [];
  for (const artifact of ["compact", "reference"]) {
    for (const id of required) {
      cases.push({ id: `${artifact}:${id}`, artifact, required: true, status: "pass", passed: true, skipped: false, timedOut: false, signal: null });
    }
  }
  for (const id of [
    "signing:ephemeral-signed-release",
    "signing:tamper-artifact-rejected",
    "signing:tamper-manifest-rejected",
    "signing:tamper-signature-rejected",
    "signing:wrong-key-rejected",
    "signing:wrong-app-rejected",
    "signing:wrong-version-rejected",
    "signing:wrong-target-rejected",
    "signing:signed-install-update-rollback",
    "signing:ephemeral-key-removed",
  ]) {
    cases.push({ id, artifact: "signing", required: true, status: "pass", passed: true, skipped: false, timedOut: false, signal: null });
  }
  const artifact = { passed: true, restoredMatchesPrevious: true, noStaleStaging: true };
  return {
    schema: SCHEMA.rollback,
    ok: true,
    complete: true,
    generatedAt: "2026-12-19T00:00:00.000Z",
    platform,
    inputs: { compact: { sha256: spec.compactSha }, reference: { sha256: spec.referenceSha } },
    artifacts: { compact: { ...artifact }, reference: { ...artifact } },
    signedFixture: {
      status: "pass",
      observed: {
        ephemeralKeyRemoved: true,
        signatureVerified: true,
        tamperChecks: {
          artifact: true, manifest: true, signature: true, wrongKey: true,
          wrongApp: true, wrongVersion: true, wrongTarget: true,
        },
        signedInstall: {
          runtime: "compact",
          restoredMatchesInitial: true,
          tamperRejectedBeforeInstall: true,
          noStaleStaging: true,
        },
      },
    },
    cases,
    summary: { total: cases.length, passed: cases.length, failed: 0, skipped: 0 },
    cleanup: { workDirRemoved: true },
    errors: [],
    ...resolveMutation(overrides, platform),
  };
}

function auditReport(overrides = {}, platform = PLATFORM) {
  const spec = platformSpec(platform);
  return {
    schema: "oxreact-v8-exclusion-audit/1",
    milestone: "M8",
    package: "oxreact-compact",
    target: spec.auditTarget,
    verdict: "pass",
    passed: true,
    requiredEvidence: { rustGraph: true, imports: true, linkMap: true, runtimeTrace: true, helpers: true },
    evidence: { binary: { sha256: spec.compactSha, v8Detected: false } },
    violations: [],
    missingEvidence: [],
    errors: [],
    summary: { checkedPackages: 100, checkedProcesses: 1, helperProcesses: 0, v8Findings: 0 },
    ...resolveMutation(overrides, platform),
  };
}

function matrixReport(overrides = {}, platform = PLATFORM) {
  const spec = platformSpec(platform);
  const lanes = {};
  for (const lane of [
    "react-inventory", "wpt-dom", "wpt-ui", "wpt-canvas", "wpt-scrollbars",
    "react-apps", "interactive-apps", "library-apps", "workbench", "frames",
    "excalidraw", "negatives",
  ]) {
    lanes[lane] = { status: "passing" };
  }
  lanes["react-inventory"] = {
    status: "passing",
    versions: ["18.3.1", "19.0.0", "19.3.1"].map((version) => ({
      version,
      nodeLane: { executed: true, status: "passing" },
      runtimeLane: { executed: true, status: "passing" },
    })),
  };
  for (const [lane, files] of [["wpt-dom", 90], ["wpt-ui", 362], ["wpt-canvas", 66]]) {
    Object.assign(lanes[lane], { engine: "native", expectedFiles: files, totalFiles: files });
  }
  lanes["wpt-ui"].nodeLane = { status: "passing", expectedFiles: 16, totalFiles: 16 };
  Object.assign(lanes["wpt-scrollbars"], {
    engine: "native", expectedHarnessFiles: 38, harnessFiles: 38, expectedPairs: 57, pairsTotal: 57,
  });
  for (const [lane, total] of [["react-apps", 3], ["interactive-apps", 2], ["library-apps", 14], ["workbench", 1]]) {
    Object.assign(lanes[lane], { total, passed: total, apps: Array.from({ length: total }, () => ({ pass: true })) });
  }
  Object.assign(lanes.frames, {
    framePreview: { pass: true }, iframesReftest: { pass: true },
    compatTests: ["frame-focus.test.mjs", "frame-menu.test.mjs"].map(file => ({ file, pass: true })),
  });
  lanes.excalidraw = {
    status: "passing",
    submodule: { clean: true, matchesTag: true },
    packaging: { pass: true },
    e2e: { status: "passing", domComparison: { total: 20, matched: 20 }, engines: { native: { passed: 20 } } },
    scenes: { status: "passing", total: 10, passed: 10 },
  };
  lanes.negatives = {
    status: "passing",
    cases: Array.from({ length: 6 }, (_, i) => ({ id: `aot-${i}`, pass: true, category: "aot-corruption", compact: { ran: true } })),
    total: 6, passed: 6, aotLiveRuntimeChecks: "6/6",
  };
  return {
    schemaVersion: 1,
    generatedAt: "2026-12-19T00:00:00.000Z",
    preset: "m8",
    accessibility: { status: "passing", checked: ["names", "roles", "focus"] },
    runtime: {
      requestedKind: "compact",
      variant: "C",
      verification: { valid: true, runtimeKind: "compact", variant: "C", detectedEngine: "quickjs-ng", sha256: spec.compactSha },
    },
    trackedResults: { unchanged: true },
    gates: {
      milestone: "M8",
      requireComplete: true,
      verdict: "pass",
      scopedVerdict: "pass",
      promotionVerdict: "pass",
      promotionAllowed: true,
      blockers: [],
      missingEvidence: [],
    },
    lanes,
    exceptions: { react: [], wpt: [], apps: [] },
    firstDivergence: null,
    ...resolveMutation(overrides, platform),
  };
}

function benchmarkReport(overrides = {}, platform = PLATFORM) {
  const spec = platformSpec(platform);
  const absolute = {};
  for (const key of ["startup", "typing", "pan", "memoryWarm", "packedSize"]) {
    absolute[key] = { status: "pass" };
  }
  absolute.startup.medianMs = 800;
  absolute.typing.targets = { excalidraw: { p95Ms: 20 } };
  absolute.pan.minDeadlineRatio = 0.99;
  absolute.memoryWarm.medianPeakMiB = 300;
  absolute.packedSize.wholeMiB = 80;
  const relative = {};
  for (const key of ["startupCold", "startupWarm", "typingP95", "panOnTime", "memoryWarm"]) {
    relative[key] = { status: "pass" };
  }
  return {
    schemaVersion: 1,
    mode: "paired",
    generatedAt: "2026-12-19T00:00:00.000Z",
    environment: { host: { platform: spec.desktopOs, platformId: platform }, display: { lavapipe: false, headless: false } },
    artifacts: {
      baseline: { variant: "A", engineId: "v8", sha256: "e".repeat(64), runtimeSha256: spec.referenceSha },
      candidate: { variant: "C", engineId: "quickjs-ng", sha256: "f".repeat(64), runtimeSha256: spec.compactSha },
    },
    pairVerification: { passed: true },
    gates: {
      verdict: "pass",
      promotionAllowed: true,
      verdict2: undefined,
      variant: { status: "pass" },
      validity: { status: "pass" },
      environment: { status: "pass" },
      absolute,
      relative,
      size: {
        status: "pass",
        wholeSmaller: true,
        wholeDeltaBytes: -1000,
        runtimeReductionPct: 60,
        met50PctRuntimeObjective: true,
        fixtures: {
          counter: { wholeDeltaBytes: -10 },
          "virtual-list": { wholeDeltaBytes: -20 },
        },
      },
      missingEvidence: [],
      blockers: [],
    },
    ...resolveMutation(overrides, platform),
  };
}

function signingReport(overrides = {}, platform = PLATFORM) {
  const spec = platformSpec(platform);
  return {
    schema: SCHEMA.signing,
    production: true,
    signed: true,
    verified: true,
    artifacts: [
      {
        platform,
        kind: spec.kind,
        sha256: "9".repeat(64),
        signature: "ml-dsa-65:AAAA",
        verified: true,
      },
    ],
    ...resolveMutation(overrides, platform),
  };
}

function accessibilityReport(overrides = {}, platform = PLATFORM) {
  const spec = platformSpec(platform);
  return {
    schema: "oxreact.aot.traces.accessibility.v1",
    generatedAt: "2026-12-19T00:00:00.000Z",
    platform: spec.tracePlatform,
    gitRevision: "a".repeat(40),
    variant: "C",
    targetEngine: "compact",
    ok: true,
    status: "passing",
    verdict: "pass",
    binary: { sha256: spec.compactSha, engine: "quickjs-ng" },
    categories: {
      namesAndRoles: { status: "pass", passed: 4, total: 4, failed: 0, unsupported: 0 },
      keyboardAndFocus: { status: "pass", passed: 4, total: 4, failed: 0, unsupported: 0 },
    },
    unsupportedCapabilities: [],
    firstDivergences: [],
    missingEvidence: [],
    ...resolveMutation(overrides, platform),
  };
}

function tracesReport(kind = "bytecode", overrides = {}, platform = PLATFORM) {
  const spec = platformSpec(platform);
  const variant = kind === "source" ? "B" : "C";
  const fixtures = {};
  for (const fixture of ["counter", "conditional-counter", "virtual-list", "interaction-a11y"]) {
    fixtures[fixture] = {
      pass: true,
      comparisons: {
        v8_vs_chromium: { pass: true },
        compact_vs_chromium: { pass: true },
        compact_vs_v8: { pass: true },
      },
      packAssertions: [],
    };
  }
  return {
    schemaVersion: 1,
    generatedAt: "2026-12-19T00:00:00.000Z",
    platform: spec.tracePlatform,
    variant,
    ok: true,
    status: "passing",
    verdict: "pass",
    gitRevision: "a".repeat(40),
    environment: {
      gitRevision: "a".repeat(40),
      platformId: spec.tracePlatform,
    },
    binaries: {
      compact: { sha256: spec.compactSha, engine: "quickjs-ng" },
      v8: { sha256: spec.referenceSha, engine: "v8" },
    },
    pixelChecks: "enabled",
    fixtures,
    summary: {
      pass: true,
      acceptancePassed: true,
      enginesRequested: ["chromium", "v8", "compact"],
      fixturesPassed: 4,
      fixturesTotal: 4,
    },
    ...resolveMutation(overrides, platform),
  };
}

function desktopReports(platform = PLATFORM) {
  const spec = platformSpec(platform);
  const fixtures = [], packaged = [];
  for (const name of ["shell","counter","virtual-list","shadcn","workbench","excalidraw"]) {
    for (const variant of ["A","B","C"]) {
      const runtime = evidenceReport({}, platform).artifacts[variant === "A" ? "reference" : "compact"].artifact;
      const executableSha256 = (fixtures.length + 1).toString(16).padStart(64,"0");
      fixtures.push({
        name, variant, executableSha256, templateSha256:runtime.sha256, runtimeBytes:runtime.size,
        packBytes:100, packSha256:"b".repeat(64), input:"e".repeat(64), wholeExecutableBytes:runtime.size + 100,
        hooks:true, compiled:variant === "C" && name !== "shell",
      });
      packaged.push({name,variant,sha256:executableSha256,passed:true,diffRatio:0,reopened:true});
    }
  }
  const installation = {
    schema:1, ephemeralOnly:true, developerHooks:true, offline:true,
    kind:spec.kind, target:spec.target, templateSha256:spec.compactSha,
    damagedUpdateRejected:true, storagePreserved:true,
    launches:["1.0.0","1.0.0","1.1.0","1.0.0","1.0.0"],
    releases:["1.0.0","1.1.0"].map((version,i) => ({
      version, imageBytes:900, executableBytes:1100, sha256:String(i+5).repeat(64),
    })),
  };
  return {fixtures, packaged, installation};
}

function writeCompleteEvidence(t, { skip = [], mutations = {}, platforms = [PLATFORM] } = {}) {
  const dir = tempDir(t);
  for (const platform of platforms) {
    const platformDir = path.join(dir, platform);
    const put = (name, value) => writeJson(path.join(platformDir, name), value);
    const mutation = (key) => mutations[key] === undefined ? undefined : resolveMutation(mutations[key], platform);
    if (!skip.includes("evidence")) put("evidence.json", mutation("evidence") ?? evidenceReport({}, platform));
    if (!skip.includes("smoke")) put("smoke.json", mutation("smoke") ?? smokeReport({}, platform));
    if (!skip.includes("rollback")) put("rollback.json", mutation("rollback") ?? rollbackReport({}, platform));
    if (!skip.includes("traces")) {
      put("traces-source.json", mutation("tracesSource") ?? tracesReport("source", {}, platform));
      put("traces-bytecode.json", mutation("tracesBytecode") ?? tracesReport("bytecode", {}, platform));
    }
    const desktop = desktopReports(platform);
    if (!skip.includes("apps")) {
      put("apps/fixtures.json", mutation("fixtures") ?? desktop.fixtures);
      put("apps/packaged.json", mutation("packaged") ?? desktop.packaged);
    }
    if (!skip.includes("installation")) put("installation.json", mutation("installation") ?? desktop.installation);
    if (!skip.includes("audit")) put("audit.json", mutation("audit") ?? auditReport({}, platform));
    if (!skip.includes("matrix")) put("matrix.json", mutation("matrix") ?? matrixReport({}, platform));
    if (!skip.includes("benchmark")) put("benchmark.json", mutation("benchmark") ?? benchmarkReport({}, platform));
    if (!skip.includes("signing")) put("signing.json", mutation("signing") ?? signingReport({}, platform));
    if (!skip.includes("accessibility") && mutation("accessibility")) {
      put("accessibility.json", mutation("accessibility"));
    }
  }
  return dir;
}

const DESKTOPS = Object.keys(PLATFORM_SPECS);

function updateReport(dir, platform, name, edit) {
  const file = path.join(dir, platform, name + ".json");
  const report = JSON.parse(fs.readFileSync(file, "utf8"));
  edit(report);
  writeJson(file, report);
}

// Model the separate harness executions in two actual workflow dispatches.
// Artifacts are stable, measured observations and generation times advance.
function writeReleaseRun(t, number, { revision = "a".repeat(40), platforms = DESKTOPS } = {}) {
  const dir = writeCompleteEvidence(t, { platforms });
  const generatedAt = new Date(Date.UTC(2026, 11, 1, number)).toISOString();
  const workflowRun = { id: String(5000 + number), number: String(number), workflow: "AOT release" };
  for (const platform of platforms) {
    for (const name of ["evidence", "smoke", "rollback", "traces-source", "traces-bytecode", "benchmark", "matrix"]) {
      updateReport(dir, platform, name, report => {
        report.generatedAt = generatedAt;
        if (name === "evidence") Object.assign(report.source, { gitRevision: revision, workflowRun });
        if (name === "smoke" || name === "rollback") {
          report.cases.forEach((item, i) => { item.durationMs = number + i; });
        }
        if (name.startsWith("traces-")) {
          report.gitRevision = report.environment.gitRevision = revision;
          report.stageTimings = { counter: { totalRunMs: number + 100 } };
        }
        if (name === "matrix") {
          report.environment = { repoCommit: revision };
          report.lanes["wpt-ui"].durationMs = number + 100;
        }
        if (name === "benchmark") {
          report.environment.git = { head: revision };
          report.workloads = { startupCold: { baseline: { firstPresentedFrameMs: { median: number + 50 } } } };
        }
      });
    }
  }
  return dir;
}

const BASE_GATE_OPTIONS = {
  "evidence-dir": undefined,
  evidence: [],
  smoke: [],
  rollback: [],
  audit: [],
  matrix: [],
  benchmark: [],
  accessibility: [],
  signing: [],
  feature: [],
  claim: [],
  platforms: PLATFORM,
};

test("M8 gate passes when every required criterion has complete passing evidence", async (t) => {
  const dir = writeCompleteEvidence(t);
  const report = await evaluateReleaseGate({
    ...BASE_GATE_OPTIONS,
    "evidence-dir": dir,
    out: path.join(dir, "gate.json"),
  });
  assert.equal(report.verdict, "pass", JSON.stringify(report.criteria.filter((c) => c.status !== "pass"), null, 2));
  assert.equal(report.promotionAllowed, false, "a single clean run is not release-ready");
  assert.equal(report.releaseReady, false);
  assert.equal(report.releaseReadiness.ready, false);
  assert.equal(report.releaseReadiness.status, "blocked");
  assert.equal(report.releaseReadiness.consecutiveCleanRuns, 0);
  assert.equal(report.releaseReadiness.requiredCleanRuns, 2);
  assert.equal(report.cleanRunCount, 0);
  assert.ok(report.releaseReadiness.blockers.some((line) => /2 consecutive clean runs/.test(line)));
  assert.equal(report.replacesDefault, false);
  assert.equal(report.sizeObjective50Met, true);
  assert.equal(report.features["compact-runtime"].status, "pass");
  assert.equal(report.features.precalculation.status, "not-claimed");
  assert.equal(report.criteria.every((criterion) => criterion.status === "pass"), true);
  assert.ok(report.limitations.some((line) => /production signing secrets/i.test(line)));
  assert.equal(JSON.parse(fs.readFileSync(path.join(dir, "gate.json"), "utf8")).verdict, "pass");
});

test("missing external evidence keeps the gate blocked rather than passing by inference", async (t) => {
  const dir = writeCompleteEvidence(t, {
    skip: ["audit", "matrix", "benchmark", "signing"],
  });
  const report = await evaluateReleaseGate({ ...BASE_GATE_OPTIONS, "evidence-dir": dir });
  assert.equal(report.verdict, "blocked");
  assert.equal(report.promotionAllowed, false);
  const statuses = Object.fromEntries(report.criteria.map((criterion) => [criterion.id, criterion.status]));
  assert.equal(statuses["v8-exclusion"], "blocked");
  assert.equal(statuses["react-and-dom"], "blocked");
  assert.equal(statuses["performance"], "blocked");
  assert.equal(statuses["signed-artifacts"], "blocked");
  assert.equal(statuses["paired-build-evidence"], "pass");
  assert.equal(report.criteria.some((criterion) => criterion.status === "fail"), false);
});

test("gate CLI report mode succeeds while enforce mode exits 2 for blocked evidence", async (t) => {
  const dir = writeCompleteEvidence(t, { skip: ["audit", "matrix", "benchmark", "signing"] });
  const script = path.join(repoRoot, "scripts/aot/release-gate.mjs");
  const common = [
    script,
    "--evidence-dir", dir,
    "--platforms", PLATFORM,
    "--out", path.join(dir, "cli-gate.json"),
  ];
  const reportMode = spawnSync(process.execPath, [...common, "--mode", "report"], { timeout: 10_000, encoding: "utf8" });
  assert.equal(reportMode.status, 0, reportMode.stderr);
  assert.match(reportMode.stdout, /release gate: BLOCKED/);
  const enforceMode = spawnSync(process.execPath, [...common, "--mode", "enforce"], { timeout: 10_000, encoding: "utf8" });
  assert.equal(enforceMode.status, 2, enforceMode.stderr);
  assert.match(enforceMode.stdout, /release gate: BLOCKED/);
  const passingDir = writeReleaseRun(t, 2);
  const priorDir = writeReleaseRun(t, 1);
  const singlePassing = spawnSync(
    process.execPath,
    [script, "--evidence-dir", passingDir, "--mode", "enforce", "--out", path.join(passingDir, "single-gate.json")],
    { timeout: 10_000, encoding: "utf8" },
  );
  assert.equal(singlePassing.status, 2, "one clean run is blocked until two consecutive clean runs exist");
  assert.match(singlePassing.stdout, /release gate: PASS/);
  assert.match(singlePassing.stdout, /release readiness: BLOCKED/);
  const passing = spawnSync(
    process.execPath,
    [script, "--evidence-dir", passingDir, "--run-dir", priorDir, "--mode", "enforce", "--out", path.join(passingDir, "gate.json")],
    { timeout: 10_000, encoding: "utf8" },
  );
  assert.equal(passing.status, 0, passing.stderr || passing.stdout);
  assert.match(passing.stdout, /release gate: PASS/);
  assert.match(passing.stdout, /release readiness: READY/);
  const repeated = spawnSync(
    process.execPath,
    [script, "--evidence-dir", priorDir, "--evidence-dir", passingDir, "--mode", "enforce", "--out", path.join(passingDir, "repeated-gate.json")],
    { timeout: 10_000, encoding: "utf8" },
  );
  assert.equal(repeated.status, 0, repeated.stderr || repeated.stdout);
  assert.match(repeated.stdout, /release readiness: READY/);

  const duplicate = tempDir(t);
  fs.cpSync(passingDir, duplicate, { recursive: true });
  for (const [mode, exit] of [["enforce", 2], ["report", 0]]) {
    const replay = spawnSync(process.execPath,
      [script, "--previous-run-dir", duplicate, "--evidence-dir", passingDir, "--mode", mode, "--json"],
      { timeout: 10_000, encoding: "utf8" });
    assert.equal(replay.status, exit, replay.stderr);
    const gate = JSON.parse(replay.stdout);
    assert.equal(gate.verdict, "pass");
    assert.equal(gate.releaseReadiness.status, "blocked");
    assert.equal(gate.promotionAllowed, false);
  }
  updateReport(passingDir, "win32-x64", "apps/packaged", rows => { rows[17].passed = false; });
  const failed = spawnSync(process.execPath,
    [script, "--previous-run-dir", priorDir, "--evidence-dir", passingDir, "--mode", "enforce"],
    { timeout: 10_000, encoding: "utf8" });
  assert.equal(failed.status, 1);
  assert.match(failed.stdout, /win32-x64 excalidraw C absent or failed/);
});

test("failing smoke, matrix, benchmark and signing evidence produces a fail verdict", async (t) => {
  const smoke = smokeReport();
  smoke.ok = false;
  smoke.complete = false;
  smoke.summary.failed = 1;
  smoke.cases.find((entry) => entry.id === "bytecode-pack-eval").status = "fail";
  const dirSmoke = writeCompleteEvidence(t, { mutations: { smoke } });
  const smokeGate = await evaluateReleaseGate({ ...BASE_GATE_OPTIONS, "evidence-dir": dirSmoke });
  assert.equal(smokeGate.verdict, "fail");
  assert.equal(smokeGate.criteria.find((criterion) => criterion.id === "smoke-and-negatives").status, "fail");

  const matrix = matrixReport();
  matrix.lanes.excalidraw.e2e.status = "failing";
  const dirMatrix = writeCompleteEvidence(t, { mutations: { matrix } });
  const matrixGate = await evaluateReleaseGate({ ...BASE_GATE_OPTIONS, "evidence-dir": dirMatrix });
  assert.equal(matrixGate.verdict, "fail");
  assert.equal(matrixGate.criteria.find((criterion) => criterion.id === "excalidraw").status, "fail");

  const benchmark = benchmarkReport();
  benchmark.gates.relative.startupCold.status = "fail";
  const dirBenchmark = writeCompleteEvidence(t, { mutations: { benchmark } });
  const benchmarkGate = await evaluateReleaseGate({ ...BASE_GATE_OPTIONS, "evidence-dir": dirBenchmark });
  assert.equal(benchmarkGate.verdict, "fail");
  assert.equal(benchmarkGate.criteria.find((criterion) => criterion.id === "relative-changes").status, "fail");

  const dirSigning = writeCompleteEvidence(t, {
    mutations: { signing: signingReport({ ephemeral: true }) },
  });
  const signingGate = await evaluateReleaseGate({ ...BASE_GATE_OPTIONS, "evidence-dir": dirSigning });
  assert.equal(signingGate.verdict, "fail");
  assert.equal(signingGate.criteria.find((criterion) => criterion.id === "signed-artifacts").status, "fail");
});

test("missing or failed accessibility evidence and missing audit coverage block the gate", async (t) => {
  const matrixNoA11y = matrixReport();
  delete matrixNoA11y.accessibility;
  const dir = writeCompleteEvidence(t, { mutations: { matrix: matrixNoA11y } });
  const gate = await evaluateReleaseGate({ ...BASE_GATE_OPTIONS, "evidence-dir": dir });
  assert.equal(gate.verdict, "blocked");
  assert.equal(gate.criteria.find((criterion) => criterion.id === "accessibility-and-input").status, "blocked");

  const dirWithA11y = writeCompleteEvidence(t, {
    mutations: {
      matrix: matrixNoA11y,
      accessibility: accessibilityReport(),
    },
  });
  const accessibleGate = await evaluateReleaseGate({ ...BASE_GATE_OPTIONS, "evidence-dir": dirWithA11y });
  assert.equal(accessibleGate.verdict, "pass");

  const wrongAudit = auditReport({ evidence: { binary: { sha256: "0".repeat(64) } } });
  const dirWrongAudit = writeCompleteEvidence(t, { mutations: { audit: wrongAudit } });
  const wrongAuditGate = await evaluateReleaseGate({ ...BASE_GATE_OPTIONS, "evidence-dir": dirWrongAudit });
  assert.equal(wrongAuditGate.verdict, "fail");
  assert.equal(wrongAuditGate.criteria.find((criterion) => criterion.id === "v8-exclusion").status, "fail");
});

test("feature claims require per-feature evidence and keep unknown features fail-closed", async (t) => {
  const dir = writeCompleteEvidence(t);
  const blocked = await evaluateReleaseGate({
    ...BASE_GATE_OPTIONS,
    "evidence-dir": dir,
    claim: ["precalculation"],
  });
  assert.equal(blocked.verdict, "blocked");
  assert.equal(blocked.features.precalculation.status, "blocked");

  const featureFile = writeJson(path.join(dir, "features", "precalculation.json"), {
    schema: SCHEMA.feature,
    feature: "precalculation",
    ok: true,
    criteria: [{ id: "differential", status: "pass" }],
  });
  const passed = await evaluateReleaseGate({
    ...BASE_GATE_OPTIONS,
    "evidence-dir": dir,
    claim: ["precalculation"],
    feature: [featureFile],
  });
  assert.equal(passed.verdict, "pass");
  assert.equal(passed.features.precalculation.status, "pass");

  const unknown = await evaluateReleaseGate({
    ...BASE_GATE_OPTIONS,
    "evidence-dir": dir,
    claim: ["telepathy"],
  });
  assert.equal(unknown.verdict, "fail");
  assert.equal(unknown.criteria.find((criterion) => criterion.id === "feature-claims").status, "fail");

  const failedFeature = writeJson(path.join(dir, "features", "uiir.json"), {
    schema: SCHEMA.feature,
    feature: "uiir",
    ok: false,
  });
  const failed = await evaluateReleaseGate({
    ...BASE_GATE_OPTIONS,
    "evidence-dir": dir,
    claim: ["uiir"],
    feature: [failedFeature],
  });
  assert.equal(failed.verdict, "fail");
  assert.equal(failed.features.uiir.status, "fail");
});

test("malformed evidence JSON fails closed and evidence directory reports missing input", async (t) => {
  const dir = tempDir(t);
  fs.mkdirSync(path.join(dir, PLATFORM), { recursive: true });
  fs.writeFileSync(path.join(dir, PLATFORM, "evidence.json"), "{not json");
  const report = await evaluateReleaseGate({ ...BASE_GATE_OPTIONS, "evidence-dir": dir });
  assert.equal(report.verdict, "fail");
  assert.ok(report.errors.some((error) => error.includes("not valid JSON") || error.includes("evidence report")));
  assert.equal(report.criteria.find((criterion) => criterion.id === "paired-build-evidence").status, "fail");

  const empty = tempDir(t);
  const blocked = await evaluateReleaseGate({ ...BASE_GATE_OPTIONS, "evidence-dir": empty });
  assert.equal(blocked.verdict, "blocked");
  assert.ok(blocked.criteria.find((criterion) => criterion.id === "paired-build-evidence").missingEvidence.length > 0);
});

test("failing frames lane keeps unrelated matrix lane diagnostics independent", async (t) => {
  const matrix = matrixReport();
  matrix.gates.verdict = "fail";
  matrix.gates.promotionVerdict = "fail";
  matrix.gates.promotionAllowed = false;
  matrix.gates.blockers = ["frames: launch-or-script — test-control RPC dom.eval failed"];
  matrix.lanes.frames = {
    status: "failing",
    firstDivergence: { lane: "frames", reason: "test-control RPC dom.eval failed" },
  };
  matrix.domains = {
    reactAndDom: {
      status: "pass",
      lanes: ["react-inventory", "wpt-dom", "wpt-ui", "wpt-canvas", "wpt-scrollbars"],
      blockers: [],
      missingEvidence: [],
    },
    existingApplications: {
      status: "fail",
      lanes: ["react-apps", "interactive-apps", "library-apps", "workbench", "frames"],
      nonFrameApps: { status: "pass", lanes: ["react-apps", "interactive-apps", "library-apps", "workbench"], passedApps: 19, totalApps: 19 },
      blockers: ["frames: launch-or-script failed"],
      missingEvidence: [],
    },
    excalidraw: { status: "pass", lanes: ["excalidraw"], blockers: [], missingEvidence: [] },
    accessibilityAndInput: { status: "pass", source: "attached-report", blockers: [], missingEvidence: [] },
    negatives: { status: "pass", lanes: ["negatives"], blockers: [], missingEvidence: [] },
  };
  const dir = writeCompleteEvidence(t, { mutations: { matrix } });
  const gate = await evaluateReleaseGate({ ...BASE_GATE_OPTIONS, "evidence-dir": dir });
  assert.equal(gate.verdict, "fail");
  assert.equal(gate.promotionAllowed, false);
  const statuses = Object.fromEntries(gate.criteria.map((criterion) => [criterion.id, criterion.status]));
  assert.equal(statuses["react-and-dom"], "pass");
  assert.equal(statuses["existing-applications"], "fail");
  assert.equal(statuses["excalidraw"], "pass");
  assert.equal(statuses["matrix-negatives"], "pass");
  assert.equal(statuses["accessibility-and-input"], "pass");
  const apps = gate.criteria.find((criterion) => criterion.id === "existing-applications");
  assert.ok(apps.failures.some((message) => message.includes("frames")));
  assert.ok(apps.informational.some((message) => message.includes("non-frame app lanes status=pass")));
  const react = gate.criteria.find((criterion) => criterion.id === "react-and-dom");
  assert.ok(react.informational.some((message) => message.includes("matrix gate on linux-x64")));
});

test("matrix gate blocked by a missing lane only blocks the lane that owns it", async (t) => {
  const matrix = matrixReport();
  matrix.gates.verdict = "blocked";
  matrix.gates.promotionVerdict = "blocked";
  matrix.gates.promotionAllowed = false;
  matrix.gates.missingEvidence = ["wpt-ui: not executed in this run"];
  delete matrix.lanes["wpt-ui"];
  const dir = writeCompleteEvidence(t, { mutations: { matrix } });
  const gate = await evaluateReleaseGate({ ...BASE_GATE_OPTIONS, "evidence-dir": dir });
  assert.equal(gate.verdict, "blocked");
  const statuses = Object.fromEntries(gate.criteria.map((criterion) => [criterion.id, criterion.status]));
  assert.equal(statuses["react-and-dom"], "blocked");
  assert.equal(statuses["existing-applications"], "pass");
  assert.equal(statuses["excalidraw"], "pass");
  assert.equal(statuses["matrix-negatives"], "pass");
});

test("evidence must bind to the signed platform artifacts before promotion", async (t) => {
  // Benchmark runtime digest mismatch fails performance, relative and size.
  const wrongBenchmark = benchmarkReport();
  wrongBenchmark.artifacts.candidate.runtimeSha256 = "0".repeat(64);
  const dirBenchmark = writeCompleteEvidence(t, { mutations: { benchmark: wrongBenchmark } });
  const failedBenchmark = await evaluateReleaseGate({ ...BASE_GATE_OPTIONS, "evidence-dir": dirBenchmark });
  assert.equal(failedBenchmark.verdict, "fail");
  for (const id of ["performance", "relative-changes", "size"]) {
    assert.equal(failedBenchmark.criteria.find((criterion) => criterion.id === id).status, "fail");
  }
  // A benchmark without a required platform identity is only blocked.
  const unboundBenchmark = benchmarkReport();
  delete unboundBenchmark.environment.host.platformId;
  const dirUnbound = writeCompleteEvidence(t, { mutations: { benchmark: unboundBenchmark } });
  const blockedBenchmark = await evaluateReleaseGate({ ...BASE_GATE_OPTIONS, "evidence-dir": dirUnbound });
  assert.equal(blockedBenchmark.verdict, "blocked");
  // Audit missing required evidence layer fails closed even if verdict claims pass.
  const incompleteAudit = auditReport();
  delete incompleteAudit.requiredEvidence.helpers;
  const dirAudit = writeCompleteEvidence(t, { mutations: { audit: incompleteAudit } });
  const failedAudit = await evaluateReleaseGate({ ...BASE_GATE_OPTIONS, "evidence-dir": dirAudit });
  assert.equal(failedAudit.verdict, "fail");
  assert.equal(failedAudit.criteria.find((criterion) => criterion.id === "v8-exclusion").status, "fail");
  // Smoke/rollback reports without input digests cannot satisfy their criteria.
  const unboundSmoke = smokeReport();
  delete unboundSmoke.inputs;
  const dirSmoke = writeCompleteEvidence(t, { mutations: { smoke: unboundSmoke } });
  const blockedSmoke = await evaluateReleaseGate({ ...BASE_GATE_OPTIONS, "evidence-dir": dirSmoke });
  assert.equal(blockedSmoke.verdict, "blocked");
  assert.equal(blockedSmoke.criteria.find((criterion) => criterion.id === "smoke-and-negatives").status, "blocked");
  // Missing tamper evidence keeps rollback blocked rather than promoted.
  const weakRollback = rollbackReport();
  weakRollback.cases = weakRollback.cases.filter((entry) => entry.id !== "signing:tamper-signature-rejected");
  const dirRollback = writeCompleteEvidence(t, { mutations: { rollback: weakRollback } });
  const blockedRollback = await evaluateReleaseGate({ ...BASE_GATE_OPTIONS, "evidence-dir": dirRollback });
  assert.equal(blockedRollback.verdict, "blocked");
  assert.equal(blockedRollback.criteria.find((criterion) => criterion.id === "rollback-rehearsal").status, "blocked");
});


test("M8 requires the native installer and all packaged variants for the measured templates", async t => {
  const evaluate = options => evaluateReleaseGate({...BASE_GATE_OPTIONS, "evidence-dir":writeCompleteEvidence(t,options)});
  for (const skip of ["apps", "installation"]) {
    assert.equal((await evaluate({skip:[skip]})).verdict,"blocked");
  }
  const old = desktopReports();
  delete old.installation.templateSha256;
  assert.equal((await evaluate({mutations:old})).verdict,"blocked");
  for (const change of [
    d => d.fixtures.pop(),
    d => d.fixtures[1].input = "c".repeat(64),
    d => d.fixtures[5].compiled = false,
    d => d.fixtures[6].templateSha256 = COMPACT_SHA,
    d => d.packaged[11].diffRatio = 0.00501,
    d => d.packaged[15].sha256 = "f".repeat(64),
    d => d.packaged[17].reopened = false,
    d => d.packaged[16] = d.packaged[17],
    d => d.installation.templateSha256 = REFERENCE_SHA,
    d => d.installation.target = "windows-x86_64",
    d => d.installation.launches[3] = "1.1.0",
    d => d.installation.releases[1].sha256 = d.installation.releases[0].sha256,
    d => d.installation.damagedUpdateRejected = false,
    d => d.installation.storagePreserved = false,
  ]) {
    const mutations = desktopReports();
    change(mutations);
    const result = await evaluate({mutations});
    assert.equal(result.verdict,"fail",String(change));
    assert.equal(result.promotionAllowed,false);
  }
});

// Measure tiny deterministic files with the real collector. Mac fixtures have
// a split pack and a plist, so an ancillary-only regression is observable.
function measuredDesktopRun(t, { benchmarks = false, largePlist = false, compressibleBaseline = false } = {}) {
  const dir = writeCompleteEvidence(t, { platforms: DESKTOPS, skip: benchmarks ? [] : ["benchmark"] });
  const bytes = Buffer.from(Array.from({ length: 80 }, (_, i) => sha256(String(i))).join(""), "hex");
  const output = tempDir(t);
  const put = (file, content) => {
    fs.mkdirSync(path.dirname(file), { recursive: true });
    fs.writeFileSync(file, content);
  };
  for (const platform of DESKTOPS) {
    const spec = platformSpec(platform);
    updateReport(dir, platform, "evidence", r => {
      r.host = { platform: spec.desktopOs, arch: platform.split("-")[1], archName: spec.arch, os: spec.descriptorOs };
      r.source.repository = "project-oxreact/oxreact";
      for (const [name, lock] of Object.entries(r.source.lockfiles)) {
        const contents = fs.readFileSync(path.join(repoRoot, name));
        Object.assign(lock, { size: contents.length, sha256: sha256(contents) });
      }
      r.toolchain = { node: process.version, cargo: { ok: true, version: "test" }, rustc: { ok: true, version: "test" } };
      r.build = { profile: "dist", expectedCommands: {} };
      for (const [role, artifact] of Object.entries(r.artifacts)) {
        artifact.errors = [];
        r.build.expectedCommands[role] = artifact.expectedBuildCommand;
      }
      r.checks = ["compact-descriptor", "reference-version", "source-provenance", "pack-structure"].map(id => ({ id, ok: true }));
    });
    updateReport(dir, platform, "installation", r => { r.method = "offline"; });
    const mac = spec.desktopOs === "darwin";
    const hashes = [];
    updateReport(dir, platform, "apps/fixtures", rows => {
      for (const row of rows) {
        const base = path.join(output, platform, row.variant, row.name);
        row.binary = mac ? base + ".app/Contents/MacOS/main" : base;
        row.pack = base + ".oxpak";
        row.bundlePack = mac ? base + ".app/Contents/Resources/app.oxpak" : null;
        row.packBytes = row.compiled ? 150 : 100;
        const pack = bytes.subarray(0, row.packBytes);
        row.packSha256 = sha256(pack);
        row.outputBytes = row.runtimeBytes + row.packBytes;
        row.wholeExecutableBytes = mac ? row.runtimeBytes : row.outputBytes;
        const compressible = compressibleBaseline && row.variant === "A" && row.name === "counter";
        put(row.binary, compressible ? Buffer.alloc(row.wholeExecutableBytes) : bytes.subarray(0, row.wholeExecutableBytes));
        if (mac) {
          put(row.bundlePack, pack);
          const grow = largePlist && row.name === "workbench" && row.variant === "C";
          put(base + ".app/Contents/Info.plist", bytes.subarray(0, grow ? 2000 : 50));
        }
        row.distributionSize = measureDistributionSize(row.binary, { platform });
        row.executableSha256 = row.distributionSize.executableSha256;
        hashes.push(row.executableSha256);
      }
    });
    updateReport(dir, platform, "apps/packaged", rows => rows.forEach((r, i) => { r.sha256 = hashes[i]; }));
  }
  return dir;
}

test("measured desktop distributions establish size independently of timing and compatibility", async t => {
  const dir = measuredDesktopRun(t);
  const gate = await evaluateReleaseGate({ evidenceDir: dir });
  const size = gate.criteria.find(c => c.id === "size");
  assert.equal(size.status, "pass", JSON.stringify(size));
  assert.equal(size.evidence.length, 6);
  assert.match(size.details.join(" "), /54 desktop measurements/);
  assert.equal(gate.fixtureSizeVerdict, true);
  assert.equal(gate.sizeObjective50Met, true);
  assert.equal(gate.verdict, "blocked");
  assert.equal(gate.promotionAllowed, false);
  for (const id of ["performance", "relative-changes"]) {
    assert.equal(gate.criteria.find(c => c.id === id).status, "blocked");
  }
  const scoped = await evaluateReleaseGate({ evidenceDir: dir, platforms: PLATFORM });
  assert.equal(scoped.criteria.find(c => c.id === "size").status, "blocked");
  updateReport(dir, PLATFORM, "apps/packaged", rows => { rows[0].passed = false; });
  const failedLaunch = await evaluateReleaseGate({ evidenceDir: dir });
  assert.equal(failedLaunch.criteria.find(c => c.id === "size").status, "pass");
  assert.equal(failedLaunch.verdict, "fail");
});

test("historical, partial and conflicting desktop inputs cannot certify size", async t => {
  const legacy = writeCompleteEvidence(t, { platforms: DESKTOPS, skip: ["benchmark"] });
  const old = await evaluateReleaseGate({ evidenceDir: legacy });
  assert.equal(old.criteria.find(c => c.id === "size").status, "blocked");
  const source = measuredDesktopRun(t);
  for (const [file, edit, expected] of [
    ["apps/fixtures", rows => { delete rows[17].distributionSize; }, "blocked"],
    ["apps/fixtures", rows => { rows[4].distributionSize.executableSha256 = "8".repeat(64); }, "blocked"],
    ["apps/fixtures", rows => { rows[3].templateSha256 = "9".repeat(64); }, "fail"],
    ["installation", r => { r.templateSha256 = "7".repeat(64); }, "fail"],
    ["evidence", r => { r.source.gitRevision = "8".repeat(40); }, "fail"],
    ["evidence", r => { r.source.lockfiles["Cargo.lock"].size++; }, "fail"],
  ]) {
    const dir = tempDir(t);
    fs.cpSync(source, dir, { recursive: true });
    updateReport(dir, "win32-x64", file, edit);
    const result = await evaluateReleaseGate({ evidenceDir: dir });
    const size = result.criteria.find(c => c.id === "size");
    assert.equal(size.status, expected, JSON.stringify(size));
    assert.equal(result.fixtureSizeVerdict, expected === "fail" ? false : null);
    assert.equal(result.promotionAllowed, false);
  }
  // Even when all three records agree, CRLF normalization is historical only.
  const original = fs.readFileSync(path.join(repoRoot, "Cargo.lock"), "utf8");
  const changed = Buffer.from(original.includes("\r\n") ? original.replaceAll("\r\n", "\n") : original.replaceAll("\n", "\r\n"));
  const converted = tempDir(t);
  fs.cpSync(source, converted, { recursive: true });
  for (const platform of DESKTOPS) {
    updateReport(converted, platform, "evidence", r => {
      Object.assign(r.source.lockfiles["Cargo.lock"], { size: changed.length, sha256: sha256(changed) });
    });
  }
  const stale = await evaluateReleaseGate({ evidenceDir: converted });
  assert.equal(stale.criteria.find(c => c.id === "paired-build-evidence").status, "pass");
  assert.match(stale.criteria.find(c => c.id === "size").failures.join(" "), /Cargo.lock differs from the checkout/);
  const duplicate = writeJson(path.join(tempDir(t), "other.json"), evidenceReport());
  const conflict = await evaluateReleaseGate({ evidenceDir: source, evidence: [duplicate] });
  assert.equal(conflict.criteria.find(c => c.id === "size").status, "fail");
});

test("desktop and benchmark failures or blockers survive an independent pass", async t => {
  const compressed = measuredDesktopRun(t, { compressibleBaseline: true });
  const proxy = await evaluateReleaseGate({ evidenceDir: compressed });
  const proxyFailure = proxy.criteria.find(c => c.id === "size");
  assert.equal(proxyFailure.status, "fail");
  assert.match(proxyFailure.failures.join(" "), /compressed download proxy is not smaller/);
  const oversized = measuredDesktopRun(t, { benchmarks: true, largePlist: true });
  const regression = await evaluateReleaseGate({ evidenceDir: oversized });
  const size = regression.criteria.find(c => c.id === "size");
  assert.equal(size.status, "fail");
  assert.match(size.failures.join(" "), /workbench: complete installed distribution is not smaller/);
  assert.equal(regression.fixtureSizeVerdict, false);
  updateReport(oversized, PLATFORM, "apps/fixtures", rows => { delete rows[0].distributionSize; });
  const incomplete = await evaluateReleaseGate({ evidenceDir: oversized });
  assert.equal(incomplete.criteria.find(c => c.id === "size").status, "fail");
  const dir = measuredDesktopRun(t);
  const file = path.join(dir, PLATFORM, "benchmark.json");
  writeJson(file, benchmarkReport());
  const partial = await evaluateReleaseGate({ evidenceDir: dir });
  assert.equal(partial.criteria.find(c => c.id === "size").status, "pass");
  assert.equal(partial.criteria.find(c => c.id === "performance").status, "blocked");
  for (const [edit, expected] of [
    [b => { b.gates.size.status = "fail"; }, "fail"],
    [b => { b.gates.size.installedSmaller = false; }, "fail"],
    [b => { b.gates.size.fixtures.counter.wholeSmaller = false; }, "fail"],
    [b => { b.gates.size.bindingErrors = ["mismatch"]; }, "fail"],
    [b => { b.artifacts.candidate.variant = "B"; }, "fail"],
    [b => { delete b.gates.size; }, "blocked"],
    [b => { b.artifacts.candidate.runtimeSha256 = "8".repeat(64); }, "fail"],
  ]) {
    const benchmark = benchmarkReport();
    edit(benchmark);
    writeJson(file, benchmark);
    const result = await evaluateReleaseGate({ evidenceDir: dir });
    assert.equal(result.criteria.find(c => c.id === "size").status, expected);
    assert.equal(result.fixtureSizeVerdict, expected === "fail" ? false : null);
    assert.equal(result.promotionAllowed, false);
  }
});

test("benchmark domains stay independent when another domain fails", async (t) => {
  const benchmark = benchmarkReport();
  benchmark.gates.verdict = "fail";
  benchmark.gates.promotionAllowed = false;
  benchmark.gates.promotionVerdict = "fail";
  benchmark.gates.blockers = ["relative.startupCold.median: exceeds limit"];
  benchmark.gates.relative.startupCold.status = "fail";
  benchmark.gates.relative.typingP95.status = "inconclusive";
  benchmark.gates.size.fixtures = {
    shell: { status: "pass", wholeSmaller: true, wholeDeltaBytes: -100 },
    counter: { status: "pass", wholeSmaller: true, wholeDeltaBytes: -200 },
    "virtual-list": { status: "pass", wholeSmaller: true, wholeDeltaBytes: -300 },
    shadcn: { status: "pass", wholeSmaller: true, wholeDeltaBytes: -400 },
    workbench: { status: "pass", wholeSmaller: true, wholeDeltaBytes: -500 },
    excalidraw: { status: "pass", wholeSmaller: true, wholeDeltaBytes: -600 },
  };
  const dir = writeCompleteEvidence(t, { mutations: { benchmark } });
  const gate = await evaluateReleaseGate({ ...BASE_GATE_OPTIONS, "evidence-dir": dir });
  const statuses = Object.fromEntries(gate.criteria.map((criterion) => [criterion.id, criterion.status]));
  assert.equal(statuses.performance, "pass");
  assert.equal(statuses["relative-changes"], "fail");
  assert.equal(statuses.size, "pass");
  assert.equal(gate.verdict, "fail");
  assert.equal(gate.promotionAllowed, false);
  assert.equal(gate.sizeObjective50Met, true);
  assert.equal(gate.fixtureSizeVerdict, true);
  const size = gate.criteria.find((criterion) => criterion.id === "size");
  assert.deepEqual(size.failures, []);
  assert.ok(size.details.some((line) => /required counter, virtual-list and Excalidraw/.test(line)));
  assert.ok(size.informational.some((line) => /6\/6 reported fixture distributions are smaller/.test(line)));
  assert.ok(size.informational.some((line) => /aggregate verdict=fail/.test(line)));
  const relative = gate.criteria.find((criterion) => criterion.id === "relative-changes");
  assert.ok(relative.failures.some((line) => /startupCold/.test(line)));
  assert.ok(relative.missingEvidence.some((line) => /typingP95/.test(line)));
});

test("absolute performance failures do not cascade into relative or size gates", async (t) => {
  const benchmark = benchmarkReport();
  benchmark.gates.absolute.startup.status = "fail";
  benchmark.gates.absolute.startup.reason = "startup budget exceeded";
  const dir = writeCompleteEvidence(t, { mutations: { benchmark } });
  const gate = await evaluateReleaseGate({ ...BASE_GATE_OPTIONS, "evidence-dir": dir });
  const statuses = Object.fromEntries(gate.criteria.map((criterion) => [criterion.id, criterion.status]));
  assert.equal(statuses.performance, "fail");
  assert.equal(statuses["relative-changes"], "pass");
  assert.equal(statuses.size, "pass");
  assert.ok(gate.criteria.find((criterion) => criterion.id === "performance").failures.some((line) => /startup budget exceeded/.test(line)));
});

test("incomplete or invalid benchmark binding blocks every benchmark criterion globally", async (t) => {
  const cases = [
    {
      name: "release binding invalid",
      mutate: (b) => {
        b.releaseBinding = { platform: PLATFORM, bound: false, evidenceProvided: true, status: "invalid", errors: ["digest mismatch"] };
      },
      expected: "fail",
    },
    {
      name: "release binding unverified",
      mutate: (b) => {
        b.releaseBinding = { platform: PLATFORM, bound: false, evidenceProvided: false, status: "unverified", errors: [] };
      },
      expected: "blocked",
    },
    {
      name: "stale release binding git revision",
      mutate: (b) => {
        b.releaseBinding = {
          platform: PLATFORM, bound: true, evidenceProvided: true, status: "pass",
          gitRevision: "f".repeat(40), errors: [], checks: [], passed: true,
          lockfiles: { "Cargo.lock": "b".repeat(64), "package-lock.json": "c".repeat(64) },
          compact: { runtimeSha256: COMPACT_SHA }, reference: { runtimeSha256: REFERENCE_SHA },
        };
      },
      expected: "fail",
    },
    {
      name: "benchmark validity invalid",
      mutate: (b) => {
        b.gates.validity = { status: "invalid", errors: ["pair digest mismatch"] };
      },
      expected: "fail",
    },
    {
      name: "gates release binding invalid",
      mutate: (b) => {
        b.gates.releaseBinding = { status: "invalid", bound: false, platform: PLATFORM, errors: ["not bound"] };
      },
      expected: "fail",
    },
  ];
  for (const testCase of cases) {
    const benchmark = benchmarkReport();
    testCase.mutate(benchmark);
    const dir = writeCompleteEvidence(t, { mutations: { benchmark } });
    const gate = await evaluateReleaseGate({ ...BASE_GATE_OPTIONS, "evidence-dir": dir });
    for (const id of ["performance", "relative-changes", "size"]) {
      const criterion = gate.criteria.find((item) => item.id === id);
      assert.equal(criterion.status, testCase.expected, `${testCase.name}: ${id}`);
    }
    assert.equal(gate.promotionAllowed, false, testCase.name);
  }
  // Missing paired build evidence leaves the benchmark unbound for all criteria.
  const dir = writeCompleteEvidence(t, { skip: ["evidence"] });
  const gate = await evaluateReleaseGate({ ...BASE_GATE_OPTIONS, "evidence-dir": dir });
  for (const id of ["performance", "relative-changes", "size"]) {
    const criterion = gate.criteria.find((item) => item.id === id);
    assert.equal(criterion.status, "blocked", `missing paired evidence: ${id}`);
    assert.ok(criterion.missingEvidence.some((line) => /no paired release evidence|bind the benchmark/.test(line)));
  }
  assert.equal(gate.promotionAllowed, false);
});

test("a partial platform set remains diagnostic even after two passing runs", async t => {
  for (const platforms of [[PLATFORM], ["linux-x64", "darwin-arm64"]]) {
    const runDirs = [1, 2].map(n => writeReleaseRun(t, n, { platforms }));
    const report = await evaluateReleaseGate({ runDirs, platforms });
    assert.equal(report.verdict, "pass");
    assert.equal(report.releaseReadiness.status, "blocked");
    assert.equal(report.cleanRunCount, 0);
    assert.match(report.releaseReadiness.blockers.join(" "), /all three desktop platforms/);
    assert.equal(report.promotionAllowed, false);
  }
});

test("only consecutive fully evaluated desktop runs with matching artifacts count", async t => {
  const first = writeReleaseRun(t, 1);
  const second = writeReleaseRun(t, 2);
  const third = writeReleaseRun(t, 3);
  const single = await evaluateReleaseGate({ runDirs: [first], "required-clean-runs": 1 });
  assert.equal(single.verdict, "pass");
  assert.equal(single.requiredCleanRuns, 2);
  assert.equal(single.cleanRunCount, 1);
  assert.equal(single.promotionAllowed, false);
  const pair = await evaluateReleaseGate({ runDirs: [first, second] });
  assert.equal(pair.promotionAllowed, true, JSON.stringify(pair.readiness.blockers));
  assert.equal(pair.releaseReady, true);
  assert.equal(pair.cleanRunCount, 2);
  assert.equal(pair.replacesDefault, false);
  const triple = await evaluateReleaseGate({ runDirs: [first, second, third], requiredCleanRuns: 3 });
  assert.equal(triple.promotionAllowed, true);
  assert.equal(triple.cleanRunCount, 3);

  for (const runDirs of [[second, first], [first, third], [first, first]]) {
    const result = await evaluateReleaseGate({ runDirs });
    assert.equal(result.verdict, "pass");
    assert.equal(result.cleanRunCount, 1);
    assert.equal(result.promotionAllowed, false);
  }
  const changed = writeReleaseRun(t, 2, { revision: "e".repeat(40) });
  const stale = await evaluateReleaseGate({ runDirs: [first, changed] });
  assert.equal(stale.verdict, "pass");
  assert.equal(stale.readiness.bindingConsistent, false);
  assert.match(stale.readiness.blockers.join(" "), /gitRevision differs/);

  updateReport(second, "darwin-arm64", "installation", r => { r.storagePreserved = false; });
  const failed = await evaluateReleaseGate({ runDirs: [first, second] });
  assert.equal(failed.readiness.status, "fail");
  assert.equal(failed.cleanRunCount, 0);
  const gap = await evaluateReleaseGate({ runDirs: [first, second, third] });
  assert.equal(gap.verdict, "pass");
  assert.equal(gap.cleanRunCount, 1);
  assert.equal(gap.promotionAllowed, false);
});

test("an internally consistent rebuild of the same commit resets the clean run count", async t => {
  const first = writeReleaseRun(t, 1);
  const second = writeReleaseRun(t, 2);
  const linux = path.join(second, PLATFORM);
  for (const file of fs.readdirSync(linux, { recursive: true })) {
    if (!file.endsWith(".json")) continue;
    const name = path.join(linux, file);
    fs.writeFileSync(name, fs.readFileSync(name, "utf8").replaceAll(COMPACT_SHA, "7".repeat(64)));
  }
  const result = await evaluateReleaseGate({ runDirs: [first, second] });
  assert.equal(result.verdict, "pass");
  assert.equal(result.cleanRunCount, 1);
  assert.equal(result.promotionAllowed, false);
  assert.match(result.readiness.blockers.join(" "), /linux-x64 compactSha256 differs/);
});

test("workflow identity, per-stage times and measurements prevent relabeled replay", async t => {
  const first = writeReleaseRun(t, 1);
  const second = writeReleaseRun(t, 2);
  for (const [name, edit, reason] of [
    ["evidence", r => { delete r.source.workflowRun; }, /workflow run identity/],
    ["evidence", r => { r.source.workflowRun.id = "9"; }, /different workflow run/],
    ["matrix", r => { r.generatedAt = "invalid"; }, /dated matrix/],
    ["matrix", r => { r.gates.requireComplete = false; }, /complete native compatibility/],
    ["matrix", r => { r.lanes.frames.compatTests = {}; }, /complete native compatibility/],
    ["benchmark", r => { r.artifacts.candidate.variant = "D"; }, /same compact variant/],
    ["matrix", r => { delete r.lanes["wpt-ui"].nodeLane; }, /complete native compatibility/],
    ["matrix", r => { r.lanes["wpt-canvas"].engine = "chromium"; }, /complete native compatibility/],
    ["matrix", r => { r.generatedAt = "2026-12-01T01:00:00.000Z"; }, /timestamp did not advance/],
    ["benchmark", r => { r.workloads.startupCold.baseline.firstPresentedFrameMs.median = 51; }, /observations were replayed/],
    ["traces-source", r => { delete r.stageTimings; }, /dated source/],
    ["smoke", r => { r.cases.forEach(c => c.durationMs--); }, /observations were replayed/],
    ["rollback", r => { r.cases.forEach(c => c.durationMs--); }, /observations were replayed/],
  ]) {
    const dir = tempDir(t);
    fs.cpSync(second, dir, { recursive: true });
    updateReport(dir, "darwin-arm64", name, edit);
    const result = await evaluateReleaseGate({ runDirs: [first, dir] });
    assert.equal(result.verdict, "pass");
    assert.equal(result.promotionAllowed, false);
    assert.match(result.readiness.blockers.join(" "), reason);
  }
  writeJson(path.join(second, "feature-claims.json"), { features: ["uiir"] });
  writeJson(path.join(second, "features", "uiir.json"), { schema: SCHEMA.feature, feature: "uiir", ok: true });
  const claimed = await evaluateReleaseGate({ runDirs: [first, second] });
  assert.equal(claimed.verdict, "pass");
  assert.equal(claimed.promotionAllowed, false);
  assert.match(claimed.readiness.blockers.join(" "), /claims differ/);
});

test("accessibility evidence must be platform-bound and cannot certify another platform", async (t) => {
  const platforms = ["linux-x64", "darwin-arm64"];
  const options = { ...BASE_GATE_OPTIONS, platforms: platforms.join(",") };
  const noMatrixA11y = (platform) => {
    const report = matrixReport({}, platform);
    delete report.accessibility;
    return report;
  };
  const missingAll = writeCompleteEvidence(t, { platforms, mutations: { matrix: noMatrixA11y } });
  const blocked = await evaluateReleaseGate({ ...options, "evidence-dir": missingAll });
  assert.equal(blocked.criteria.find((criterion) => criterion.id === "accessibility-and-input").status, "blocked");

  const linuxOnly = writeCompleteEvidence(t, {
    platforms,
    mutations: {
      matrix: noMatrixA11y,
      accessibility: (platform) => platform === "linux-x64" ? accessibilityReport({}, platform) : null,
    },
  });
  const onePlatform = await evaluateReleaseGate({ ...options, "evidence-dir": linuxOnly });
  const a11yBlocked = onePlatform.criteria.find((criterion) => criterion.id === "accessibility-and-input");
  assert.equal(a11yBlocked.status, "blocked");
  assert.ok(a11yBlocked.missingEvidence.some((line) => /darwin-arm64/.test(line)));
  assert.ok(!a11yBlocked.missingEvidence.some((line) => /linux-x64/.test(line)));

  const bothBound = writeCompleteEvidence(t, {
    platforms,
    mutations: {
      matrix: noMatrixA11y,
      accessibility: (platform) => accessibilityReport({}, platform),
    },
  });
  const passGate = await evaluateReleaseGate({ ...options, "evidence-dir": bothBound });
  assert.equal(passGate.criteria.find((criterion) => criterion.id === "accessibility-and-input").status, "pass");
  assert.equal(passGate.verdict, "pass");

  // A darwin report copied from linux cannot certify darwin.
  const wrongPlatformDir = writeCompleteEvidence(t, {
    platforms,
    mutations: { matrix: noMatrixA11y, accessibility: (platform) => accessibilityReport({}, platform) },
  });
  const darwinReportPath = path.join(wrongPlatformDir, "darwin-arm64", "accessibility.json");
  writeJson(darwinReportPath, accessibilityReport({}, "linux-x64"));
  const wrongPlatform = await evaluateReleaseGate({ ...options, "evidence-dir": wrongPlatformDir });
  assert.equal(wrongPlatform.criteria.find((criterion) => criterion.id === "accessibility-and-input").status, "fail");

  // Stale binary digest and stale git revision fail closed.
  for (const mutate of [
    (report) => { report.binary.sha256 = "0".repeat(64); },
    (report) => { report.gitRevision = "f".repeat(40); },
    (report) => { report.targetEngine = "v8"; },
    (report) => { report.categories.visualPixels = { status: "fail", failed: 1, failures: ["pixel diff"] }; },
  ]) {
    const dir = writeCompleteEvidence(t, {
      platforms,
      mutations: {
        matrix: noMatrixA11y,
        accessibility: (platform) => {
          const report = accessibilityReport({}, platform);
          if (platform === "darwin-arm64") mutate(report);
          return report;
        },
      },
    });
    const gate = await evaluateReleaseGate({ ...options, "evidence-dir": dir });
    assert.equal(gate.criteria.find((criterion) => criterion.id === "accessibility-and-input").status, "fail");
  }
});

test("trace coverage requires source and bytecode reports bound on every required platform", async (t) => {
  const platforms = ["linux-x64", "darwin-arm64"];
  const options = { ...BASE_GATE_OPTIONS, platforms: platforms.join(",") };
  const complete = writeCompleteEvidence(t, { platforms });
  const passGate = await evaluateReleaseGate({ ...options, "evidence-dir": complete });
  assert.equal(passGate.criteria.find((criterion) => criterion.id === "interaction-traces").status, "pass", JSON.stringify(passGate.criteria.find((criterion) => criterion.id === "interaction-traces"), null, 2));

  // Remove darwin bytecode trace: linux cannot certify darwin.
  const missingBytecode = writeCompleteEvidence(t, { platforms });
  fs.rmSync(path.join(missingBytecode, "darwin-arm64", "traces-bytecode.json"));
  const missing = await evaluateReleaseGate({ ...options, "evidence-dir": missingBytecode });
  const missingTraces = missing.criteria.find((criterion) => criterion.id === "interaction-traces");
  assert.equal(missingTraces.status, "blocked");
  assert.ok(missingTraces.missingEvidence.some((line) => /bytecode.*darwin-arm64/.test(line)));

  // Copying linux's source trace over darwin's must not certify darwin.
  const copied = writeCompleteEvidence(t, { platforms });
  fs.copyFileSync(
    path.join(copied, "linux-x64", "traces-source.json"),
    path.join(copied, "darwin-arm64", "traces-source.json"),
  );
  const copiedGate = await evaluateReleaseGate({ ...options, "evidence-dir": copied });
  const copiedTraces = copiedGate.criteria.find((criterion) => criterion.id === "interaction-traces");
  assert.equal(copiedTraces.status, "fail");
  assert.ok(copiedTraces.failures.some((line) => /darwin-arm64 evidence directory/.test(line)));

  // Stale digest, stale git, wrong variant and failing fixture fail closed.
  for (const [kind, mutate] of [
    ["bytecode", (report) => { report.binaries.compact.sha256 = "0".repeat(64); }],
    ["bytecode", (report) => { report.gitRevision = "f".repeat(40); report.environment.gitRevision = "f".repeat(40); }],
    ["source", (report) => { report.variant = "C"; }],
    ["bytecode", (report) => { report.fixtures["virtual-list"].pass = false; }],
    ["bytecode", (report) => { report.summary.acceptancePassed = false; }],
  ]) {
    const dir = writeCompleteEvidence(t, {
      platforms,
      mutations: {
        tracesSource: (platform) => {
          const report = tracesReport("source", {}, platform);
          if (kind === "source" && platform === "darwin-arm64") mutate(report);
          return report;
        },
        tracesBytecode: (platform) => {
          const report = tracesReport("bytecode", {}, platform);
          if (kind === "bytecode" && platform === "darwin-arm64") mutate(report);
          return report;
        },
      },
    });
    const gate = await evaluateReleaseGate({ ...options, "evidence-dir": dir });
    assert.equal(gate.criteria.find((criterion) => criterion.id === "interaction-traces").status, "fail");
  }

  // Missing required fixture is incomplete, not passing.
  const missingFixture = writeCompleteEvidence(t, {
    platforms,
    mutations: {
      tracesBytecode: (platform) => {
        if (platform !== "darwin-arm64") return tracesReport("bytecode", {}, platform);
        const report = tracesReport("bytecode", {}, platform);
        delete report.fixtures["interaction-a11y"];
        return report;
      },
    },
  });
  const missingFixtureGate = await evaluateReleaseGate({ ...options, "evidence-dir": missingFixture });
  const fixtureCriterion = missingFixtureGate.criteria.find((criterion) => criterion.id === "interaction-traces");
  assert.equal(fixtureCriterion.status, "blocked");
  assert.ok(fixtureCriterion.missingEvidence.some((line) => /interaction-a11y/.test(line)));
});

test("prior gate summaries cannot substitute for original evidence even when genuine", async t => {
  const first = writeReleaseRun(t, 1);
  const second = writeReleaseRun(t, 2);
  const prior = await evaluateReleaseGate({ "evidence-dir": first });
  const copy = await evaluateReleaseGate({ "evidence-dir": second });
  const forged = { ...prior, criteria: [{ id: "fake", status: "pass" }], promotionAllowed: true };
  for (const summary of [prior, copy, forged]) {
    const file = writeJson(path.join(tempDir(t), "renamed.json"), summary);
    const result = await evaluateReleaseGate({ "previous-run-dir": file, "evidence-dir": second });
    assert.equal(result.verdict, "pass");
    assert.equal(result.promotionAllowed, false);
    assert.equal(result.cleanRunCount, 1);
    assert.match(result.readiness.blockers.join(" "), /original evidence directory/);
  }
});
