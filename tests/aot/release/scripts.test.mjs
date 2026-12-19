// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";

import { collectEvidence } from "../../../scripts/aot/release-evidence.mjs";
import { createFixtures, resolveBuiltApp } from "../../../scripts/aot/release-fixtures.mjs";
import { runRollback } from "../../../scripts/aot/release-rollback.mjs";
import { runSmoke } from "../../../scripts/aot/release-smoke.mjs";
import {
  readPack,
  sha256File,
  validateDescriptor,
} from "../../../scripts/aot/release-lib.mjs";
import {
  descriptorForHost,
  fakeCliScript,
  fakeCompactScript,
  fakeReferenceScript,
  repoRoot,
  sha256,
  tempDir,
  writeFixturesReport,
  writePack,
  writeTinyElf,
} from "./helpers.mjs";

function makeSmokeInputs(t, options = {}) {
  const dir = tempDir(t);
  const fixtures = writeFixturesReport(dir);
  const compact = fakeCompactScript(t, dir, "oxreact-compact.mjs", options.compactVariant ?? "normal");
  const reference = fakeReferenceScript(t, dir);
  return { dir, fixtures, compact, reference };
}

test("release-fixtures creates dom, counter-source and counter-bytecode packs via the CLI", async (t) => {
  const dir = tempDir(t);
  const cli = fakeCliScript(t, dir);
  const compact = fakeCompactScript(t, dir);
  const counterDist = path.join(dir, "counter-dist");
  fs.mkdirSync(counterDist, { recursive: true });
  fs.writeFileSync(path.join(counterDist, "index.html"), "<!DOCTYPE html><div id='root'></div>");
  const outDir = path.join(dir, "fixtures");
  const reportPath = path.join(outDir, "fixtures.json");
  const report = await createFixtures({
    cli,
    outDir,
    compact,
    counterDir: dir,
    counterDist,
    timeoutMs: 15_000,
    reportPath,
  });
  assert.equal(report.ok, true);
  assert.equal(report.errors.length, 0);
  assert.equal(report.packs.previous.versionText, "rollback-v1");
  assert.equal(report.packs.next.versionText, "rollback-v2");
  assert.equal(report.packs.counterBytecode.hasBytecodeManifest, true);
  assert.ok(report.packs.counterBytecode.bytecodeModuleCount >= 1);
  for (const key of ["previous", "next", "counterSource", "counterBytecode"]) {
    assert.ok(fs.existsSync(report.packs[key].path), `${key} pack exists`);
    assert.ok(readPack(report.packs[key].path).length >= 3);
    assert.equal(report.packs[key].sha256, sha256File(report.packs[key].path));
  }
  const written = JSON.parse(fs.readFileSync(reportPath, "utf8"));
  assert.equal(written.schema, "oxreact-aot-release-fixtures/1");
  assert.equal(written.ok, true);

  const missingReport = path.join(dir, "missing", "fixtures.json");
  await assert.rejects(
    createFixtures({
      cli,
      outDir: path.join(dir, "missing-out"),
      compact,
      counterDir: dir,
      counterDist: path.join(dir, "does-not-exist"),
      timeoutMs: 15_000,
      reportPath: missingReport,
    }),
    /counter app build output not found/,
  );
  assert.equal(JSON.parse(fs.readFileSync(missingReport, "utf8")).ok, false);
});

