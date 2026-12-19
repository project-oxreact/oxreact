// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";

import { LedgerError, sha256Buffer } from "../../../scripts/aot/ledger-common.mjs";
import { measureArtifact, compareLedgers } from "../../../scripts/aot/ledger-lib.mjs";
import { verifyLedger } from "../../../scripts/aot/ledger-build.mjs";
import {
  assertCliError,
  assertReconciles,
  makeAppendedBinary,
  makePack,
  makePeBuffer,
  makeTempDir,
  runLedger,
} from "./helpers.mjs";

function sha256(bytes) {
  return crypto.createHash("sha256").update(bytes).digest("hex");
}

function makeBuildReport({ runtimeSha, packBytes, outputBytes, inputSha = "b".repeat(64), compilerUs = 2500 }) {
  return {
    schema: 1,
    compiler: {
      name: "oxreact-compiler",
      version: "0.6.1",
      semantics: 1,
      sourceSha256: "a".repeat(64),
    },
    inputSha256: inputSha,
    cacheKey: "c".repeat(64),
    compilerUs,
    packBytes,
    outputBytes,
    sizes: {
      webBytes: 1200,
      emittedBytes: 0,
      sections: { javascript: 900, css: 300 },
    },
    files: {
      "/index.html": { bytes: 200, sha256: "d".repeat(64) },
      "/assets/index.js": { bytes: 1000, sha256: "e".repeat(64) },
    },
    modules: [
      {
        id: "/assets/index.js",
        kind: "module",
        bytes: 1000,
        sha256: "e".repeat(64),
        location: { file: "/assets/index.js", line: 1, column: 1 },
      },
    ],
    artifactBytes: {
      "/__oxreact_aot/abc.qbc": 512,
      "/__oxreact_aot/manifest.json": 100,
    },
    selectedRuntime: {
      bytes: 1024,
      execution: "bytecode-with-source-validation",
      templateSha256: runtimeSha,
      descriptor: {
        schema: 1,
        engine: "quickjs-ng",
        arch: "x86_64",
        os: "win32",
        pointerBits: 64,
        abi: "msvc",
        parser: true,
      },
    },
    runtime: { selected: "oxreact-compact", requested: "full-compact", verified: true },
    runtimeSelection: { variant: "oxreact-compact", developerTools: true },
    passes: { precalculation: false, uiir: false },
    precalculation: { mode: "report-only", modules: {}, rewrites: 0, totals: { folds: 0 } },
    diagnostics: [{ reason: "dynamic script element" }],
    capabilities: ["dom", "javascript"],
  };
}

