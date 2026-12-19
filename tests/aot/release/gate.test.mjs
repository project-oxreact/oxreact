// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";

import { evaluateReleaseGate } from "../../../scripts/aot/release-gate.mjs";
import { SCHEMA, sha256File } from "../../../scripts/aot/release-lib.mjs";
import {
  descriptorForHost,
  repoRoot,
  tempDir,
  writeJson,
} from "./helpers.mjs";

const PLATFORM = "linux-x64";
const COMPACT_SHA = "1".repeat(64);
const REFERENCE_SHA = "2".repeat(64);

function evidenceReport(overrides = {}) {
  const descriptor = descriptorForHost({ arch: "x86_64", os: "linux" });
  return {
    schema: SCHEMA.evidence,
    ok: true,
    generatedAt: "2026-12-19T00:00:00.000Z",
    platform: PLATFORM,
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
        artifact: { path: "/tmp/compact", size: 1000, sha256: COMPACT_SHA },
        format: { format: "elf", arch: "x86_64", bits: 64, endian: "little" },
        expectedBuildCommand: "cargo build --profile dist -p oxreact-compact --bin oxreact-compact",
        formatMatchesHost: true,
        descriptor: { ok: true, descriptor, validation: { ok: true, errors: [] } },
      },
      reference: {
        artifact: { path: "/tmp/reference", size: 2000, sha256: REFERENCE_SHA },
        format: { format: "elf", arch: "x86_64", bits: 64, endian: "little" },
        expectedBuildCommand: "cargo build --profile dist -p oxreact-host --bin oxreact-runtime",
        formatMatchesHost: true,
        versionCheck: { ok: true },
      },
    },
    checks: [],
    errors: [],
    ...overrides,
  };
}

function smokeReport(overrides = {}) {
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
    platform: PLATFORM,
    inputs: { compact: { sha256: COMPACT_SHA }, reference: { sha256: REFERENCE_SHA } },
    options: { gpuAdapter: "software", noGpu: false },
    screenshots: { dimensionsMatch: true },
    cases,
    summary: { total: cases.length, passed: cases.length, failed: 0, skipped: 0 },
    errors: [],
    ...overrides,
  };
}

function rollbackReport(overrides = {}) {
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
    platform: PLATFORM,
    inputs: { compact: { sha256: COMPACT_SHA }, reference: { sha256: REFERENCE_SHA } },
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
    ...overrides,
  };
}

function auditReport(overrides = {}) {
  return {
    schema: "oxreact-v8-exclusion-audit/1",
    milestone: "M8",
    package: "oxreact-compact",
    target: "x86_64-unknown-linux-gnu",
    verdict: "pass",
    passed: true,
    requiredEvidence: { rustGraph: true, imports: true, linkMap: true, runtimeTrace: true, helpers: true },
    evidence: { binary: { sha256: COMPACT_SHA, v8Detected: false } },
    violations: [],
    missingEvidence: [],
    errors: [],
    summary: { checkedPackages: 100, checkedProcesses: 1, helperProcesses: 0, v8Findings: 0 },
    ...overrides,
  };
}

function matrixReport(overrides = {}) {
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
      nodeLane: { executed: true },
      runtimeLane: { executed: true },
    })),
  };
  lanes.excalidraw = {
    status: "passing",
    submodule: { clean: true, matchesTag: true },
    packaging: { pass: true },
    e2e: { status: "passing" },
    scenes: { status: "passing" },
  };
  lanes.negatives = {
    status: "passing",
    cases: [{ id: "aot-truncated-pack", category: "aot-corruption", compact: { ran: true, pass: true } }],
    aotLiveRuntimeChecks: 1,
  };
  return {
    schemaVersion: 1,
    generatedAt: "2026-12-19T00:00:00.000Z",
    preset: "m8",
    accessibility: { status: "passing", checked: ["names", "roles", "focus"] },
    runtime: {
      requestedKind: "compact",
      variant: "C",
      verification: { valid: true, runtimeKind: "compact", variant: "C", detectedEngine: "quickjs-ng", sha256: COMPACT_SHA },
    },
    trackedResults: { unchanged: true },
    gates: {
      milestone: "M8",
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
    ...overrides,
  };
}

