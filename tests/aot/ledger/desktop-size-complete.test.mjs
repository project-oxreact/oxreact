// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import {
  FIXTURES,
  PLATFORMS,
  REQUIRED_LOCKFILES,
  VARIANTS,
  buildDesktopSizeReport,
} from "../../../scripts/aot/desktop-size.mjs";
import { evaluateReleaseGate } from "../../../scripts/aot/release-gate.mjs";
import {
  measureDistributionSize,
  validateDistributionMeasurement,
} from "../../../scripts/aot/distribution-size.mjs";
import {
  currentCheckoutLockDrift,
  evidenceRevision,
  finalCiEvidenceDir,
  hasDesktopEvidence,
  materializeHistoricalLockRepo,
  matchingHistoricalLocks,
  readEvidence,
  realEvidenceDir,
} from "./desktop-locks.mjs";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
const historicalReportPath = path.join(repoRoot, "tests/aot/ledger/desktop-size.report.json");
const finalCiReportPath = path.join(repoRoot, "tests/aot/ledger/desktop-size-87fe3c6.report.json");
const realGates = realEvidenceDir;

const sha = (value) => crypto.createHash("sha256").update(value).digest("hex");
test("both published size reports match the archived lockfiles without Git or downloads", t => {
  for (const file of [historicalReportPath, finalCiReportPath]) {
    const { gitRevision, lockfiles } = JSON.parse(fs.readFileSync(file, "utf8")).provenance;
    const original = materializeHistoricalLockRepo(t, gitRevision, {
      useGit: false,
      files: Object.keys(lockfiles),
    });
    assert.ok(original, gitRevision);
    for (const [name, evidence] of Object.entries(lockfiles)) {
      const bytes = fs.readFileSync(path.join(original.repoRoot, name));
      assert.equal(bytes.length, evidence.canonicalSize);
      assert.equal(sha(bytes), evidence.canonicalSha256);
    }
  }
});

const tempRoot = () => {
  return fs.mkdtempSync(path.join(os.tmpdir(), "distribution-gate-"));
};
const writeText = (file, value) => {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, value);
};
const writeJson = (file, value) => writeText(file, `${JSON.stringify(value, null, 2)}\n`);

function incompressibleBytes(size, seed) {
  const out = Buffer.alloc(size);
  let x = (seed >>> 0) || 1;
  for (let i = 0; i < size; i += 1) {
    x ^= x << 13; x >>>= 0;
    x ^= x >>> 17; x >>>= 0;
    x ^= x << 5; x >>>= 0;
    out[i] = x & 0xff;
  }
  return out;
}

function createRepoLockfiles(root) {
  const files = Object.fromEntries(REQUIRED_LOCKFILES.map((name) => {
    if (name === "Cargo.lock") return [name, "version = 4\nlock\n"];
    if (name === "package-lock.json") return [name, "{\"lockfileVersion\":3}\n"];
    if (name === "rust-toolchain.toml") return [name, "[toolchain]\nchannel = \"1.98.1\"\n"];
    return [name, `${name} synthetic lockfile\n`];
  }));
  for (const [name, text] of Object.entries(files)) writeText(path.join(root, name), text);
  return Object.fromEntries(Object.entries(files).map(([name, text]) => [name, {
    path: name, present: true, size: Buffer.byteLength(text), sha256: sha(Buffer.from(text)),
  }]));
}

function platformFixtureTemplate(platformId) {
  if (platformId === "linux-x64") {
    return {
      host: { platform: "linux", arch: "x64", archName: "x86_64", os: "linux", release: "test" },
      format: { format: "elf", arch: "x86_64", bits: 64, endian: "little" },
      descriptor: { os: "linux", arch: "x86_64", abi: "gnu" },
      target: "linux-x86_64", kind: "AppImage",
    };
  }
  if (platformId === "darwin-arm64") {
    return {
      host: { platform: "darwin", arch: "arm64", archName: "aarch64", os: "macos", release: "test" },
      format: { format: "macho", arch: "aarch64", bits: 64, endian: "little" },
      descriptor: { os: "macos", arch: "aarch64", abi: "apple" },
      target: "darwin-aarch64", kind: "Dmg",
    };
  }
  throw new Error(`unsupported test platform ${platformId}`);
}