test("release-fixtures resolves Linux files, Windows .exe and split macOS .app bundles", (t) => {
  const dir = tempDir(t);
  const linuxOut = path.join(dir, "counter-linux");
  fs.writeFileSync(linuxOut, "binary");
  assert.equal(resolveBuiltApp(linuxOut).kind, "file");
  assert.equal(resolveBuiltApp(linuxOut).executable, path.resolve(linuxOut));

  const windowsOut = path.join(dir, "counter-windows");
  fs.writeFileSync(`${windowsOut}.exe`, "pe");
  const windows = resolveBuiltApp(windowsOut);
  assert.equal(windows.kind, "file");
  assert.equal(windows.path, path.resolve(`${windowsOut}.exe`));
  assert.equal(windows.executable, path.resolve(`${windowsOut}.exe`));

  const macOut = path.join(dir, "counter-mac");
  const bundle = `${macOut}.app`;
  fs.mkdirSync(path.join(bundle, "Contents", "MacOS"), { recursive: true });
  fs.mkdirSync(path.join(bundle, "Contents", "Resources"), { recursive: true });
  fs.writeFileSync(path.join(bundle, "Contents", "Info.plist"), "<plist/>");
  const executable = path.join(bundle, "Contents", "MacOS", "counter-mac");
  fs.writeFileSync(executable, "macho");
  const pack = path.join(bundle, "Contents", "Resources", "app.oxpak");
  fs.writeFileSync(pack, "pack");
  const mac = resolveBuiltApp(macOut);
  assert.equal(mac.kind, "bundle");
  assert.equal(mac.path, path.resolve(bundle));
  assert.equal(mac.executable, path.resolve(executable));
  assert.equal(mac.pack, path.resolve(pack));
  fs.rmSync(pack);
  assert.throws(() => resolveBuiltApp(macOut), /split Contents\/Resources\/app\.oxpak/);
  assert.throws(() => resolveBuiltApp(path.join(dir, "missing")), /compact build output not found/);
});

test("release-fixtures handles a CLI that emits a split macOS .app bundle instead of a file", async (t) => {
  if (process.platform === "win32") {
    t.skip("fake CLI script uses a POSIX shebang");
    return;
  }
  const dir = tempDir(t);
  const cli = fakeCliScript(t, dir, { macBundle: true });
  const compact = fakeCompactScript(t, dir);
  const counterDist = path.join(dir, "counter-dist");
  fs.mkdirSync(counterDist, { recursive: true });
  fs.writeFileSync(path.join(counterDist, "index.html"), "<!DOCTYPE html><div id='root'></div>");
  const outDir = path.join(dir, "fixtures");
  const report = await createFixtures({
    cli,
    outDir,
    compact,
    counterDir: dir,
    counterDist,
    timeoutMs: 15_000,
    reportPath: path.join(outDir, "fixtures.json"),
  });
  assert.equal(report.ok, true, report.errors.join("; "));
  assert.equal(report.counterBuild.kind, "bundle");
  assert.ok(report.counterBuild.artifactPath.endsWith("counter-compact-bin.app"));
  assert.ok(report.counterBuild.executablePath.endsWith(path.join("Contents", "MacOS", "counter-compact-bin")));
  assert.ok(report.counterBuild.packPath.endsWith(path.join("Contents", "Resources", "app.oxpak")));
  assert.equal(report.counterBuild.binary.kind, "bundle");
  assert.equal(report.counterBuild.binary.entries, 3);
  assert.equal(report.counterBuild.pack.sha256, report.packs.counterBytecode.sha256);
  assert.equal(fs.existsSync(path.join(outDir, "counter-compact-bin")), false, "no bare file is expected for a macOS bundle build");
});

test("release-evidence collects descriptors, digests and provenance for paired binaries", async (t) => {
  if (process.platform !== "linux" || process.arch !== "x64") {
    t.skip("tiny ELF executables are generated only on linux-x64");
    return;
  }
  const dir = tempDir(t);
  const compact = writeTinyElf(path.join(dir, "compact"), `${JSON.stringify(descriptorForHost())}\n`);
  const reference = writeTinyElf(path.join(dir, "reference"), "oxreact-runtime test-version\n");
  const pack = path.join(dir, "v1.oxpak");
  writePack(pack, "<!DOCTYPE html><main>fixture</main>");
  const out = path.join(dir, "evidence.json");
  const report = await collectEvidence({
    compact,
    reference,
    pack,
    out,
    platform: "linux-x64",
    timeoutMs: 15_000,
  });
  assert.equal(report.ok, true, report.errors.join("; "));
  assert.equal(report.platform, "linux-x64");
  assert.equal(report.schema, "oxreact-aot-release-evidence/1");
  assert.equal(report.artifacts.compact.format.format, "elf");
  assert.equal(report.artifacts.compact.formatMatchesHost, true);
  assert.equal(report.artifacts.reference.formatMatchesHost, true);
  assert.notEqual(report.artifacts.compact.artifact.sha256, report.artifacts.reference.artifact.sha256);
  assert.equal(report.artifacts.compact.descriptor.ok, true);
  assert.equal(validateDescriptor(report.artifacts.compact.descriptor.descriptor, { expectedArch: "x86_64", expectedOs: "linux" }).ok, true);
  assert.equal(report.pack.hasDocument, true);
  assert.equal(report.pack.errors.length, 0);
  assert.ok(report.source.gitRevision);
  assert.equal(report.source.lockfiles["Cargo.lock"].present, true);
  assert.equal(JSON.parse(fs.readFileSync(out, "utf8")).ok, true);

  const samePathReport = await collectEvidence({
    compact,
    reference: compact,
    out: path.join(dir, "same.json"),
    platform: "linux-x64",
    timeoutMs: 15_000,
  });
  assert.equal(samePathReport.ok, false);
  assert.match(samePathReport.errors.join("; "), /same path|identical SHA-256/);

  const badPlatform = await collectEvidence({
    compact,
    reference,
    out: path.join(dir, "platform.json"),
    platform: "darwin-arm64",
    timeoutMs: 15_000,
  });
  assert.equal(badPlatform.ok, false);
  assert.match(badPlatform.errors.join("; "), /does not match host/);
});

