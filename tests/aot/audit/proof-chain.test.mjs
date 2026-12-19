// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";

import {
  AuditInputError,
  parseCargoMetadata,
  parseRuntimeTrace,
} from "../../../scripts/aot/audit-parse.mjs";
import { runAudit } from "../../../scripts/aot/audit.mjs";
import {
  makeCleanCandidate,
  makeTempDir,
  writeMetadata,
  writeTrace,
} from "./fixtures.mjs";

function temp(t, prefix) {
  const dir = makeTempDir(prefix);
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

function audit(candidate, overrides = {}) {
  return runAudit({
    milestone: "M8",
    packageName: "oxreact-compact",
    binary: candidate.binary,
    metadata: candidate.metadata,
    map: candidate.map,
    trace: candidate.trace,
    ...overrides,
  });
}

function mutateJson(filePath, mutate) {
  const data = JSON.parse(fs.readFileSync(filePath, "utf8"));
  mutate(data);
  fs.writeFileSync(filePath, `${JSON.stringify(data, null, 2)}\n`);
}

function expectThrowCode(fn, code) {
  assert.throws(fn, (error) => error instanceof AuditInputError && error.code === code);
}

test("PE/Windows and Mach-O/macOS evidence bundles pass with matching platform traces", (t) => {
  for (const format of ["pe", "macho"]) {
    const dir = temp(t, `oxreact-proof-${format}-`);
    const candidate = makeCleanCandidate(dir, { format });
    const report = audit(candidate);
    assert.equal(report.verdict, "pass", `${format}: ${JSON.stringify(report.violations)} ${JSON.stringify(report.errors)}`);
    assert.equal(report.evidence.binary.format, format);
    assert.equal(report.evidence.runtimeTrace.platform, format === "pe" ? "windows" : "macos");
    assert.equal(report.evidence.runtimeTrace.collector.name, format === "pe" ? "loads-windows" : "loads-macos");
    assert.equal(report.evidence.runtimeTrace.helperCount, 1);
    assert.equal(report.summary.featureClosureVerified, true);
  }
});

test("cross-target platform, architecture and triple mismatches fail closed", (t) => {
  const dir = temp(t);
  const candidate = makeCleanCandidate(dir);
  assert.equal(audit(candidate).verdict, "pass");

  const wrongPlatform = path.join(dir, "trace-windows-on-elf.json");
  writeTrace(wrongPlatform, {
    platform: "windows",
    processes: [
      {
        pid: 100,
        ppid: 0,
        exe: candidate.binary,
        state: "exited",
        loadedComplete: true,
        loaded: [{ path: candidate.lib, kind: "library" }],
      },
    ],
  });
  const platformReport = audit(candidate, { trace: wrongPlatform });
  assert.equal(platformReport.verdict, "fail");
  assert.ok(platformReport.violations.some((item) => item.kind === "trace-platform-mismatch"));

  const pe = makeCleanCandidate(path.join(dir, "pe-case"), { format: "pe" });
  const wrongLinuxTrace = path.join(dir, "trace-linux-on-pe.json");
  writeTrace(wrongLinuxTrace, {
    platform: "linux",
    processes: [
      {
        pid: 100,
        ppid: 0,
        exe: pe.binary,
        state: "exited",
        loadedComplete: true,
        loaded: [{ path: pe.lib, kind: "library" }],
      },
    ],
  });
  const peReport = audit(pe, { trace: wrongLinuxTrace });
  assert.equal(peReport.verdict, "fail");
  assert.ok(peReport.violations.some((item) => item.kind === "trace-platform-mismatch"));

  const wrongArch = path.join(dir, "trace-arm64.json");
  writeTrace(wrongArch, {
    platform: "linux",
    hostArch: "aarch64",
    processes: [
      {
        pid: 100,
        ppid: 0,
        exe: candidate.binary,
        state: "exited",
        loadedComplete: true,
        loaded: [{ path: candidate.lib, kind: "library" }],
      },
    ],
  });
  const archReport = audit(candidate, { trace: wrongArch });
  assert.equal(archReport.verdict, "fail");
  assert.ok(archReport.violations.some((item) => item.kind === "trace-architecture-mismatch"));

  const matchingTarget = audit(candidate, { target: "x86_64-unknown-linux-gnu" });
  assert.equal(matchingTarget.verdict, "pass", JSON.stringify(matchingTarget.violations));
  const badArchTarget = audit(candidate, { target: "aarch64-unknown-linux-gnu" });
  assert.equal(badArchTarget.verdict, "fail");
  assert.ok(badArchTarget.violations.some((item) => item.kind === "target-architecture-mismatch"));
  const badOsTarget = audit(candidate, { target: "x86_64-pc-windows-msvc" });
  assert.equal(badOsTarget.verdict, "fail");
  assert.ok(badOsTarget.violations.some((item) => item.kind === "target-format-mismatch"));
  assert.ok(badOsTarget.violations.some((item) => item.kind === "target-platform-mismatch"));
  const unknownTarget = audit(candidate, { target: "not-a-rust-target" });
  assert.equal(unknownTarget.verdict, "fail");
  assert.ok(unknownTarget.violations.some((item) => item.kind === "unrecognized-target"));

  const traceTarget = path.join(dir, "trace-target.json");
  writeTrace(traceTarget, {
    platform: "linux",
    target: "x86_64-pc-windows-msvc",
    processes: [
      {
        pid: 100,
        ppid: 0,
        exe: candidate.binary,
        state: "exited",
        loadedComplete: true,
        loaded: [{ path: candidate.lib, kind: "library" }],
      },
    ],
  });
  const traceTargetReport = audit(candidate, { trace: traceTarget });
  assert.equal(traceTargetReport.verdict, "fail");
  assert.ok(traceTargetReport.violations.some((item) => item.kind === "target-format-mismatch"));
  const targetMismatch = audit(candidate, { trace: traceTarget, target: "x86_64-unknown-linux-gnu" });
  assert.equal(targetMismatch.verdict, "fail");
  assert.ok(targetMismatch.violations.some((item) => item.kind === "target-trace-mismatch"));

  const badTraceTarget = path.join(dir, "trace-bad-target.json");
  writeTrace(badTraceTarget, {
    platform: "linux",
    target: "bogus",
    processes: [
      {
        pid: 100,
        ppid: 0,
        exe: candidate.binary,
        state: "exited",
        loadedComplete: true,
        loaded: [{ path: candidate.lib, kind: "library" }],
      },
    ],
  });
  const badTraceTargetReport = audit(candidate, { trace: badTraceTarget });
  assert.equal(badTraceTargetReport.verdict, "fail");
  assert.ok(badTraceTargetReport.violations.some((item) => item.kind === "unrecognized-trace-target"));
});

test("unverifiable or mutated traces are rejected instead of passing on assertions", (t) => {
  const dir = temp(t);
  const candidate = makeCleanCandidate(dir);

  const missingCollector = path.join(dir, "no-collector.json");
  writeTrace(missingCollector, {
    collector: null,
    processes: [{ pid: 100, ppid: 0, exe: candidate.binary, state: "exited", loadedComplete: true, loaded: [] }],
  });
  expectThrowCode(() => parseRuntimeTrace(missingCollector), "unverifiable-trace");

  const wrongMechanism = path.join(dir, "wrong-mechanism.json");
  writeTrace(wrongMechanism, {
    processes: [{ pid: 100, ppid: 0, exe: candidate.binary, state: "exited", loadedComplete: true, loaded: [] }],
  });
  mutateJson(wrongMechanism, (data) => { data.collector.mechanism = "manual"; });
  expectThrowCode(() => parseRuntimeTrace(wrongMechanism), "unverifiable-trace");

  const wrongPlatform = path.join(dir, "wrong-platform.json");
  writeTrace(wrongPlatform, {
    processes: [{ pid: 100, ppid: 0, exe: candidate.binary, state: "exited", loadedComplete: true, loaded: [] }],
  });
  mutateJson(wrongPlatform, (data) => { data.collector.hostPlatform = "windows"; });
  expectThrowCode(() => parseRuntimeTrace(wrongPlatform), "unverifiable-trace");

  const missingProcessDigest = path.join(dir, "no-process-digest.json");
  writeTrace(missingProcessDigest, {
    processes: [{ pid: 100, ppid: 0, exe: candidate.binary, state: "exited", loadedComplete: true, loaded: [] }],
  });
  mutateJson(missingProcessDigest, (data) => { delete data.processes[0].sha256; });
  expectThrowCode(() => parseRuntimeTrace(missingProcessDigest), "unverifiable-trace");

  const missingLoadedDigest = path.join(dir, "no-loaded-digest.json");
  writeTrace(missingLoadedDigest, {
    processes: [{
      pid: 100,
      ppid: 0,
      exe: candidate.binary,
      state: "exited",
      loadedComplete: true,
      loaded: [{ path: candidate.lib, kind: "library" }],
    }],
  });
  mutateJson(missingLoadedDigest, (data) => { delete data.processes[0].loaded[0].sha256; });
  expectThrowCode(() => parseRuntimeTrace(missingLoadedDigest), "unverifiable-trace");

  const running = path.join(dir, "running.json");
  writeTrace(running, {
    processes: [{ pid: 100, ppid: 0, exe: candidate.binary, state: "exited", loadedComplete: true, loaded: [] }],
  });
  mutateJson(running, (data) => { data.processes[0].state = "running"; });
  expectThrowCode(() => parseRuntimeTrace(running), "unverifiable-trace");

  const timedOut = path.join(dir, "timed-out.json");
  writeTrace(timedOut, {
    processes: [{ pid: 100, ppid: 0, exe: candidate.binary, state: "exited", loadedComplete: true, loaded: [] }],
  });
  mutateJson(timedOut, (data) => { data.collector.timedOut = true; });
  expectThrowCode(() => parseRuntimeTrace(timedOut), "unverifiable-trace");

  const missingExit = path.join(dir, "missing-exit.json");
  writeTrace(missingExit, {
    processes: [{ pid: 100, ppid: 0, exe: candidate.binary, state: "exited", loadedComplete: true, loaded: [] }],
  });
  mutateJson(missingExit, (data) => { delete data.processes[0].exitCode; });
  expectThrowCode(() => parseRuntimeTrace(missingExit), "unverifiable-trace");

  // Plausible provenance but inconsistent identity/exit/digest data fails audit.
  const commandMismatch = path.join(dir, "command-mismatch.json");
  writeTrace(commandMismatch, {
    processes: [{ pid: 100, ppid: 0, exe: candidate.binary, state: "exited", loadedComplete: true, loaded: [] }],
  });
  mutateJson(commandMismatch, (data) => { data.collector.command[0] = path.join(dir, "other-binary"); });
  const commandReport = audit(candidate, { trace: commandMismatch });
  assert.equal(commandReport.verdict, "fail");
  assert.ok(commandReport.violations.some((item) => item.kind === "trace-command-mismatch"));

  const exitMismatch = path.join(dir, "exit-mismatch.json");
  writeTrace(exitMismatch, {
    processes: [{ pid: 100, ppid: 0, exe: candidate.binary, state: "exited", loadedComplete: true, loaded: [] }],
  });
  mutateJson(exitMismatch, (data) => {
    data.collector.exitCode = 2;
    data.processes[0].exitCode = 2;
  });
  const exitReport = audit(candidate, { trace: exitMismatch });
  assert.equal(exitReport.verdict, "fail");
  assert.ok(exitReport.violations.some((item) => item.kind === "trace-root-exit-nonzero"));
  assert.ok(exitReport.violations.some((item) => item.kind === "trace-exit-nonzero"));

  const collectorExitMismatch = path.join(dir, "collector-exit-mismatch.json");
  writeTrace(collectorExitMismatch, {
    processes: [{ pid: 100, ppid: 0, exe: candidate.binary, state: "exited", loadedComplete: true, loaded: [] }],
  });
  mutateJson(collectorExitMismatch, (data) => { data.collector.exitCode = 1; });
  const collectorExitReport = audit(candidate, { trace: collectorExitMismatch });
  assert.equal(collectorExitReport.verdict, "fail");
  assert.ok(collectorExitReport.violations.some((item) => item.kind === "trace-exit-mismatch"));

  const badDigest = path.join(dir, "bad-module-digest.json");
  writeTrace(badDigest, {
    processes: [{
      pid: 100,
      ppid: 0,
      exe: candidate.binary,
      state: "exited",
      loadedComplete: true,
      loaded: [{ path: candidate.lib, kind: "library" }],
    }],
  });
  mutateJson(badDigest, (data) => { data.processes[0].loaded[0].sha256 = "0".repeat(64); });
  const digestReport = audit(candidate, { trace: badDigest });
  assert.equal(digestReport.verdict, "fail");
  assert.ok(digestReport.violations.some((item) => item.kind === "trace-module-digest-mismatch"));

  const badProcessDigest = path.join(dir, "bad-process-digest.json");
  writeTrace(badProcessDigest, {
    processes: [{ pid: 100, ppid: 0, exe: candidate.binary, state: "exited", loadedComplete: true, loaded: [] }],
  });
  mutateJson(badProcessDigest, (data) => { data.processes[0].sha256 = "0".repeat(64); });
  const processDigestReport = audit(candidate, { trace: badProcessDigest });
  assert.equal(processDigestReport.verdict, "fail");
  assert.ok(processDigestReport.violations.some((item) => item.kind === "trace-digest-mismatch"));
  assert.ok(processDigestReport.violations.some((item) => item.kind === "trace-process-digest-mismatch"));
});

test("production feature closure verifies --no-default-features, explicit features and optional dependency edges", (t) => {
  const dir = temp(t);
  const features = { default: ["developer-tools"], "developer-tools": ["dep:rustix"] };
  const optionalRustix = [{ name: "rustix", optional: true, rename: null, target: 'cfg(target_os = "linux")' }];

  const full = makeCleanCandidate(path.join(dir, "full"));
  writeMetadata(full.metadata, {
    root: "oxreact-compact",
    rootDeps: [{ name: "rustix" }],
    rootFeatures: features,
    rootActiveFeatures: ["default", "developer-tools"],
    rootDependencies: optionalRustix,
    packages: [{ name: "rustix", version: "1.1.6", deps: [] }],
  });
  const fullGraph = parseCargoMetadata(full.metadata, "oxreact-compact");
  assert.equal(fullGraph.featureClosure.verified, true);
  assert.equal(fullGraph.featureClosure.defaultActive, true);
  assert.deepEqual(fullGraph.featureClosure.activatedOptionalDependencies, ["rustix"]);
  const fullReport = audit(full);
  assert.equal(fullReport.verdict, "pass", JSON.stringify(fullReport.violations));
  const claimedNoDefault = audit(full, { noDefaultFeatures: true });
  assert.equal(claimedNoDefault.verdict, "fail");
  assert.equal(claimedNoDefault.evidence.rustGraph.status, "fail");
  assert.ok(claimedNoDefault.violations.some((item) => item.kind === "feature-closure" && item.details?.code === "default-feature-active"));
  assert.equal(claimedNoDefault.summary.featureClosureVerified, false);
  const forbidden = audit(full, { forbidFeatures: ["developer-tools"] });
  assert.equal(forbidden.verdict, "fail");
  assert.ok(forbidden.violations.some((item) => item.details?.code === "forbidden-feature-active"));
  const requested = audit(full, { features: ["developer-tools"] });
  assert.equal(requested.verdict, "pass", JSON.stringify(requested.violations));

  const minimal = makeCleanCandidate(path.join(dir, "minimal"));
  writeMetadata(minimal.metadata, {
    root: "oxreact-compact",
    rootDeps: [],
    rootFeatures: features,
    rootActiveFeatures: [],
    rootDependencies: optionalRustix,
    packages: [],
  });
  const minimalReport = audit(minimal, { noDefaultFeatures: true });
  assert.equal(minimalReport.verdict, "pass", JSON.stringify(minimalReport.violations));
  assert.equal(minimalReport.evidence.rustGraph.featureClosure.activeFeatures.length, 0);
  const missingFeature = audit(minimal, { noDefaultFeatures: true, features: ["developer-tools"] });
  assert.equal(missingFeature.verdict, "fail");
  assert.ok(missingFeature.violations.some((item) => item.details?.code === "requested-feature-inactive"));
  const unknownFeature = audit(minimal, { noDefaultFeatures: true, features: ["unknown-feature"] });
  assert.equal(unknownFeature.verdict, "fail");
  assert.ok(unknownFeature.violations.some((item) => item.details?.code === "unknown-feature"));

  const explicit = makeCleanCandidate(path.join(dir, "explicit"));
  writeMetadata(explicit.metadata, {
    root: "oxreact-compact",
    rootDeps: [{ name: "rustix" }],
    rootFeatures: features,
    rootActiveFeatures: ["developer-tools"],
    rootDependencies: optionalRustix,
    packages: [{ name: "rustix", version: "1.1.6", deps: [] }],
  });
  const explicitReport = audit(explicit, { noDefaultFeatures: true, features: ["developer-tools"] });
  assert.equal(explicitReport.verdict, "pass", JSON.stringify(explicitReport.violations));

  const optionalWithoutFeature = makeCleanCandidate(path.join(dir, "optional-without-feature"));
  writeMetadata(optionalWithoutFeature.metadata, {
    root: "oxreact-compact",
    rootDeps: [{ name: "rustix" }],
    rootFeatures: features,
    rootActiveFeatures: [],
    rootDependencies: optionalRustix,
    packages: [{ name: "rustix", version: "1.1.6", deps: [] }],
  });
  const mismatch = audit(optionalWithoutFeature, { noDefaultFeatures: true });
  assert.equal(mismatch.verdict, "fail");
  assert.ok(mismatch.violations.some((item) => item.details?.code === "optional-dependency-without-feature"));

  const optionalMissing = makeCleanCandidate(path.join(dir, "optional-missing"));
  writeMetadata(optionalMissing.metadata, {
    root: "oxreact-compact",
    rootDeps: [],
    rootFeatures: features,
    rootActiveFeatures: ["default", "developer-tools"],
    rootDependencies: optionalRustix,
    packages: [],
  });
  const missingOptional = audit(optionalMissing);
  assert.equal(missingOptional.verdict, "fail");
  assert.ok(missingOptional.violations.some((item) => item.details?.code === "optional-dependency-missing"));
});