function makeEvidence(platformId, lockfiles, { referenceSize, compactSize }) {
  const t = platformFixtureTemplate(platformId);
  const referenceSha = sha(`reference:${platformId}`);
  const compactSha = sha(`compact:${platformId}`);
  return {
    hash: { referenceSha, compactSha },
    evidence: {
      schema: "oxreact-aot-release-evidence/1",
      ok: true,
      generatedAt: "2026-01-01T00:00:00.000Z",
      platform: platformId,
      host: t.host,
      source: { repository: "project-oxreact/oxreact", gitRevision: "a".repeat(40), lockfiles },
      toolchain: {
        node: "v26.15.1",
        rustc: { command: "rustc --version", ok: true, version: "rustc 1.98.1 (test)" },
        cargo: { command: "cargo --version", ok: true, version: "cargo 1.98.1 (test)" },
      },
      build: { profile: "dist", expectedCommands: { reference: "cargo build --dist ref", compact: "cargo build --dist compact" } },
      artifacts: {
        compact: {
          artifact: { path: "/runner/compact", size: compactSize, sha256: compactSha },
          format: t.format,
          expectedBuildCommand: "cargo build --dist compact",
          formatMatchesHost: true,
          errors: [],
          descriptor: {
            ok: true,
            validation: { ok: true, errors: [] },
            descriptor: {
              schema: 1, runtime: "compact", engine: "quickjs-ng", engineBuild: "quickjs-ng/test",
              compilerBuild: "oxreact-bytecode/test", bytecodeFormat: 29, abi: t.descriptor.abi,
              os: t.descriptor.os, arch: t.descriptor.arch, pointerBits: 64, jsValueBytes: 16, parser: true,
            },
          },
        },
        reference: {
          artifact: { path: "/runner/reference", size: referenceSize, sha256: referenceSha },
          format: t.format,
          expectedBuildCommand: "cargo build --dist ref",
          formatMatchesHost: true,
          errors: [],
          versionCheck: { ok: true, stdout: "oxreact-runtime test\n" },
        },
      },
      pack: { errors: [] },
      companions: {},
      checks: [
        { id: "compact-descriptor", ok: true },
        { id: "reference-version", ok: true },
        { id: "source-provenance", ok: true },
        { id: "pack-structure", ok: true },
      ],
      errors: [],
    },
  };
}

function makeInstallation(platformId, compactSha) {
  const t = platformFixtureTemplate(platformId);
  return {
    schema: 1,
    target: t.target,
    templateSha256: compactSha,
    ephemeralOnly: true,
    developerHooks: true,
    offline: true,
    kind: t.kind,
    method: "disposable rehearsal",
    releases: [
      { version: "1.0.0", sha256: sha(`installer:${platformId}:1`), imageBytes: 5000, executableBytes: 800 },
      { version: "1.1.0", sha256: sha(`installer:${platformId}:2`), imageBytes: 5100, executableBytes: 800 },
    ],
    launches: ["1.0.0", "1.0.0", "1.1.0", "1.0.0", "1.0.0"],
    damagedUpdateRejected: true,
    storagePreserved: true,
  };
}

function makeMacBundle(dir, options) {
  const app = path.join(dir, `${options.name}.app`);
  writeText(path.join(app, "Contents", "MacOS", options.name), incompressibleBytes(options.executableBytes, options.seed + 1));
  writeText(path.join(app, "Contents", "Resources", "app.oxpak"), incompressibleBytes(options.packBytes, 777));
  writeText(path.join(app, "Contents", "Info.plist"), incompressibleBytes(options.plistBytes, options.seed + 3));
  writeText(path.join(app, "Contents", "PkgInfo"), incompressibleBytes(options.pkginfoBytes, options.seed + 4));
  writeText(path.join(app, "Contents", "_CodeSignature", "CodeResources"), incompressibleBytes(options.codeSignatureBytes, options.seed + 5));
  writeText(path.join(app, "Contents", "Resources", "THIRD_PARTY_NOTICES.txt"), incompressibleBytes(options.noticesBytes, options.seed + 6));
  return app;
}