test("measure records build resources, module attribution, cold caches and platform", async () => {
  const dir = makeTempDir();
  try {
    const runtime = makePeBuffer();
    const pack = makePack([
      { path: "/index.html", mime: "text/html; charset=utf-8", data: Buffer.alloc(300, 0x61) },
      { path: "/assets/index.js", mime: "text/javascript; charset=utf-8", data: Buffer.alloc(700, 0x62) },
      { path: "/__oxreact_aot/abc.qbc", mime: "application/octet-stream", data: Buffer.alloc(512, 0x63) },
      { path: "/__oxreact_aot/manifest.json", mime: "application/json", data: Buffer.alloc(100, 0x64) },
    ]);
    const appended = makeAppendedBinary(runtime, pack);
    const artifactPath = path.join(dir, "counter.exe");
    fs.writeFileSync(artifactPath, appended);
    const reportPath = path.join(dir, "build-report.json");
    const runtimeSha = sha256(runtime);
    fs.writeFileSync(reportPath, JSON.stringify(makeBuildReport({
      runtimeSha,
      packBytes: pack.length,
      outputBytes: appended.length,
    })));
    const coldCache = path.join(dir, "cold-bytecode");
    fs.mkdirSync(coldCache);
    fs.writeFileSync(path.join(coldCache, "one.qbc-cache"), Buffer.alloc(64, 1));
    fs.writeFileSync(path.join(coldCache, "two.qbc-cache"), Buffer.alloc(32, 2));

    const ledger = await measureArtifact({
      artifactPath,
      buildReportPath: reportPath,
      coldCachePaths: [coldCache],
      buildMs: 123.5,
      platform: "win32-x64",
      compression: "none",
      fixture: "counter",
      variant: "C",
    });
    assert.equal(ledger.artifact.kind, "appended-binary");
    assert.equal(ledger.artifact.container.kind, "pe");
    assert.equal(ledger.artifact.container.arch, "x64");
    assert.equal(ledger.platform.id, "win32-x64");
    assert.equal(ledger.platform.source, "explicit");
    assert.equal(ledger.platform.verified, true);
    assert.equal(ledger.wholeBytes, appended.length);
    assertReconciles(ledger);

    assert.equal(ledger.buildResources.buildMs, 123.5);
    assert.equal(ledger.buildResources.totals.compilerUs, 2500);
    assert.equal(ledger.buildResources.totals.coldCacheBytes, 96);
    assert.equal(ledger.buildResources.totals.cacheBytes, 0);
    assert.equal(ledger.buildResources.totals.moduleCount, 1);
    assert.equal(ledger.buildResources.totals.moduleBytes, 1000);
    assert.equal(ledger.buildResources.totals.artifactCount, 2);
    assert.equal(ledger.buildResources.totals.bytecodeBytes, 512);
    assert.equal(ledger.buildResources.totals.manifestBytes, 100);
    assert.equal(ledger.buildResources.totals.webBytes, 1200);
    assert.equal(ledger.buildResources.totals.inputFileCount, 2);
    assert.equal(ledger.buildResources.totals.inputFileBytes, 1200);
    assert.equal(ledger.buildResources.coldCaches.length, 1);
    assert.equal(ledger.buildResources.coldCaches[0].fileCount, 2);
    assert.equal(ledger.buildResources.coldCaches[0].bytes, 96);

    assert.equal(ledger.moduleAttribution.source, "pack+build-report");
    assert.equal(ledger.moduleAttribution.totals.moduleCount, 1);
    assert.equal(ledger.moduleAttribution.totals.moduleSourceBytes, 1000);
    assert.equal(ledger.moduleAttribution.totals.bytecodeBytes, 512);
    assert.equal(ledger.moduleAttribution.totals.manifestBytes, 100);
    assert.equal(ledger.moduleAttribution.totals.packBytes, pack.length);
    assert.ok(ledger.moduleAttribution.pack.byGroup["bytecode-aot"] > 0);
    assert.equal(ledger.moduleAttribution.pack.modules.some((entry) => entry.path === "/assets/index.js"), true);

    const verification = await verifyLedger(ledger, { baseDir: dir, verifyFiles: true });
    assert.equal(verification.ok, true, verification.errors.join("; "));
    assert.equal(verification.errors.length, 0);
    assert.ok(verification.checkedFiles.some((entry) => entry.role === "artifact"));
    assert.ok(verification.checkedFiles.some((entry) => entry.role === "pack"));
    assert.ok(verification.checkedFiles.some((entry) => entry.role === "build-report"));
    assert.ok(verification.checkedFiles.some((entry) => entry.role === "cold-cache"));

    const cliMeasure = runLedger([
      "measure", "--artifact", artifactPath,
      "--platform", "win32-x64",
      "--build-report", reportPath,
      "--cold-cache", coldCache,
      "--build-ms", "123.5",
      "--no-compress", "--fixture", "counter", "--variant", "C",
    ]);
    assert.equal(cliMeasure.status, 0, cliMeasure.stderr);
    const cliLedger = JSON.parse(cliMeasure.stdout);
    assert.equal(cliLedger.platform.id, "win32-x64");
    assert.equal(cliLedger.buildResources.buildMs, 123.5);
    assert.equal(cliLedger.buildResources.totals.coldCacheBytes, 96);
    const ledgerPath = path.join(dir, "ledger.json");
    fs.writeFileSync(ledgerPath, JSON.stringify(cliLedger));
    const cliVerify = runLedger([
      "verify", "--ledger", ledgerPath,
      "--build-report", reportPath,
      "--cold-cache", coldCache,
    ]);
    assert.equal(cliVerify.status, 0, cliVerify.stderr);
    const cliVerification = JSON.parse(cliVerify.stdout);
    assert.equal(cliVerification.verification.ok, true);
    assert.equal(cliVerification.platform.id, "win32-x64");
    assertCliError(runLedger(["measure", "--artifact", artifactPath, "--no-compress", "--build-ms", "-1"]), "BAD_ARGUMENT");

    // Tampering with the artifact, pack slice, build report or cold cache fails.
    const tampered = Buffer.from(appended);
    tampered[tampered.length - 40] ^= 0xff;
    fs.writeFileSync(artifactPath, tampered);
    const badArtifact = await verifyLedger(ledger, { baseDir: dir, verifyFiles: true });
    assert.equal(badArtifact.ok, false);
    assert.ok(badArtifact.errors.some((message) => message.includes("file.pack") || message.includes("file.artifact")));

    fs.writeFileSync(artifactPath, appended);
    fs.writeFileSync(reportPath, fs.readFileSync(reportPath, "utf8").replace(runtimeSha, "f".repeat(64)));
    const badBinding = await verifyLedger(ledger, { baseDir: dir, verifyFiles: true });
    assert.equal(badBinding.ok, false);
    assert.ok(badBinding.errors.some((message) => message.includes("build-report") || message.includes("digest")));
    void LedgerError;
    void sha256Buffer;
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("platform mismatch, malformed build reports and missing caches fail closed", async () => {
  const dir = makeTempDir();
  try {
    const pe = makePeBuffer();
    const pack = makePack([{ path: "/index.html", mime: "text/html; charset=utf-8", data: Buffer.alloc(120, 0x61) }]);
    const artifactPath = path.join(dir, "app.exe");
    fs.writeFileSync(artifactPath, makeAppendedBinary(pe, pack));
    await assert.rejects(
      () => measureArtifact({ artifactPath, platform: "darwin-arm64", compression: "none" }),
      (error) => error instanceof LedgerError && error.code === "PLATFORM_MISMATCH",
    );
    await assert.rejects(
      () => measureArtifact({ artifactPath, platform: "bogus-id", compression: "none" }),
      (error) => error instanceof LedgerError && error.code === "BAD_ARGUMENT",
    );
    const badJsonLedger = path.join(dir, "bad-ledger.json");
    fs.writeFileSync(badJsonLedger, "{not json");
    assertCliError(runLedger(["verify", "--ledger", badJsonLedger]), "MALFORMED_LEDGER");
    const badReport = path.join(dir, "bad-report.json");
    fs.writeFileSync(badReport, "{not json");
    await assert.rejects(
      () => measureArtifact({ artifactPath, buildReportPath: badReport, compression: "none" }),
      (error) => error instanceof LedgerError && error.code === "MALFORMED_BUILD_REPORT",
    );
    const malformed = path.join(dir, "malformed.json");
    fs.writeFileSync(malformed, JSON.stringify({ modules: [{ id: "/a.js", bytes: -1 }] }));
    await assert.rejects(
      () => measureArtifact({ artifactPath, buildReportPath: malformed, compression: "none" }),
      (error) => error instanceof LedgerError && error.code === "MALFORMED_BUILD_REPORT",
    );
    await assert.rejects(
      () => measureArtifact({ artifactPath, coldCachePaths: [path.join(dir, "missing-cache")], compression: "none" }),
      (error) => error instanceof LedgerError && error.code === "MISSING_FILE",
    );
    const inferred = await measureArtifact({ artifactPath, compression: "none" });
    assert.equal(inferred.platform.id, "win32-x64");
    assert.equal(inferred.platform.source, "inferred");
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("compare separates moved assets, pack entry deltas and build resource deltas", () => {
  const baseline = {
    schemaVersion: 1,
    kind: "ledger",
    fixture: "excalidraw",
    label: "base",
    variant: "A",
    runtimeBytes: 10000,
    packBytes: 1000,
    appBytes: 1000,
    wholeExecutableBytes: 11064,
    installedBundleBytes: 11064,
    wholeBytes: 11064,
    helperBytes: 0,
    compressedBytes: 6000,
    compressedByMethod: { "gzip-9": 6000 },
    artifact: { path: "a", kind: "appended-binary" },
    distribution: {
      runtimeBytes: 10000, packBytes: 1000, components: [
        { component: "runtimeBytes", bytes: 10000 },
        { component: "prePackPaddingBytes", bytes: 32 },
        { component: "packBytes", bytes: 1000 },
        { component: "trailerBytes", bytes: 32 },
      ],
    },
    pack: {
      packBytes: 1000,
      entriesTotalBytes: 900,
      metadataBytes: 100,
      entryCount: 2,
      byGroup: { javascript: 900, fonts: 0, "pack-metadata": 0 },
      entries: [
        { path: "/assets/app.js", group: "javascript", mime: "text/javascript", bytes: 900, offset: 100 },
        { path: "/fonts/a.woff2", group: "fonts", mime: "font/woff2", bytes: 0, offset: 0 },
      ],
    },
    buildResources: {
      report: { path: "a-report.json", sha256: "1".repeat(64), compilerUs: 2000, inputSha256: "x".repeat(64), selectedRuntime: null },
      buildMs: 100,
      compilerPeakMemoryBytes: 50,
      caches: [],
      coldCaches: [],
      totals: { buildTimeMs: 100, compilerUs: 2000, peakMemoryBytes: 50, cacheBytes: 0, coldCacheBytes: 0, artifactBytes: 200, moduleBytes: 900, bytecodeBytes: 0 },
    },
    attribution: { totalBytes: 10000, categories: { v8: 8000, icu: 2000, unknown: 0 } },
    warnings: [],
  };
  const candidate = {
    ...baseline,
    label: "cand",
    variant: "C",
    runtimeBytes: 4000,
    packBytes: 2500,
    appBytes: 2500,
    wholeExecutableBytes: 6564,
    installedBundleBytes: 6564,
    wholeBytes: 6564,
    compressedBytes: 4200,
    compressedByMethod: { "gzip-9": 4200 },
    distribution: {
      runtimeBytes: 4000, packBytes: 2500, components: [
        { component: "runtimeBytes", bytes: 4000 },
        { component: "prePackPaddingBytes", bytes: 32 },
        { component: "packBytes", bytes: 2500 },
        { component: "trailerBytes", bytes: 32 },
      ],
    },
    pack: {
      packBytes: 2500,
      entriesTotalBytes: 2400,
      metadataBytes: 100,
      entryCount: 4,
      byGroup: { javascript: 900, "bytecode-aot": 1500, fonts: 0, "pack-metadata": 0 },
      entries: [
        { path: "/assets/app.js", group: "javascript", mime: "text/javascript", bytes: 900, offset: 100 },
        { path: "/__oxreact_aot/a.qbc", group: "bytecode-aot", mime: "application/octet-stream", bytes: 1400, offset: 1000 },
        { path: "/__oxreact_aot/manifest.json", group: "bytecode-aot", mime: "application/json", bytes: 100, offset: 2400 },
        { path: "/fonts/a.woff2", group: "fonts", mime: "font/woff2", bytes: 0, offset: 0 },
      ],
    },
    buildResources: {
      report: { path: "c-report.json", sha256: "2".repeat(64), compilerUs: 5000, inputSha256: "y".repeat(64), selectedRuntime: null },
      buildMs: 180,
      compilerPeakMemoryBytes: 70,
      caches: [],
      coldCaches: [{ path: "cache", bytes: 1600, fileCount: 3, digest: "z" }],
      totals: { buildTimeMs: 180, compilerUs: 5000, peakMemoryBytes: 70, cacheBytes: 0, coldCacheBytes: 1600, artifactBytes: 1500, moduleBytes: 900, bytecodeBytes: 1400 },
    },
    attribution: { totalBytes: 4000, categories: { v8: 0, icu: 500, unknown: 3500 } },
  };
  const delta = compareLedgers(baseline, candidate);
  assert.equal(delta.delta.wholeDeltaBytes, -4500);
  assert.equal(delta.delta.runtimeDeltaBytes, -6000);
  assert.equal(delta.delta.movedBytesDetected, false);
  assert.equal(delta.delta.met50PctRuntimeObjective, true);
  assert.equal(delta.delta.movedAssets.runtimeSavedBytes, 6000);
  assert.equal(delta.delta.movedAssets.packDeltaBytes, 1500);
  assert.equal(delta.delta.movedAssets.nonRuntimeDeltaBytes, 1500);
  assert.equal(delta.delta.movedAssets.movedAssetBytes, 1500);
  assert.equal(delta.delta.movedAssets.movedAssetsDetected, true);
  assert.equal(delta.delta.movedAssets.packGroupDeltas["bytecode-aot"].deltaBytes, 1500);
  assert.equal(delta.delta.movedAssets.packEntries.added.length, 2);
  assert.equal(delta.delta.movedAssets.packEntries.addedBytes, 1500);
  assert.equal(delta.delta.movedAssets.compressed.reductionPct, 30);
  assert.equal(delta.delta.distribution.runtimeBytes.deltaBytes, -6000);
  assert.equal(delta.delta.distribution.packBytes.deltaBytes, 1500);
  assert.equal(delta.buildResources.delta.compilerUs.baseline, 2000);
  assert.equal(delta.buildResources.delta.compilerUs.candidate, 5000);
  assert.equal(delta.buildResources.delta.coldCacheBytes.candidate, 1600);
  assert.equal(delta.buildResources.errors.some((message) => message.includes("inputSha256")), true);
  assert.equal(delta.delta.categories.v8.reductionPct, 100);
});
