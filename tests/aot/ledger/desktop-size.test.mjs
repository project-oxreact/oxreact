// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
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
  SCHEMA,
  VARIANTS,
  buildDesktopSizeReport,
} from "../../../scripts/aot/desktop-size.mjs";
import {
  currentCheckoutLockDrift,
  hasDesktopEvidence,
  matchingHistoricalLocks,
  realEvidenceDir,
} from "./desktop-locks.mjs";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
const scriptPath = path.join(repoRoot, "scripts/aot/desktop-size.mjs");
const goldenPath = path.join(repoRoot, "tests/aot/ledger/desktop-size.report.json");
const realEvidence = realEvidenceDir;

const sha = (value) => crypto.createHash("sha256").update(value).digest("hex");
const tempRoot = () => {
  return fs.mkdtempSync(path.join(os.tmpdir(), "desktop-size-"));
};
const writeJson = (file, value) => {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  fs.writeFileSync(file, `${JSON.stringify(value, null, 2)}\n`);
};

const platformInfo = {
  "linux-x64": { hostPlatform: "linux", arch: "x64", archName: "x86_64", hostOs: "linux", os: "linux", format: "elf", abi: "gnu", target: "linux-x86_64", kind: "AppImage", runtimeA: 1000, runtimeB: 400, runtimeC: 400 },
  "darwin-arm64": { hostPlatform: "darwin", arch: "arm64", archName: "aarch64", hostOs: "macos", os: "macos", format: "macho", abi: "apple", target: "darwin-aarch64", kind: "Dmg", runtimeA: 900, runtimeB: 350, runtimeC: 350 },
  "win32-x64": { hostPlatform: "win32", arch: "x64", archName: "x86_64", hostOs: "windows", os: "windows", format: "pe", abi: "msvc", target: "windows-x86_64", kind: "Nsis", runtimeA: 1100, runtimeB: 450, runtimeC: 450 },
};

function lockfileBudgets(repoDir, crlfOnWindows) {
  const files = Object.fromEntries(REQUIRED_LOCKFILES.map((name) => {
    if (name === "Cargo.lock") return [name, "version = 4\nlock-line\n"];
    if (name === "package-lock.json") return [name, "{\"lockfileVersion\":3}\n"];
    if (name === "rust-toolchain.toml") return [name, "[toolchain]\nchannel = \"1.98.1\"\n"];
    return [name, `${name} synthetic lockfile\n`];
  }));
  fs.mkdirSync(repoDir, { recursive: true });
  const raw = {};
  for (const [name, text] of Object.entries(files)) {
    fs.writeFileSync(path.join(repoDir, name), text);
    raw[name] = { lf: Buffer.from(text), crlf: Buffer.from(text.replaceAll("\n", "\r\n")) };
  }
  const forPlatform = (platformId) => Object.fromEntries(Object.entries(raw).map(([name, value]) => {
    const bytes = platformId === "win32-x64" && crlfOnWindows ? value.crlf : value.lf;
    return [name, { path: name, present: true, size: bytes.length, sha256: sha(bytes) }];
  }));
  return { raw, forPlatform };
}

function syntheticFixtures(platformId, evidence, lockfiles) {
  const info = platformInfo[platformId];
  const mac = platformId === "darwin-arm64";
  const rows = [];
  FIXTURES.forEach((name, fixtureIndex) => {
    const packA = 100 + fixtureIndex * 10;
    const packC = name === "shell" ? packA : packA + 80;
    const input = sha(`input:${platformId}:${name}`);
    for (const variant of VARIANTS) {
      const runtimeBytes = variant === "A" ? info.runtimeA : variant === "B" ? info.runtimeB : info.runtimeC;
      const packBytes = variant === "C" ? packC : packA;
      const outputBytes = mac ? runtimeBytes + packBytes : runtimeBytes + packBytes + 32;
      const wholeExecutableBytes = mac ? runtimeBytes + 64 : outputBytes;
      const executableSha256 = sha(`exe:${platformId}:${name}:${runtimeBytes}:${packBytes}:${wholeExecutableBytes}`);
      const packSha256 = variant === "C" && name !== "shell"
        ? sha(`pack:${platformId}:${name}:C:${packBytes}`)
        : sha(`pack:${platformId}:${name}:source:${packA}`);
      const binary = mac
        ? `/synthetic/${platformId}/${name}/${variant}/${name}.app/Contents/MacOS/${name}`
        : `/synthetic/${platformId}/${name}/${variant}/${name}${platformId === "win32-x64" ? ".exe" : ""}`;
      const pack = `/synthetic/${platformId}/${name}/${variant}/${name}.oxpak`;
      rows.push({
        name, variant, buildMs: 10, hooks: true, input,
        binary, pack,
        templateSha256: variant === "A" ? evidence.artifacts.reference.artifact.sha256 : evidence.artifacts.compact.artifact.sha256,
        runtimeBytes, packBytes, wholeExecutableBytes, outputBytes,
        executableSha256, packSha256,
        bundlePack: mac ? `/synthetic/${platformId}/${name}/${variant}/${name}.app/Contents/Resources/app.oxpak` : null,
        compiled: variant === "C" && name !== "shell",
      });
    }
  });
  return rows;
}