function benchmarkReport(overrides = {}) {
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
    environment: { host: { platform: "linux", platformId: PLATFORM }, display: { lavapipe: false, headless: false } },
    artifacts: {
      baseline: { variant: "A", engineId: "v8", sha256: "e".repeat(64), runtimeSha256: REFERENCE_SHA },
      candidate: { variant: "C", engineId: "quickjs-ng", sha256: "f".repeat(64), runtimeSha256: COMPACT_SHA },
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
    ...overrides,
  };
}

function signingReport(overrides = {}) {
  return {
    schema: SCHEMA.signing,
    production: true,
    signed: true,
    verified: true,
    artifacts: [
      {
        platform: PLATFORM,
        kind: "AppImage",
        sha256: "9".repeat(64),
        signature: "ml-dsa-65:AAAA",
        verified: true,
      },
    ],
    ...overrides,
  };
}

function desktopReports() {
  const fixtures = [], packaged = [];
  for (const name of ["shell","counter","virtual-list","shadcn","workbench","excalidraw"]) {
    for (const variant of ["A","B","C"]) {
      const runtime = evidenceReport().artifacts[variant === "A" ? "reference" : "compact"].artifact;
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
    kind:"AppImage", target:"linux-x86_64", templateSha256:COMPACT_SHA,
    damagedUpdateRejected:true, storagePreserved:true,
    launches:["1.0.0","1.0.0","1.1.0","1.0.0","1.0.0"],
    releases:["1.0.0","1.1.0"].map((version,i) => ({
      version, imageBytes:900, executableBytes:1100, sha256:String(i+5).repeat(64),
    })),
  };
  return {fixtures, packaged, installation};
}

function writeCompleteEvidence(t, { skip = [], mutations = {} } = {}) {
  const dir = tempDir(t);
  const platformDir = path.join(dir, PLATFORM);
  const put = (name, value) => writeJson(path.join(platformDir, name), value);
  if (!skip.includes("evidence")) put("evidence.json", mutations.evidence ?? evidenceReport());
  if (!skip.includes("smoke")) put("smoke.json", mutations.smoke ?? smokeReport());
  if (!skip.includes("rollback")) put("rollback.json", mutations.rollback ?? rollbackReport());
  const desktop = desktopReports();
  if (!skip.includes("apps")) {
    put("apps/fixtures.json", mutations.fixtures ?? desktop.fixtures);
    put("apps/packaged.json", mutations.packaged ?? desktop.packaged);
  }
  if (!skip.includes("installation")) put("installation.json", mutations.installation ?? desktop.installation);
  if (!skip.includes("audit")) writeJson(path.join(dir, "audit.json"), mutations.audit ?? auditReport());
  if (!skip.includes("matrix")) writeJson(path.join(dir, "matrix.json"), mutations.matrix ?? matrixReport());
  if (!skip.includes("benchmark")) writeJson(path.join(dir, "benchmark.json"), mutations.benchmark ?? benchmarkReport());
  if (!skip.includes("signing")) writeJson(path.join(dir, "signing.json"), mutations.signing ?? signingReport());
  if (!skip.includes("accessibility") && mutations.accessibility) {
    writeJson(path.join(dir, "accessibility.json"), mutations.accessibility);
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
  assert.equal(report.promotionAllowed, true);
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
  const reportMode = spawnSync(process.execPath, [...common, "--mode", "report"], { encoding: "utf8" });
  assert.equal(reportMode.status, 0, reportMode.stderr);
  assert.match(reportMode.stdout, /release gate: BLOCKED/);
  const enforceMode = spawnSync(process.execPath, [...common, "--mode", "enforce"], { encoding: "utf8" });
  assert.equal(enforceMode.status, 2, enforceMode.stderr);
  assert.match(enforceMode.stdout, /release gate: BLOCKED/);
  const passingDir = writeCompleteEvidence(t);
  const passing = spawnSync(
    process.execPath,
    [script, "--evidence-dir", passingDir, "--platforms", PLATFORM, "--mode", "enforce", "--out", path.join(passingDir, "gate.json")],
    { encoding: "utf8" },
  );
  assert.equal(passing.status, 0, passing.stderr || passing.stdout);
  assert.match(passing.stdout, /release gate: PASS/);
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
      accessibility: { ok: true, checks: ["names", "roles", "keyboard"] },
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