function writeLinuxEnvironment(root) {
  const repoDir = path.join(root, "repo");
  const evidenceDir = path.join(root, "evidence");
  const lockfiles = createRepoLockfiles(repoDir);
  writeJson(path.join(evidenceDir, "linux-x64", "evidence.json"),
    makeEvidence("linux-x64", lockfiles, { referenceSize: 1000, compactSize: 400 }).evidence);
  const compactSha = sha("compact:linux-x64");
  writeJson(path.join(evidenceDir, "linux-x64", "installation.json"), makeInstallation("linux-x64", compactSha));
  const variantDirs = {};
  const rows = [];
  let seed = 10;
  for (const variant of ["A", "B", "C"]) {
    const runtimeBytes = variant === "A" ? 1000 : 400;
    const packBytes = variant === "C" ? 180 : 100;
    const wholeExecutableBytes = runtimeBytes + packBytes + 32;
    const file = path.join(root, "outputs", "linux", variant, "counter");
    writeText(file, incompressibleBytes(wholeExecutableBytes, seed));
    seed += 17;
    const distributionSize = measureDistributionSize(file, { platform: "linux-x64" });
    variantDirs[variant] = { file, distributionSize };
    rows.push({
      name: "counter", variant, buildMs: 10, hooks: true, input: sha("input:linux:counter"),
      binary: file, pack: `/synthetic/linux/${variant}/counter.oxpak`,
      templateSha256: variant === "A" ? sha("reference:linux-x64") : compactSha,
      runtimeBytes, packBytes, wholeExecutableBytes, outputBytes: wholeExecutableBytes,
      executableSha256: distributionSize.executableSha256,
      packSha256: variant === "C" ? sha("pack:linux:C") : sha("pack:linux:source"),
      bundlePack: null, compiled: variant === "C",
      distributionSize,
      installedDistributionBytes: distributionSize.totalInstalledBytes,
      compressedDownloadProxyBytes: distributionSize.compressedDownloadProxyBytes,
    });
  }
  writeJson(path.join(evidenceDir, "linux-x64", "apps", "fixtures.json"), rows);
  return { repoDir, evidenceDir, rows, variantDirs };
}

function writeMacEnvironment(root, { ancillaryA, ancillaryC }) {
  const repoDir = path.join(root, "repo");
  const evidenceDir = path.join(root, "evidence");
  const lockfiles = createRepoLockfiles(repoDir);
  const { hash: evidenceHash } = makeEvidence("darwin-arm64", lockfiles, { referenceSize: 300, compactSize: 200 });
  writeJson(path.join(evidenceDir, "darwin-arm64", "evidence.json"),
    makeEvidence("darwin-arm64", lockfiles, { referenceSize: 300, compactSize: 200 }).evidence);
  writeJson(path.join(evidenceDir, "darwin-arm64", "installation.json"),
    makeInstallation("darwin-arm64", evidenceHash.compactSha));
  const rows = [];
  const specs = {
    A: { runtimeBytes: 300, packBytes: 50, executableBytes: 350, ancillaryBytes: ancillaryA, template: evidenceHash.referenceSha, compiled: false, seed: 100 },
    B: { runtimeBytes: 200, packBytes: 50, executableBytes: 250, ancillaryBytes: 150, template: evidenceHash.compactSha, compiled: false, seed: 200 },
    C: { runtimeBytes: 200, packBytes: 90, executableBytes: 250, ancillaryBytes: ancillaryC, template: evidenceHash.compactSha, compiled: true, seed: 300 },
  };
  for (const variant of ["A", "B", "C"]) {
    const spec = specs[variant];
    const baseAncillary = 90 + 8 + 25; // Info.plist + PkgInfo + CodeResources
    const noticesBytes = spec.ancillaryBytes - baseAncillary;
    assert.ok(noticesBytes > 0, "ancillary test sizes must leave room for notices");
    const bundle = makeMacBundle(path.join(root, "outputs", "darwin"), {
      name: `Counter${variant}`,
      seed: spec.seed,
      executableBytes: spec.executableBytes,
      packBytes: spec.packBytes,
      plistBytes: 90,
      pkginfoBytes: 8,
      codeSignatureBytes: 25,
      noticesBytes,
    });
    const distributionSize = measureDistributionSize(bundle, { platform: "darwin-arm64" });
    rows.push({
      name: "counter", variant, buildMs: 10, hooks: true, input: sha("input:darwin:counter"),
      binary: path.join(bundle, "Contents", "MacOS", `Counter${variant}`),
      pack: `/synthetic/darwin/${variant}/counter.oxpak`,
      templateSha256: spec.template,
      runtimeBytes: spec.runtimeBytes,
      packBytes: spec.packBytes,
      wholeExecutableBytes: spec.executableBytes,
      outputBytes: spec.runtimeBytes + spec.packBytes,
      executableSha256: distributionSize.executableSha256,
      packSha256: distributionSize.splitPackSha256,
      bundlePack: path.join(bundle, "Contents", "Resources", "app.oxpak"),
      compiled: spec.compiled,
      distributionSize,
      installedDistributionBytes: distributionSize.totalInstalledBytes,
      compressedDownloadProxyBytes: distributionSize.compressedDownloadProxyBytes,
    });
  }
  writeJson(path.join(evidenceDir, "darwin-arm64", "apps", "fixtures.json"), rows);
  return { repoDir, evidenceDir, rows };
}