test("release-smoke passes positives and negatives against real fixture packs", async (t) => {
  if (process.platform === "win32") {
    t.skip("executable fixture scripts rely on POSIX shebangs");
    return;
  }
  const { dir, fixtures, compact, reference } = makeSmokeInputs(t);
  const out = path.join(dir, "smoke.json");
  const report = await runSmoke({
    compact,
    reference,
    out,
    fixtures,
    timeoutMs: 15_000,
    gpuAdapter: "software",
  });
  assert.equal(report.ok, true, report.cases.filter((c) => c.status !== "pass").map((c) => `${c.id}: ${c.detail}`).join("; "));
  assert.equal(report.complete, true);
  assert.equal(report.summary.failed, 0);
  assert.equal(report.summary.skipped, 0);
  assert.equal(report.screenshots.dimensionsMatch, true);
  const ids = new Set(report.cases.map((entry) => entry.id));
  for (const id of [
    "descriptor", "source-pack-eval", "bytecode-pack-eval",
    "reference-screenshot", "compact-bytecode-screenshot",
    "negative-missing-pack", "negative-truncated-pack", "negative-wrong-magic",
    "negative-corrupt-header", "negative-truncated-tail", "negative-bytecode-truncated",
    "negative-invalid-viewport", "negative-descriptor-exclusive",
    "negative-unknown-option", "negative-appended-corrupt",
  ]) {
    assert.ok(ids.has(id), `missing smoke case ${id}`);
  }
  const bytecode = report.cases.find((entry) => entry.id === "bytecode-pack-eval");
  assert.equal(bytecode.observed.bytecodeManifest, true);
  assert.equal(bytecode.observed.afterClicks.count, "2");
  assert.equal(JSON.parse(fs.readFileSync(out, "utf8")).complete, true);
});

test("release-smoke marks --no-gpu runs incomplete and reports failures truthfully", async (t) => {
  if (process.platform === "win32") {
    t.skip("executable fixture scripts rely on POSIX shebangs");
    return;
  }
  const { dir, fixtures, compact, reference } = makeSmokeInputs(t);
  const noGpu = await runSmoke({
    compact,
    reference,
    out: path.join(dir, "nogpu.json"),
    fixtures,
    timeoutMs: 15_000,
    noGpu: true,
  });
  assert.equal(noGpu.ok, true);
  assert.equal(noGpu.complete, false);
  assert.equal(noGpu.summary.skipped, 2);
  assert.equal(noGpu.cases.find((entry) => entry.id === "reference-screenshot").status, "skipped");
  assert.equal(noGpu.options.noGpu, true);

  const failing = makeSmokeInputs(t, { compactVariant: "fail-smoke" });
  const failed = await runSmoke({
    compact: failing.compact,
    reference: failing.reference,
    out: path.join(failing.dir, "failed.json"),
    fixtures: failing.fixtures,
    timeoutMs: 15_000,
    noGpu: true,
  });
  assert.equal(failed.ok, false);
  assert.equal(failed.complete, false);
  assert.ok(failed.summary.failed > 0);
  assert.equal(failed.cases.find((entry) => entry.id === "source-pack-eval").status, "fail");
});