function syntheticEvidence(platformId, lockfiles) {
  const info = platformInfo[platformId];
  const compactSize = info.runtimeB;
  const referenceSize = info.runtimeA;
  const compactSha = sha(`compact:${platformId}:${compactSize}`);
  const referenceSha = sha(`reference:${platformId}:${referenceSize}`);
  return {
    schema: "oxreact-aot-release-evidence/1",
    ok: true,
    generatedAt: "2026-01-01T00:00:00.000Z",
    platform: platformId,
    host: { platform: info.hostPlatform, arch: info.arch, archName: info.archName, os: info.hostOs, release: "test" },
    source: { repository: "project-oxreact/oxreact", gitRevision: "a".repeat(40), lockfiles: lockfiles.forPlatform(platformId) },
    toolchain: {
      node: "v26.15.1",
      rustc: { command: "rustc --version", ok: true, version: "rustc 1.98.1 (test)" },
      cargo: { command: "cargo --version", ok: true, version: "cargo 1.98.1 (test)" },
    },
    build: {
      profile: "dist",
      expectedCommands: { reference: "cargo build --profile dist ref", compact: "cargo build --profile dist compact" },
    },
    artifacts: {
      compact: {
        artifact: { path: "/runner/compact", size: compactSize, sha256: compactSha },
        format: { format: info.format, arch: info.archName, bits: 64, endian: "little" },
        expectedBuildCommand: "cargo build --profile dist compact",
        formatMatchesHost: true,
        errors: [],
        descriptor: {
          ok: true,
          validation: { ok: true, errors: [] },
          descriptor: {
            schema: 1, runtime: "compact", engine: "quickjs-ng", engineBuild: "quickjs-ng/test+std",
            compilerBuild: "oxreact-bytecode/test", bytecodeFormat: 29, abi: info.abi, os: info.os,
            arch: info.archName, pointerBits: 64, jsValueBytes: 16, parser: true,
          },
        },
      },
      reference: {
        artifact: { path: "/runner/reference", size: referenceSize, sha256: referenceSha },
        format: { format: info.format, arch: info.archName, bits: 64, endian: "little" },
        expectedBuildCommand: "cargo build --profile dist ref",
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
  };
}

function syntheticInstallation(platformId, evidence) {
  const info = platformInfo[platformId];
  return {
    schema: 1,
    target: info.target,
    templateSha256: evidence.artifacts.compact.artifact.sha256,
    ephemeralOnly: true,
    developerHooks: true,
    offline: true,
    kind: info.kind,
    method: "disposable rehearsal",
    releases: [
      { version: "1.0.0", sha256: sha(`installer:${platformId}:1.0.0`), imageBytes: 5000, executableBytes: 800 },
      { version: "1.1.0", sha256: sha(`installer:${platformId}:1.1.0`), imageBytes: 5100, executableBytes: 800 },
    ],
    launches: ["1.0.0", "1.0.0", "1.1.0", "1.0.0", "1.0.0"],
    damagedUpdateRejected: true,
    storagePreserved: true,
  };
}

function createSynthetic(options = {}) {
  const root = tempRoot();
  const repoDir = path.join(root, "repo");
  const evidenceDir = path.join(root, "evidence");
  const lockfiles = lockfileBudgets(repoDir, options.crlfOnWindows !== false);
  for (const platformId of PLATFORMS) {
    const dir = path.join(evidenceDir, platformId);
    const evidence = syntheticEvidence(platformId, lockfiles);
    writeJson(path.join(dir, "evidence.json"), evidence);
    writeJson(path.join(dir, "apps", "fixtures.json"), syntheticFixtures(platformId, evidence, lockfiles));
    writeJson(path.join(dir, "installation.json"), syntheticInstallation(platformId, evidence));
    // Failed launch observations must not affect size accounting.
    writeJson(path.join(dir, "apps", "packaged.json"), [
      { name: "workbench", variant: "A", sha256: "0".repeat(64), passed: false, error: "simulated launch timeout" },
    ]);
  }
  return {
    root,
    repoDir,
    evidenceDir,
    read(platformId, relative) {
      return JSON.parse(fs.readFileSync(path.join(evidenceDir, platformId, relative), "utf8"));
    },
    write(platformId, relative, value) {
      writeJson(path.join(evidenceDir, platformId, relative), value);
    },
    mutate(platformId, relative, fn) {
      const value = this.read(platformId, relative);
      const result = fn(value);
      this.write(platformId, relative, result === undefined ? value : result);
    },
    report(extra = {}) {
      return buildDesktopSizeReport({
        evidenceDir,
        repoRoot: repoDir,
        ...extra,
      });
    },
    cleanup() {
      fs.rmSync(root, { recursive: true, force: true });
    },
  };
}

function assertFails(env, label) {
  const report = env.report();
  assert.equal(report.gate.status, "fail", `${label}: gate should fail`);
  assert.equal(report.gate.validation, "fail", `${label}: validation should fail`);
  assert.ok(report.gate.reasons.length > 0, `${label}: gate should explain the rejection`);
  return report;
}

test("real downloaded 3-platform evidence requires exact original locks and rejects drifted default locks", {
  timeout: 60_000,
}, (t) => {
  if (!hasDesktopEvidence(realEvidence, PLATFORMS)) {
    return t.skip("requires the three downloaded desktop CI reports");
  }
  const dir = tempRoot();
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const drift = currentCheckoutLockDrift(realEvidence, PLATFORMS);

  // The default validator (no explicit repo root) always uses the current
  // checkout. Agreed historical evidence must not override drifted locks.
  const defaultResult = spawnSync(process.execPath, [
    scriptPath, "--evidence-dir", realEvidence, "--out", path.join(dir, "default.json"),
  ], { cwd: repoRoot, encoding: "utf8", timeout: 30_000, maxBuffer: 32 * 1024 * 1024 });
  const defaultReport = JSON.parse(defaultResult.stdout);
  if (!drift.matches) {
    assert.notEqual(defaultResult.status, 0, "drifted checkout must reject historical evidence");
    assert.equal(defaultReport.gate.status, "fail");
    assert.equal(defaultReport.gate.validation, "fail");
    assert.equal(defaultReport.gate.provenance, "fail");
    assert.ok(defaultReport.provenance.errors.some((message) => message.includes("repository lockfile")));
    for (const name of drift.driftedLockfiles) {
      assert.ok(defaultReport.gate.reasons.some((reason) => reason.includes(name) && (
        reason.includes("do not match the repository lockfile") ||
        reason.includes("entry is missing") ||
        reason.includes("cannot read repository lockfile"))),
      `default rejection must identify drifted ${name}`);
    }
  } else {
    assert.equal(defaultResult.status, 0, defaultResult.stderr || defaultResult.stdout.slice(0, 1000));
    assert.equal(defaultReport.gate.status, "pass");
  }

  const matched = matchingHistoricalLocks(t, realEvidence, PLATFORMS);
  if (!matched.available) {
    return t.skip(matched.reason);
  }
  {
    const outPath = path.join(dir, "report.json");
    const result = spawnSync(process.execPath, [
      scriptPath, "--evidence-dir", realEvidence, "--repo-root", matched.repoRoot, "--out", outPath,
    ], { cwd: repoRoot, encoding: "utf8", timeout: 30_000, maxBuffer: 32 * 1024 * 1024 });
    assert.equal(result.status, 0, result.stderr || result.stdout.slice(0, 1000));
    const parsed = JSON.parse(result.stdout);
    assert.deepEqual(JSON.parse(fs.readFileSync(outPath, "utf8")), parsed);
    assert.equal(JSON.stringify(parsed).includes(matched.repoRoot), false, "report must not leak historical repo path");
    assert.equal(JSON.stringify(parsed).includes(dir), false, "report must not leak test temp path");
    assert.equal(parsed.schema, SCHEMA);
    assert.equal(parsed.kind, "desktop-size-report");
    assert.equal(parsed.sanitized, true);
    assert.equal(parsed.gate.status, "pass");
    assert.equal(parsed.gate.validation, "pass");
    assert.equal(parsed.gate.provenance, "pass");
    assert.equal(parsed.gate.size, "pass");
    assert.equal(parsed.gate.installerProvenance, "pass");
    assert.equal(parsed.gate.met50PctRuntimeObjective, true);
    assert.deepEqual(parsed.gate.reasons, []);
    assert.deepEqual(parsed.gate.requiredPlatforms, [...PLATFORMS]);
    assert.deepEqual(parsed.gate.requiredFixtures, [...FIXTURES]);
    assert.equal(parsed.summary.fixtureRuns, 54);
    assert.equal(parsed.summary.allFixturesSmaller, true);
    assert.equal(parsed.summary.allPlatformsValid, true);
    assert.equal(parsed.summary.sizeObjective50.met, true);

    // Provenance: same revision, exact LF/CRLF lockfile equivalence proved.
    assert.equal(parsed.provenance.ok, true);
    assert.equal(parsed.provenance.gitRevision, "edd0c21b9f992b3df9c422dd018f23543454fd4a");
    for (const lockName of REQUIRED_LOCKFILES) {
      const lock = parsed.provenance.lockfiles[lockName];
      assert.equal(lock.canonicalLineEnding, "lf");
      assert.equal(lock.platforms["linux-x64"].lineEnding, "lf");
      assert.equal(lock.platforms["darwin-arm64"].lineEnding, "lf");
      assert.equal(lock.platforms["win32-x64"].lineEnding, "crlf");
      assert.equal(lock.platforms["win32-x64"].matchesCanonical, true);
      assert.equal(lock.platforms["win32-x64"].normalization, "exact-lf-to-crlf");
    }
    assert.equal(parsed.provenance.lockfiles["Cargo.lock"].canonicalSha256,
      "c8d990fe20f0e0e1530f1cf58a6201869e47109a7f40ae6245f3e85cd7fdb7a8");
    assert.equal(parsed.provenance.lockfiles["Cargo.lock"].platforms["win32-x64"].rawSha256,
      "132af9c2f08da450bf04a77c0c55712634b8ba341d1c44b1860fcb6d530fb62e");

    // Linux single-file distribution accounting.
    const linux = parsed.platforms["linux-x64"];
    assert.equal(linux.validation.ok, true);
    assert.equal(linux.packaging, "single-file-appended");
    const linuxShell = linux.fixtures.shell.variants.A;
    assert.equal(linuxShell.distribution.embeddedPackBytes, 1088);
    assert.equal(linuxShell.distribution.splitPackBytes, 0);
    assert.equal(linuxShell.distribution.totalBytes, 90506336);
    const linuxExc = linux.fixtures.excalidraw.comparisons["A->C"];
    assert.equal(linuxExc.baseline.totalDistributionBytes, 112373296);
    assert.equal(linuxExc.candidate.totalDistributionBytes, 82231648);
    assert.equal(linuxExc.totalDistributionDeltaBytes, -30141648);
    assert.equal(linuxExc.totalDistributionReductionPct, 26.8228);
    assert.equal(linuxExc.runtimeReductionPct, 52.5942);
    assert.equal(linuxExc.wholeSmaller, true);

    // macOS split pack accounting: executable + Resources/app.oxpak separately.
    const darwin = parsed.platforms["darwin-arm64"];
    assert.equal(darwin.validation.ok, true);
    assert.equal(darwin.packaging, "macos-app-bundle-split-pack");
    const darwinExcA = darwin.fixtures.excalidraw.variants.A;
    const darwinExcC = darwin.fixtures.excalidraw.variants.C;
    assert.equal(darwinExcA.wholeExecutableBytes, 77769552);
    assert.equal(darwinExcA.packBytes, 21868048);
    assert.equal(darwinExcA.outputBytes, 77751104 + 21868048);
    assert.equal(darwinExcA.distribution.embeddedPackBytes, 0);
    assert.equal(darwinExcA.distribution.splitPackBytes, 21868048);
    assert.equal(darwinExcA.distribution.totalBytes, 99637600);
    assert.equal(darwinExcA.distribution.bundleMetadataAccounted, false);
    assert.equal(darwinExcC.distribution.splitPackBytes, 39326016);
    assert.equal(darwinExcC.distribution.totalBytes, 72084464);
    const darwinExc = darwin.fixtures.excalidraw.comparisons["A->C"];
    assert.equal(darwinExc.totalDistributionDeltaBytes, -27553136);
    assert.equal(darwinExc.runtimeReductionPct, 57.8913);
    assert.equal(darwinExc.wholeSmaller, true);
    assert.equal(darwin.fixtures.counter.variants.A.compiled, false);
    assert.equal(darwin.fixtures.counter.variants.C.compiled, true);

    // Windows distribution and installer sizes, with launch evidence kept separate.
    const win = parsed.platforms["win32-x64"];
    assert.equal(win.validation.ok, true);
    assert.equal(win.fixtures.excalidraw.comparisons["A->C"].baseline.totalDistributionBytes, 109551152);
    assert.equal(win.fixtures.excalidraw.comparisons["A->C"].candidate.totalDistributionBytes, 79294816);
    const linuxInstaller = linux.installer;
    assert.equal(linuxInstaller.kind, "AppImage");
    assert.equal(linuxInstaller.target, "linux-x86_64");
    assert.equal(linuxInstaller.matchesCompactTemplate, true);
    assert.equal(linuxInstaller.releases[0].imageBytes, 18476632);
    assert.equal(linuxInstaller.releases[0].executableBytes, 43675576);
    assert.equal(linuxInstaller.launchClaims.usedForSizeGate, false);
    assert.equal(darwin.installer.kind, "Dmg");
    assert.equal(darwin.installer.target, "darwin-aarch64");
    assert.equal(darwin.installer.releases[0].imageBytes, 16356588);
    assert.equal(darwin.installer.releases[0].executableBytes, 32758480);
    assert.equal(win.installer.kind, "Nsis");
    assert.equal(win.installer.target, "windows-x86_64");
    assert.equal(win.installer.releases[0].imageBytes, 15607913);
    assert.equal(win.installer.releases[0].executableBytes, 40738752);
    assert.deepEqual(parsed.summary.installers["linux-x64"].delta, { imageBytes: 0, executableBytes: 0 });

    // Sanitized: no runner paths or local workspace paths anywhere in the report.
    const serialized = JSON.stringify(parsed);
    for (const forbidden of ["/home/runner", "C:\\\\runner", "/Users/runner", process.env.HOME ?? "/home/runner", "/tmp/"]) {
      assert.equal(serialized.includes(forbidden), false, `report leaked ${forbidden}`);
    }
    assert.equal(serialized.includes("runner"), false);
    if (fs.existsSync(goldenPath)) {
      assert.deepEqual(parsed, JSON.parse(fs.readFileSync(goldenPath, "utf8")));
    }
  }
});

test("synthetic full 3x18 matrix validates totals, split Mac pack and CRLF provenance", () => {
  const env = createSynthetic();
  try {
    const report = env.report();
    assert.equal(report.gate.status, "pass", JSON.stringify(report.gate.reasons));
    assert.equal(report.gate.validation, "pass", JSON.stringify(report.gate.reasons));
    assert.equal(report.gate.provenance, "pass");
    assert.equal(report.gate.size, "pass");
    assert.equal(report.summary.fixtureRuns, 54);
    assert.equal(report.summary.allFixturesSmaller, true);
    assert.equal(report.summary.sizeObjective50.met, true);
    const linux = report.platforms["linux-x64"];
    const darwin = report.platforms["darwin-arm64"];
    const win = report.platforms["win32-x64"];
    assert.equal(linux.fixtures.shell.variants.A.distribution.totalBytes, 1000 + 100 + 32);
    assert.equal(darwin.fixtures.shell.variants.A.distribution.totalBytes, (900 + 64) + 100);
    assert.equal(darwin.fixtures.shell.variants.A.distribution.splitPackBytes, 100);
    assert.equal(darwin.fixtures.shell.variants.A.distribution.embeddedPackBytes, 0);
    assert.equal(win.fixtures.excalidraw.variants.C.compiled, true);
    assert.equal(report.provenance.lockfiles["Cargo.lock"].platforms["win32-x64"].lineEnding, "crlf");
    assert.equal(report.provenance.lockfiles["Cargo.lock"].platforms["linux-x64"].lineEnding, "lf");
    assert.equal(report.provenance.lockfiles["Cargo.lock"].platforms["win32-x64"].matchesCanonical, true);
    assert.deepEqual(Object.keys(report.provenance.lockfiles).sort(), [...REQUIRED_LOCKFILES].sort());
    assert.equal(report.summary.installers["darwin-arm64"].releases[0].imageBytes, 5000);
    assert.equal(report.summary.installers["darwin-arm64"].delta.imageBytes, 100);
  } finally {
    env.cleanup();
  }
});

test("synthetic lockfile drift fails default validation and passes only with exact original locks", () => {
  const env = createSynthetic();
  try {
    const original = env.report();
    assert.equal(original.gate.status, "pass", JSON.stringify(original.gate.reasons));
    const driftedLock = "Cargo.lock";
    const cargoPath = path.join(env.repoDir, driftedLock);
    const originalCargo = fs.readFileSync(cargoPath);
    fs.writeFileSync(cargoPath, Buffer.concat([originalCargo, Buffer.from("# drift\n")]));
    const drifted = env.report();
    assert.equal(drifted.gate.status, "fail");
    assert.equal(drifted.gate.validation, "fail");
    assert.equal(drifted.gate.provenance, "fail");
    assert.ok(drifted.gate.reasons.some((reason) => reason.includes(driftedLock) &&
      reason.includes("do not match the repository lockfile")));
    // Copying the exact original locks to an explicit historical repo restores
    // reproduction without treating evidence agreement as proof.
    const exactRepo = path.join(env.root, "exact-old-locks");
    fs.mkdirSync(exactRepo, { recursive: true });
    for (const name of REQUIRED_LOCKFILES) {
      const source = path.join(env.root, "repo", name);
      fs.writeFileSync(path.join(exactRepo, name), name === driftedLock
        ? originalCargo
        : fs.readFileSync(source));
    }
    const reproduced = env.report({ repoRoot: exactRepo });
    assert.equal(reproduced.gate.status, "pass", JSON.stringify(reproduced.gate.reasons));
    assert.equal(reproduced.provenance.ok, true);
    // Adding an unrelated new lockfile to the checkout must not disturb proof.
    fs.writeFileSync(path.join(exactRepo, "future-dependency.lock"), "future\n");
    assert.equal(env.report({ repoRoot: exactRepo }).gate.status, "pass");
    fs.rmSync(cargoPath, { force: true });
    const missing = env.report();
    assert.equal(missing.gate.status, "fail");
    assert.ok(missing.gate.reasons.some((reason) => reason.includes("cannot read repository lockfile")));
  } finally {
    env.cleanup();
  }
});

test("synthetic negatives reject ambiguous or mismatched claims", () => {
  const mutations = [
    ["evidence.ok false", (env) => env.mutate("linux-x64", "evidence.json", (d) => { d.ok = false; })],
    ["evidence platform mismatch", (env) => env.mutate("linux-x64", "evidence.json", (d) => { d.platform = "darwin-arm64"; })],
    ["host arch mismatch", (env) => env.mutate("darwin-arm64", "evidence.json", (d) => { d.host.archName = "x86_64"; })],
    ["missing required check", (env) => env.mutate("win32-x64", "evidence.json", (d) => { d.checks = d.checks.filter((c) => c.id !== "pack-structure"); })],
    ["descriptor engine mismatch", (env) => env.mutate("linux-x64", "evidence.json", (d) => { d.artifacts.compact.descriptor.descriptor.engine = "v8"; })],
    ["artifact format mismatch", (env) => env.mutate("win32-x64", "evidence.json", (d) => { d.artifacts.compact.format.format = "elf"; })],
    ["build profile debug", (env) => env.mutate("linux-x64", "evidence.json", (d) => { d.build.profile = "debug"; })],
    ["revision mismatch", (env) => env.mutate("win32-x64", "evidence.json", (d) => { d.source.gitRevision = "b".repeat(40); })],
    ["toolchain mismatch", (env) => env.mutate("darwin-arm64", "evidence.json", (d) => { d.toolchain.rustc.version = "rustc 9.9.9"; })],
    ["lockfile unknown digest", (env) => env.mutate("win32-x64", "evidence.json", (d) => { d.source.lockfiles["Cargo.lock"].sha256 = "f".repeat(64); })],
    ["lockfile absent", (env) => env.mutate("linux-x64", "evidence.json", (d) => { d.source.lockfiles["package-lock.json"].present = false; })],
    ["missing fixture row", (env) => env.mutate("linux-x64", "apps/fixtures.json", (rows) => rows.filter((r) => !(r.name === "counter" && r.variant === "C")))],
    ["duplicate fixture row", (env) => env.mutate("darwin-arm64", "apps/fixtures.json", (rows) => [...rows, { ...rows[0] }])],
    ["input differs between variants", (env) => env.mutate("win32-x64", "apps/fixtures.json", (rows) => {
      rows.find((r) => r.name === "counter" && r.variant === "C").input = "1".repeat(64);
    })],
    ["compiled flag wrong", (env) => env.mutate("linux-x64", "apps/fixtures.json", (rows) => {
      rows.find((r) => r.name === "counter" && r.variant === "B").compiled = true;
    })],
    ["template does not match evidence", (env) => env.mutate("darwin-arm64", "apps/fixtures.json", (rows) => {
      rows.find((r) => r.name === "counter" && r.variant === "C").templateSha256 = "2".repeat(64);
    })],
    ["runtimeBytes mismatch", (env) => env.mutate("win32-x64", "apps/fixtures.json", (rows) => {
      rows.find((r) => r.name === "counter" && r.variant === "A").runtimeBytes += 1;
    })],
    ["mac bundlePack null", (env) => env.mutate("darwin-arm64", "apps/fixtures.json", (rows) => {
      rows.find((r) => r.name === "counter" && r.variant === "A").bundlePack = null;
    })],
    ["non-mac bundlePack non-null", (env) => env.mutate("linux-x64", "apps/fixtures.json", (rows) => {
      rows.find((r) => r.name === "counter" && r.variant === "A").bundlePack = "/tmp/app.oxpak";
    })],
    ["mac output formula mismatch", (env) => env.mutate("darwin-arm64", "apps/fixtures.json", (rows) => {
      rows.find((r) => r.name === "counter" && r.variant === "A").outputBytes += 1;
    })],
    ["linux output/whole mismatch", (env) => env.mutate("linux-x64", "apps/fixtures.json", (rows) => {
      rows.find((r) => r.name === "counter" && r.variant === "A").outputBytes -= 1;
    })],
    ["whole smaller than runtime+pack", (env) => env.mutate("win32-x64", "apps/fixtures.json", (rows) => {
      const row = rows.find((r) => r.name === "counter" && r.variant === "A");
      row.wholeExecutableBytes = row.runtimeBytes + row.packBytes - 1;
      row.outputBytes = row.wholeExecutableBytes;
    })],
    ["source pack differs A/B", (env) => env.mutate("linux-x64", "apps/fixtures.json", (rows) => {
      rows.find((r) => r.name === "counter" && r.variant === "B").packSha256 = "3".repeat(64);
    })],
    ["shell B/C executable differs", (env) => env.mutate("darwin-arm64", "apps/fixtures.json", (rows) => {
      rows.find((r) => r.name === "shell" && r.variant === "C").executableSha256 = "4".repeat(64);
    })],
    ["compiled C pack not larger", (env) => env.mutate("win32-x64", "apps/fixtures.json", (rows) => {
      const row = rows.find((r) => r.name === "counter" && r.variant === "C");
      row.packBytes = 100;
      row.outputBytes = row.runtimeBytes + row.packBytes + 32;
      row.wholeExecutableBytes = row.outputBytes;
    })],
    ["installer template mismatch", (env) => env.mutate("linux-x64", "installation.json", (d) => { d.templateSha256 = "5".repeat(64); })],
    ["installer kind mismatch", (env) => env.mutate("darwin-arm64", "installation.json", (d) => { d.kind = "Nsis"; })],
    ["installer target mismatch", (env) => env.mutate("win32-x64", "installation.json", (d) => { d.target = "linux-x86_64"; })],
    ["installer duplicate release digest", (env) => env.mutate("linux-x64", "installation.json", (d) => { d.releases[1].sha256 = d.releases[0].sha256; })],
    ["installer not ephemeral", (env) => env.mutate("darwin-arm64", "installation.json", (d) => { d.ephemeralOnly = false; })],
    ["installer missing release", (env) => env.mutate("win32-x64", "installation.json", (d) => { d.releases.pop(); })],
  ];
  for (const [label, mutate] of mutations) {
    const env = createSynthetic();
    try {
      mutate(env);
      assertFails(env, label);
    } finally {
      env.cleanup();
    }
  }
});

test("installation launch failures and packaged launch failures stay out of size gates", () => {
  const env = createSynthetic();
  try {
    env.mutate("linux-x64", "installation.json", (d) => {
      d.launches = [];
      d.damagedUpdateRejected = false;
      d.storagePreserved = false;
    });
    env.mutate("win32-x64", "apps/packaged.json", (rows) => rows.map((row) => ({ ...row, passed: false, error: "timed out" })));
    const report = env.report();
    assert.equal(report.gate.status, "pass");
    assert.equal(report.platforms["linux-x64"].validation.ok, true);
    assert.ok(report.platforms["linux-x64"].validation.warnings.length >= 3);
    assert.equal(report.platforms["linux-x64"].installer.launchClaims.usedForSizeGate, false);
    assert.equal(report.platforms["linux-x64"].installer.launchClaims.damagedUpdateRejected, false);
    assert.equal(report.platforms["win32-x64"].validation.ok, true);
  } finally {
    env.cleanup();
  }
});

test("larger candidate total distribution fails only the size gate", () => {
  const env = createSynthetic();
  try {
    env.mutate("linux-x64", "apps/fixtures.json", (rows) => {
      const row = rows.find((entry) => entry.name === "excalidraw" && entry.variant === "C");
      row.packBytes = 100000;
      row.outputBytes = row.runtimeBytes + row.packBytes + 32;
      row.wholeExecutableBytes = row.outputBytes;
      row.packSha256 = sha("huge-pack");
    });
    const report = env.report();
    assert.equal(report.gate.status, "fail");
    assert.equal(report.gate.validation, "pass");
    assert.equal(report.gate.provenance, "pass");
    assert.equal(report.gate.size, "fail");
    assert.equal(report.platforms["linux-x64"].gate.status, "fail");
    assert.equal(report.platforms["darwin-arm64"].gate.status, "pass");
    assert.ok(report.gate.reasons.some((reason) => reason.includes("excalidraw") && reason.includes("not smaller")));
  } finally {
    env.cleanup();
  }
});

test("CLI rejects malformed/missing evidence and returns nonzero", () => {
  const env = createSynthetic();
  try {
    const goodOut = path.join(env.root, "good.json");
    const good = spawnSync(process.execPath, [
      scriptPath, "--evidence-dir", env.evidenceDir, "--repo-root", env.repoDir, "--out", goodOut,
    ], { cwd: repoRoot, encoding: "utf8", timeout: 30_000 });
    assert.equal(good.status, 0, good.stderr);
    assert.equal(JSON.parse(fs.readFileSync(goodOut, "utf8")).gate.status, "pass");

    fs.writeFileSync(path.join(env.evidenceDir, "linux-x64", "evidence.json"), "{bad");
    const malformed = spawnSync(process.execPath, [
      scriptPath, "--evidence-dir", env.evidenceDir, "--repo-root", env.repoDir,
    ], { cwd: repoRoot, encoding: "utf8", timeout: 30_000, maxBuffer: 32 * 1024 * 1024 });
    assert.notEqual(malformed.status, 0);
    const parsed = JSON.parse(malformed.stdout);
    assert.equal(parsed.gate.status, "fail");
    assert.equal(parsed.platforms["linux-x64"].validation.ok, false);
    assert.ok(parsed.platforms["linux-x64"].validation.errors.some((message) => message.includes("invalid JSON")));

    fs.rmSync(path.join(env.evidenceDir, "win32-x64", "installation.json"));
    const missing = spawnSync(process.execPath, [
      scriptPath, "--evidence-dir", env.evidenceDir, "--repo-root", env.repoDir,
    ], { cwd: repoRoot, encoding: "utf8", timeout: 30_000, maxBuffer: 32 * 1024 * 1024 });
    assert.notEqual(missing.status, 0);
    const missingReport = JSON.parse(missing.stdout);
    assert.equal(missingReport.gate.status, "fail");
    assert.ok(missingReport.platforms["win32-x64"].validation.errors.some((message) => message.includes("installation.json")));

    const badArg = spawnSync(process.execPath, [scriptPath, "--unknown"], { cwd: repoRoot, encoding: "utf8" });
    assert.notEqual(badArg.status, 0);
    assert.match(badArg.stderr, /desktop-size: BAD_ARGUMENT/);
  } finally {
    env.cleanup();
  }
});