test("desktop-size surfaces complete installed and compressed-proxy gates when fixture measurements are present", () => {
  const dir = tempRoot();
  try {
    const env = writeLinuxEnvironment(dir);
    const report = buildDesktopSizeReport({
      evidenceDir: env.evidenceDir,
      repoRoot: env.repoDir,
      platforms: ["linux-x64"],
      fixtures: ["counter"],
    });
    assert.equal(report.gate.status, "pass", JSON.stringify(report.gate.reasons));
    assert.equal(report.gate.validation, "pass");
    assert.equal(report.gate.completeDistribution, "pass");
    assert.equal(report.gate.size, "pass");
    assert.equal(report.completeDistribution.measured, true);
    assert.equal(report.completeDistribution.gate.status, "pass");
    assert.equal(report.completeDistribution.gate.measured, true);
    assert.deepEqual(report.completeDistribution.missingMeasurements, []);
    assert.equal(report.platforms["linux-x64"].completeDistributionGate.status, "pass");
    const platform = report.completeDistribution.platforms["linux-x64"];
    const fixture = platform.fixtures.counter;
    assert.equal(fixture.variants.A.totalInstalledBytes, env.variantDirs.A.distributionSize.totalInstalledBytes);
    assert.equal(fixture.variants.C.compressedDownloadProxyBytes, env.variantDirs.C.distributionSize.compressedDownloadProxyBytes);
    const comparison = fixture.comparisons["A->C"];
    assert.equal(comparison.installedDeltaBytes, env.variantDirs.C.distributionSize.totalInstalledBytes - env.variantDirs.A.distributionSize.totalInstalledBytes);
    assert.equal(comparison.installedSmaller, true);
    assert.equal(comparison.compressedProxySmaller, true);
    assert.equal(comparison.bothSmaller, true);
    assert.equal(fixture.gate.status, "pass");
    assert.equal(report.platforms["linux-x64"].fixtures.counter.variants.A.distributionSize.compressedDownloadProxy.proxy, true);
    assert.match(report.residualLimits.join("\n"), /complete installed distribution|actual output|compressedDownloadProxyBytes/i);
    assert.equal(JSON.stringify(report).includes(dir), false);
    assert.equal(JSON.stringify(report).includes("/runner"), false);

    // Missing one variant measurement rejects the report and explains the gap.
    const partialRows = env.rows.map((row) => row.variant === "B" ? { ...row } : row);
    delete partialRows.find((row) => row.variant === "B").distributionSize;
    writeJson(path.join(env.evidenceDir, "linux-x64", "apps", "fixtures.json"), partialRows);
    const missing = buildDesktopSizeReport({
      evidenceDir: env.evidenceDir,
      repoRoot: env.repoDir,
      platforms: ["linux-x64"],
      fixtures: ["counter"],
    });
    assert.equal(missing.gate.status, "fail");
    assert.equal(missing.gate.validation, "fail");
    assert.equal(missing.completeDistribution.measured, false);
    assert.deepEqual(missing.completeDistribution.missingMeasurements, [
      { platform: "linux-x64", fixture: "counter", variant: "B" },
    ]);
    assert.ok(missing.gate.reasons.some((reason) => reason.includes("distributionSize measurement is missing") ||
      reason.includes("complete distribution measurement is missing")));

    // A tampered measurement is rejected by validation, not silently accepted.
    const tamperedRows = structuredClone(env.rows);
    tamperedRows[2].distributionSize.totalInstalledBytes += 5;
    writeJson(path.join(env.evidenceDir, "linux-x64", "apps", "fixtures.json"), tamperedRows);
    const tampered = buildDesktopSizeReport({
      evidenceDir: env.evidenceDir,
      repoRoot: env.repoDir,
      platforms: ["linux-x64"],
      fixtures: ["counter"],
    });
    assert.equal(tampered.gate.status, "fail");
    assert.equal(tampered.platforms["linux-x64"].validation.ok, false);
    assert.ok(tampered.platforms["linux-x64"].validation.errors.some((message) => message.includes("does not equal totalInstalledBytes")));
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("macOS complete distribution gate includes ancillary bundle files even when old split-pack totals shrink", () => {
  const passDir = tempRoot();
  const failDir = tempRoot();
  try {
    const passEnv = writeMacEnvironment(passDir, { ancillaryA: 200, ancillaryC: 130 });
    const pass = buildDesktopSizeReport({
      evidenceDir: passEnv.evidenceDir,
      repoRoot: passEnv.repoDir,
      platforms: ["darwin-arm64"],
      fixtures: ["counter"],
    });
    assert.equal(pass.gate.status, "pass", JSON.stringify(pass.gate.reasons));
    assert.equal(pass.gate.completeDistribution, "pass");
    const passFixture = pass.completeDistribution.platforms["darwin-arm64"].fixtures.counter;
    assert.equal(passFixture.variants.A.totalInstalledBytes, 350 + 50 + 200);
    assert.equal(passFixture.variants.C.totalInstalledBytes, 250 + 90 + 130);
    assert.equal(passFixture.variants.C.ancillary.bundleMetadataBytes, 98);
    assert.equal(passFixture.variants.C.ancillary.codeSignatureBytes, 25);
    assert.equal(passFixture.variants.C.ancillary.noticesBytes, 7);
    assert.equal(passFixture.comparisons["A->C"].installedDeltaBytes, (250 + 90 + 130) - (350 + 50 + 200));
    assert.equal(passFixture.comparisons["A->C"].installedSmaller, true);
    assert.equal(passFixture.comparisons["A->C"].compressedProxySmaller, true);
    assert.equal(passFixture.gate.status, "pass");
    // Historical/legacy fields remain present and are not replaced.
    assert.equal(pass.platforms["darwin-arm64"].fixtures.counter.comparisons["A->C"].wholeSmaller, true);
    assert.equal(pass.summary.allFixturesSmaller, true);

    const failEnv = writeMacEnvironment(failDir, { ancillaryA: 200, ancillaryC: 500 });
    const fail = buildDesktopSizeReport({
      evidenceDir: failEnv.evidenceDir,
      repoRoot: failEnv.repoDir,
      platforms: ["darwin-arm64"],
      fixtures: ["counter"],
    });
    // The legacy executable+split-pack comparison still shrinks, but complete
    // installed distribution includes ancillary files and must fail.
    assert.equal(fail.platforms["darwin-arm64"].fixtures.counter.comparisons["A->C"].wholeSmaller, true);
    assert.equal(fail.platforms["darwin-arm64"].fixtures.counter.comparisons["A->C"].totalDistributionDeltaBytes, -60);
    assert.equal(fail.completeDistribution.measured, true);
    assert.equal(fail.completeDistribution.gate.status, "fail");
    assert.equal(fail.completeDistribution.platforms["darwin-arm64"].fixtures.counter.gate.installedSmaller, false);
    assert.equal(fail.gate.status, "fail");
    assert.equal(fail.gate.size, "fail");
    assert.equal(fail.gate.completeDistribution, "fail");
    assert.ok(fail.gate.reasons.some((reason) => reason.includes("complete installed distribution is not smaller")));
  } finally {
    fs.rmSync(passDir, { recursive: true, force: true });
    fs.rmSync(failDir, { recursive: true, force: true });
  }
});

test("historical report compatibility requires exact original locks and cannot pass drifted defaults", (t) => {
  if (!hasDesktopEvidence(realGates, PLATFORMS)) {
    return t.skip("requires the three downloaded desktop CI reports");
  }
  const golden = JSON.parse(fs.readFileSync(historicalReportPath, "utf8"));
  const drift = currentCheckoutLockDrift(realGates, PLATFORMS);
  const defaultReport = buildDesktopSizeReport({
    evidenceDir: realGates,
    explainMissing: true,
  });
  if (!drift.matches) {
    assert.equal(defaultReport.gate.status, "fail");
    assert.equal(defaultReport.gate.validation, "fail");
    assert.equal(defaultReport.gate.provenance, "fail");
    for (const lockName of drift.driftedLockfiles) {
      assert.ok(defaultReport.gate.reasons.some((reason) => reason.includes(lockName) && (
        reason.includes("do not match the repository lockfile") ||
        reason.includes("entry is missing") ||
        reason.includes("cannot read repository lockfile"))),
      `default historical validation must reject drifted ${lockName}`);
    }
    assert.notDeepEqual(defaultReport.gate, golden.gate);
  } else {
    assert.deepEqual(defaultReport.gate, golden.gate);
  }
  assert.equal(defaultReport.completeDistribution.measured, false);
  assert.equal(defaultReport.completeDistribution.gate.status, "fail");
  assert.equal(defaultReport.completeDistribution.missingMeasurements.length, 54);
  assert.match(defaultReport.completeDistribution.explanation, /distributionSize|fixtures\.mjs/);
  assert.match(defaultReport.residualLimits.join("\n"), /Historical report compatibility/);

  const matched = matchingHistoricalLocks(t, realGates, PLATFORMS);
  if (!matched.available) {
    return t.skip(matched.reason);
  }
  const report = buildDesktopSizeReport({
    evidenceDir: realGates,
    repoRoot: matched.repoRoot,
    explainMissing: true,
  });
  assert.equal(report.gate.status, "pass", JSON.stringify(report.gate.reasons));
  assert.deepEqual(report.gate, golden.gate);
  assert.deepEqual(report.platforms, golden.platforms);
  assert.deepEqual(report.provenance, golden.provenance);
  assert.deepEqual(report.summary, golden.summary);
  assert.equal(report.completeDistribution.measured, false);
  assert.equal(report.completeDistribution.gate.status, "fail");
  assert.equal(report.completeDistribution.missingMeasurements.length, 54);
  assert.ok(report.completeDistribution.missingMeasurements.every((entry) => entry.platform && entry.fixture && entry.variant));
  assert.match(report.completeDistribution.explanation, /distributionSize|fixtures\.mjs/);
  assert.match(report.residualLimits.join("\n"), /Historical report compatibility/);
  assert.equal(JSON.stringify(report).includes(matched.repoRoot), false);
});

test("final-ci 50512456292 at 87fe3c6 validates 54 complete distributions with exact original locks and rejects drift", {
  timeout: 60_000,
}, async (t) => {
  if (!hasDesktopEvidence(finalCiEvidenceDir, PLATFORMS)) {
    return t.skip("requires downloaded final-ci reports for run 50512456292");
  }
  const evidence = readEvidence(finalCiEvidenceDir);
  assert.equal(evidence.source.workflowRun?.id, "50512456292");
  assert.equal(evidenceRevision(finalCiEvidenceDir), "87fe3c603506c9627cff287710a0dbe77624fac4");
  for (const platformId of PLATFORMS) {
    const platformEvidence = readEvidence(finalCiEvidenceDir, platformId);
    assert.equal(platformEvidence.source.workflowRun?.id, "50512456292");
    assert.equal(platformEvidence.source.gitRevision, "87fe3c603506c9627cff287710a0dbe77624fac4");
  }
  const drift = currentCheckoutLockDrift(finalCiEvidenceDir, PLATFORMS);
  const defaultReport = buildDesktopSizeReport({ evidenceDir: finalCiEvidenceDir });
  if (!drift.matches) {
    assert.equal(defaultReport.gate.status, "fail");
    assert.equal(defaultReport.gate.validation, "fail");
    assert.equal(defaultReport.gate.provenance, "fail");
    assert.equal(defaultReport.completeDistribution.gate.status, "fail");
    for (const lockName of drift.driftedLockfiles) {
      assert.ok(defaultReport.gate.reasons.some((reason) => reason.includes(lockName) && (
        reason.includes("do not match the repository lockfile") ||
        reason.includes("entry is missing") ||
        reason.includes("cannot read repository lockfile"))),
      `final-ci default validation must reject drifted ${lockName}`);
    }
    // The release gate uses the default validator and must reject drifted
    // current locks even though every platform supplied the same old digest.
    const releaseGate = await evaluateReleaseGate({ evidenceDir: finalCiEvidenceDir });
    const size = releaseGate.criteria.find((criterion) => criterion.id === "size");
    assert.notEqual(size.status, "pass");
    assert.match(size.failures.join(" "), /desktop size check failed|Cargo\.lock/);
    assert.equal(releaseGate.promotionAllowed, false);
  } else {
    assert.equal(defaultReport.gate.status, "pass");
  }

  const matched = matchingHistoricalLocks(t, finalCiEvidenceDir, PLATFORMS);
  if (!matched.available) {
    return t.skip(matched.reason);
  }
  const report = buildDesktopSizeReport({
    evidenceDir: finalCiEvidenceDir,
    repoRoot: matched.repoRoot,
  });
  assert.equal(report.gate.status, "pass", JSON.stringify(report.gate.reasons));
  assert.equal(report.gate.validation, "pass");
  assert.equal(report.gate.provenance, "pass");
  assert.equal(report.gate.size, "pass");
  assert.equal(report.gate.installerProvenance, "pass");
  assert.equal(report.gate.completeDistribution, "pass");
  assert.equal(report.summary.fixtureRuns, 54);
  assert.equal(report.completeDistribution.measured, true);
  assert.equal(report.completeDistribution.gate.status, "pass");
  assert.equal(report.completeDistribution.gate.measured, true);
  assert.deepEqual(report.completeDistribution.missingMeasurements, []);
  assert.equal(report.provenance.ok, true);
  assert.equal(report.provenance.gitRevision, "87fe3c603506c9627cff287710a0dbe77624fac4");

  let records = 0;
  const smaller = [];
  for (const platformId of PLATFORMS) {
    const platform = report.completeDistribution.platforms[platformId];
    assert.equal(platform.gate.status, "pass", `${platformId}: ${platform.gate.reasons.join("; ")}`);
    assert.equal(platform.gate.measured, true);
    for (const fixtureName of FIXTURES) {
      const fixture = platform.fixtures[fixtureName];
      for (const variant of VARIANTS) {
        const measured = fixture.variants[variant];
        assert.ok(measured && Number.isSafeInteger(measured.totalInstalledBytes) &&
          measured.totalInstalledBytes > 0, `${platformId}/${fixtureName}/${variant} measurement missing`);
        assert.equal(typeof measured.compressedDownloadProxyBytes, "number");
        records += 1;
      }
      const comparison = fixture.comparisons["A->C"];
      assert.equal(comparison.installedSmaller, true, `${platformId}/${fixtureName} installed not smaller`);
      assert.equal(comparison.compressedProxySmaller, true, `${platformId}/${fixtureName} proxy not smaller`);
      assert.equal(comparison.bothSmaller, true);
      assert.ok(comparison.installedDeltaBytes < 0);
      assert.ok(comparison.compressedProxyDeltaBytes < 0);
      smaller.push({ platformId, fixtureName, comparison });
    }
  }
  assert.equal(records, 54);
  assert.equal(smaller.length, 18);
  // A few concrete measured values from the real 87fe3c6 run.
  const linuxExcal = report.completeDistribution.platforms["linux-x64"].fixtures.excalidraw.comparisons["A->C"];
  assert.equal(linuxExcal.baseline.totalInstalledBytes, 112401968);
  assert.equal(linuxExcal.candidate.totalInstalledBytes, 82288992);
  assert.equal(linuxExcal.compressedProxyDeltaBytes, -13345534);
  const darwinExcal = report.completeDistribution.platforms["darwin-arm64"].fixtures.excalidraw.comparisons["A->C"];
  assert.equal(darwinExcal.baseline.totalInstalledBytes, 100387071);
  assert.equal(darwinExcal.candidate.totalInstalledBytes, 72850895);
  assert.equal(darwinExcal.compressedProxyDeltaBytes, -11596972);
  assert.equal(report.completeDistribution.platforms["darwin-arm64"].fixtures.excalidraw.variants.A.ancillaryBytes, 732799);
  const winExcal = report.completeDistribution.platforms["win32-x64"].fixtures.excalidraw.comparisons["A->C"];
  assert.equal(winExcal.baseline.totalInstalledBytes, 109575728);
  assert.equal(winExcal.candidate.totalInstalledBytes, 79364448);
  assert.equal(winExcal.compressedProxyDeltaBytes, -13324359);

  const serialized = JSON.stringify(report);
  for (const forbidden of [matched.repoRoot, repoRoot, "/home/runner", "C:\\\\runner", "/Users/runner", "/tmp/"]) {
    assert.equal(serialized.includes(forbidden), false, `report leaked ${forbidden}`);
  }
  assert.equal(serialized.includes("runner"), false);
  assert.ok(fs.existsSync(finalCiReportPath), "the committed 87fe3c6 measured comparison must be present");
  assert.deepEqual(report, JSON.parse(fs.readFileSync(finalCiReportPath, "utf8")));
});