test("release-rollback restores byte-identical fixtures and signs with an ephemeral key", async (t) => {
  if (process.platform === "win32") {
    t.skip("executable fixture scripts rely on POSIX shebangs");
    return;
  }
  const { dir, fixtures, compact, reference } = makeSmokeInputs(t);
  const cli = fakeCliScript(t, dir);
  const reportPath = writeFixturesReport(path.join(dir, "second"));
  const beforeV1 = sha256File(JSON.parse(fs.readFileSync(reportPath, "utf8")).packs.previous.path);
  const beforeV2 = sha256File(JSON.parse(fs.readFileSync(reportPath, "utf8")).packs.next.path);
  const out = path.join(dir, "rollback.json");
  const report = await runRollback({
    out,
    compact,
    reference,
    fixtures: reportPath,
    cli,
    timeoutMs: 15_000,
  });
  assert.equal(report.ok, true, report.cases.filter((entry) => entry.status !== "pass").map((entry) => `${entry.id}: ${entry.detail}`).join("; "));
  assert.equal(report.complete, true);
  assert.equal(report.schema, "oxreact-aot-release-rollback/1");
  assert.equal(report.cleanup.workDirRemoved, true);
  assert.equal(report.artifacts.compact.passed, true);
  assert.equal(report.artifacts.compact.restoredMatchesPrevious, true);
  assert.equal(report.artifacts.compact.noStaleStaging, true);
  assert.equal(report.artifacts.compact.restoredDigest, report.artifacts.compact.initialDigest);
  assert.equal(report.artifacts.reference.passed, true);
  assert.equal(report.artifacts.reference.restoredMatchesPrevious, true);
  assert.equal(report.signedFixture.status, "pass");
  assert.equal(report.signedFixture.observed.ephemeralKeyRemoved, true);
  assert.equal(report.signedFixture.observed.signatureVerified, true);
  assert.equal(report.signedFixture.observed.artifactSha256, beforeV1);
  assert.equal(report.signedFixture.observed.target, `${process.platform === "darwin" ? "darwin" : process.platform === "win32" ? "windows" : process.platform}-${process.arch === "arm64" ? "aarch64" : "x86_64"}`);
  for (const key of ["artifact", "manifest", "signature", "wrongKey", "wrongApp", "wrongVersion", "wrongTarget"]) {
    assert.equal(report.signedFixture.observed.tamperChecks[key], true, `tamper check ${key}`);
  }
  assert.equal(report.signedFixture.observed.signedInstall.runtime, "compact");
  assert.equal(report.signedFixture.observed.signedInstall.restoredMatchesInitial, true);
  assert.equal(report.signedFixture.observed.signedInstall.tamperRejectedBeforeInstall, true);
  assert.equal(report.signedFixture.observed.signedInstall.noStaleStaging, true);
  const signingIds = report.cases.filter((entry) => entry.id.startsWith("signing:")).map((entry) => entry.id);
  for (const id of [
    "signing:ephemeral-signed-release", "signing:tamper-artifact-rejected",
    "signing:tamper-manifest-rejected", "signing:tamper-signature-rejected",
    "signing:wrong-key-rejected", "signing:wrong-app-rejected",
    "signing:wrong-version-rejected", "signing:wrong-target-rejected",
    "signing:signed-install-update-rollback", "signing:ephemeral-key-removed",
  ]) {
    assert.ok(signingIds.includes(id), `missing signing case ${id}`);
    assert.equal(report.cases.find((entry) => entry.id === id).status, "pass", id);
  }
  assert.equal(sha256File(JSON.parse(fs.readFileSync(reportPath, "utf8")).packs.previous.path), beforeV1);
  assert.equal(sha256File(JSON.parse(fs.readFileSync(reportPath, "utf8")).packs.next.path), beforeV2);
  assert.equal(JSON.parse(fs.readFileSync(out, "utf8")).complete, true);

  const failing = makeSmokeInputs(t, { compactVariant: "fail-smoke" });
  const failed = await runRollback({
    out: path.join(failing.dir, "failed.json"),
    compact: failing.compact,
    reference: failing.reference,
    fixtures: failing.fixtures,
    cli: fakeCliScript(t, failing.dir),
    timeoutMs: 15_000,
  });
  assert.equal(failed.ok, false);
  assert.equal(failed.complete, false);
  assert.equal(failed.artifacts.compact.passed, false);
  assert.ok(failed.cases.some((entry) => entry.status === "fail"));
});
