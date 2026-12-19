// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";

import { measureArtifact } from "../../../scripts/aot/ledger-lib.mjs";
import {
  makeAppendedBinary,
  makeElfBuffer,
  makeMachOBuffer,
  makePack,
  makePeBuffer,
  makeTempDir,
  repoRoot,
  runLedger,
} from "./helpers.mjs";

function writeJson(file, value) {
  fs.writeFileSync(file, JSON.stringify(value, null, 2));
  return file;
}

function makePackWithSize(size) {
  return makePack([
    { path: "/index.html", mime: "text/html; charset=utf-8", data: Buffer.alloc(size, 0x61) },
    { path: "/assets/app.js", mime: "text/javascript; charset=utf-8", data: Buffer.alloc(Math.max(16, Math.floor(size / 4)), 0x62) },
  ]);
}

function makePlatformArtifact(dir, platform, packBuffer) {
  if (platform === "linux-x64") {
    const file = path.join(dir, "app");
    fs.writeFileSync(file, makeAppendedBinary(makeElfBuffer(), packBuffer));
    return file;
  }
  if (platform === "win32-x64") {
    const file = path.join(dir, "app.exe");
    fs.writeFileSync(file, makeAppendedBinary(makePeBuffer(), packBuffer));
    return file;
  }
  if (platform === "darwin-arm64") {
    const app = path.join(dir, "App.app");
    fs.mkdirSync(path.join(app, "Contents", "MacOS"), { recursive: true });
    fs.writeFileSync(path.join(app, "Contents", "Info.plist"), Buffer.alloc(73, 0x70));
    fs.writeFileSync(path.join(app, "Contents", "MacOS", "demo"),
      makeAppendedBinary(makeMachOBuffer(), packBuffer));
    return app;
  }
  throw new Error(`unsupported simulation platform ${platform}`);
}

const sizes = { counter: [700, 220], "virtual-list": [800, 240], excalidraw: [900, 260] };
const platforms = ["linux-x64", "darwin-arm64", "win32-x64"];
const fixtures = ["counter", "virtual-list", "excalidraw"];

async function buildSimulatedLedgers(root) {
  const ledgers = {};
  const prefixes = { A: "16072f84ceb2c7f54d10a80d6e8d12feb2fbfa45a70a5685be921d96b30f688f", C: "f4c9d5d0578e7958f945664910607d019c082eeb96a182f0eee64ae43a2e80f7" };
  for (const platform of platforms) {
    ledgers[platform] = {};
    for (const fixture of fixtures) {
      ledgers[platform][fixture] = {};
      const [baseSize, candSize] = sizes[fixture];
      for (const [variant, packSize] of [["A", baseSize], ["C", candSize]]) {
        const dir = path.join(root, platform, fixture, variant);
        fs.mkdirSync(dir, { recursive: true });
        const artifactPath = makePlatformArtifact(dir, platform, makePackWithSize(packSize));
        const ledger = await measureArtifact({
          artifactPath,
          label: `${fixture}-${variant}`,
          variant,
          fixture,
          compression: "none",
          fixturePrefix: prefixes[variant],
        });
        const ledgerPath = path.join(dir, "ledger.json");
        writeJson(ledgerPath, ledger);
        ledgers[platform][fixture][variant] = { path: ledgerPath, dir, artifactPath };
      }
    }
  }
  return ledgers;
}

function makeManifest(root, ledgers, options = {}) {
  const manifest = {
    schemaVersion: 1,
    label: options.label ?? "platform simulation",
    requiredPlatforms: options.requiredPlatforms ?? platforms,
    requiredFixtures: options.requiredFixtures ?? fixtures,
    candidateVariant: options.candidateVariant ?? "C",
    baselineVariant: options.baselineVariant ?? "A",
    platforms: {},
  };
  const selectedPlatforms = options.includePlatforms ?? platforms;
  for (const platform of selectedPlatforms) {
    const fixturesEntry = {};
    for (const fixture of fixtures) {
      if (options.omitFixture?.[platform] === fixture) continue;
      const pair = ledgers[platform]?.[fixture];
      if (!pair) continue;
      const candidatePair = options.candidateOverride?.[platform]?.[fixture] ?? pair;
      fixturesEntry[fixture] = {
        baseline: { ledger: pair.A.path },
        candidate: { ledger: candidatePair.C.path },
      };
    }
    manifest.platforms[platform] = { fixtures: fixturesEntry };
  }
  const manifestPath = path.join(root, `${options.name ?? "manifest"}.json`);
  writeJson(manifestPath, manifest);
  return manifestPath;
}

test("aggregate passes only when all required platforms/fixtures are verified and smaller", async () => {
  const dir = makeTempDir("ledger-aggregate-");
  try {
    const ledgers = await buildSimulatedLedgers(dir);
    const manifestPath = makeManifest(dir, ledgers);
    const result = runLedger(["aggregate", "--manifest", manifestPath], { timeout: 90_000 });
    assert.equal(result.status, 0, result.stderr);
    const parsed = JSON.parse(result.stdout);
    assert.equal(parsed.kind, "ledger-aggregate");
    assert.equal(parsed.requiredPlatforms.length, 3);
    assert.equal(parsed.gate.status, "pass");
    assert.equal(parsed.gate.promotionAllowed, true);
    assert.equal(parsed.gate.verification, true);
    assert.equal(parsed.gate.allPlatformsComplete, true);
    assert.equal(parsed.gate.wholeSmaller, true);
    assert.equal(parsed.gate.met50PctRuntimeObjective, false, "unchanged simulated runtime does not meet the 50% objective");
    assert.equal(parsed.gate.reasons.length, 0);
    assert.equal(parsed.gate.missingEvidence.length, 0);
    assert.deepEqual(parsed.missingPlatforms, []);
    assert.equal(parsed.requiredFixtureChecks.length, 9);
    for (const check of parsed.requiredFixtureChecks) {
      assert.equal(check.status, "complete");
      assert.equal(check.verified, true);
      assert.equal(check.wholeSmaller, true);
      assert.ok(check.wholeDeltaBytes < 0);
      assert.ok(check.runtimeReductionPct >= 0);
    }
    for (const platform of platforms) {
      const entry = parsed.platforms[platform];
      assert.equal(entry.status, "pass");
      assert.equal(entry.gate.status, "pass");
      assert.equal(entry.gate.verification, true);
      assert.equal(entry.fixtures.counter.verification.ok, true);
      assert.equal(entry.fixtures.counter.baseline.platform.id, platform);
      assert.equal(entry.fixtures.counter.candidate.platform.id, platform);
      assert.equal(entry.fixtures.excalidraw.baseline.attribution, null);
      assert.equal(entry.fixtures.excalidraw.baseline.moduleAttribution.source, "pack");
      assert.ok(entry.fixtures.excalidraw.candidate.moduleAttribution.pack.byGroup.javascript > 0);
      assert.equal(entry.fixtures.excalidraw.candidate.verification.artifactVerification, true);
      assert.equal(entry.ledgerView.platform, platform);
    }
    assert.equal(parsed.platforms["darwin-arm64"].fixtures.excalidraw.candidate.artifact.kind, "bundle");
    assert.equal(parsed.platforms["win32-x64"].fixtures.counter.candidate.artifact.containerKind, "pe");
    assert.equal(parsed.platforms["linux-x64"].fixtures.counter.candidate.artifact.containerKind, "elf");

    // Each platform's ledgerView is directly consumable by the benchmark size gate.
    const { evaluateSizeComparison } = await import("../../../scripts/aot/benchmark-gates.mjs");
    const size = evaluateSizeComparison({
      baseline: { variant: "A" },
      candidate: { variant: "C" },
      ledgers: [parsed.platforms["linux-x64"].ledgerView],
      requireThreeFixtures: true,
    });
    assert.equal(size.status, "pass");
    assert.deepEqual(size.missingFixtures, []);
    assert.equal(size.allThreeFixturesSmaller, true);
    assert.deepEqual(Object.keys(size.fixtures).sort(), ["counter", "excalidraw", "virtual-list"]);
    assert.equal(size.bindingErrors.length, 0);

    // Missing platform evidence blocks promotion (never passes by omission).
    const missingPlatform = makeManifest(dir, ledgers, {
      name: "missing-platform", includePlatforms: ["linux-x64", "win32-x64"],
    });
    const missingPlatformResult = JSON.parse(runLedger(["aggregate", "--manifest", missingPlatform]).stdout);
    assert.equal(missingPlatformResult.gate.status, "blocked");
    assert.equal(missingPlatformResult.gate.promotionAllowed, false);
    assert.deepEqual(missingPlatformResult.missingPlatforms, ["darwin-arm64"]);
    assert.ok(missingPlatformResult.gate.missingEvidence.some((message) => message.includes("darwin-arm64")));

    // Missing required fixture blocks the platform and the overall gate.
    const missingFixture = makeManifest(dir, ledgers, {
      name: "missing-fixture", omitFixture: { "win32-x64": "virtual-list" },
    });
    const missingFixtureResult = JSON.parse(runLedger(["aggregate", "--manifest", missingFixture]).stdout);
    assert.equal(missingFixtureResult.gate.status, "blocked");
    assert.equal(missingFixtureResult.platforms["win32-x64"].gate.status, "blocked");
    assert.equal(missingFixtureResult.gate.promotionAllowed, false);

    // Wrong candidate variant label is a fail, not silently accepted.
    const wrongVariant = makeManifest(dir, ledgers, { name: "wrong-variant", candidateVariant: "B" });
    const wrongVariantResult = JSON.parse(runLedger(["aggregate", "--manifest", wrongVariant]).stdout);
    assert.equal(wrongVariantResult.gate.status, "fail");
    assert.equal(wrongVariantResult.gate.promotionAllowed, false);
    assert.ok(wrongVariantResult.gate.reasons.some((message) => message.includes("candidate variant")));

    // A larger candidate complete distribution fails the gate on every affected platform.
    const largerDir = path.join(dir, "larger");
    fs.mkdirSync(largerDir, { recursive: true });
    const largerArtifact = makePlatformArtifact(largerDir, "linux-x64", makePackWithSize(5000));
    const largerLedger = await measureArtifact({
      artifactPath: largerArtifact, variant: "C", fixture: "counter", compression: "none",
    });
    const largerLedgerPath = path.join(largerDir, "ledger.json");
    writeJson(largerLedgerPath, largerLedger);
    const largerLedgerPair = { A: ledgers["linux-x64"].counter.A, C: { path: largerLedgerPath, dir: largerDir, artifactPath: largerArtifact } };
    const largerManifest = makeManifest(dir, {
      ...ledgers,
      "linux-x64": { ...ledgers["linux-x64"], counter: largerLedgerPair },
    }, { name: "larger" });
    const largerResult = JSON.parse(runLedger(["aggregate", "--manifest", largerManifest]).stdout);
    assert.equal(largerResult.gate.status, "fail");
    assert.equal(largerResult.platforms["linux-x64"].gate.status, "fail");
    assert.ok(largerResult.platforms["linux-x64"].gate.reasons.some((message) => message.includes("not smaller")));
    assert.equal(largerResult.platforms["darwin-arm64"].gate.status, "pass");

    // Tampering with a real artifact file fails verification and the gate.
    const victim = ledgers["win32-x64"].excalidraw.C.artifactPath;
    const original = fs.readFileSync(victim);
    const tampered = Buffer.from(original);
    tampered[tampered.length - 60] ^= 0xff;
    fs.writeFileSync(victim, tampered);
    const tamperedResult = JSON.parse(runLedger(["aggregate", "--manifest", manifestPath]).stdout);
    assert.equal(tamperedResult.gate.status, "fail");
    assert.equal(tamperedResult.platforms["win32-x64"].fixtures.excalidraw.status, "invalid");
    assert.equal(tamperedResult.platforms["win32-x64"].fixtures.excalidraw.verification.ok, false);
    assert.ok(tamperedResult.gate.reasons.some((message) => message.includes("verification") || message.includes("digest")));
    fs.writeFileSync(victim, original);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("real AETfH8 ledgers aggregate with maps, build reports and cold caches", {
  timeout: 180_000,
}, async () => {
  const comparison = path.join(repoRoot, "target/aot/comparison-AETfH8");
  const ledgerDir = path.join(comparison, "ledger");
  const v8Map = path.join(repoRoot, "target/aot/v8.map");
  const compactMap = path.join(repoRoot, "target/aot/finish/catalog/full.map");
  const required = [
    ledgerDir, v8Map, compactMap,
    path.join(comparison, "fixtures.json"),
    ...["counter", "virtual-list", "excalidraw"].flatMap((fixture) => [
      path.join(comparison, `ledger/${fixture}-A.json`),
      path.join(comparison, `ledger/${fixture}-C.json`),
      path.join(comparison, fixture, "A/build-report.json"),
      path.join(comparison, fixture, "C/build-report.json"),
      path.join(comparison, fixture, "C/bytecode"),
      path.join(comparison, fixture, "A", fixture),
      path.join(comparison, fixture, "C", fixture),
    ]),
  ];
  const available = required.every((file) => fs.existsSync(file));
  if (!available) {
    // In a clean checkout without prepared comparison fixtures there is
    // nothing real to verify; keep the test visible rather than faking data.
    return;
  }
  const dir = makeTempDir("ledger-real-");
  try {
    const records = JSON.parse(fs.readFileSync(path.join(comparison, "fixtures.json"), "utf8"));
    const recordsBy = new Map(records.map((entry) => [`${entry.name}/${entry.variant}`, entry]));
    const manifest = {
      schemaVersion: 1,
      label: "real AETfH8 Linux",
      requiredPlatforms: ["linux-x64", "darwin-arm64", "win32-x64"],
      requiredFixtures: ["counter", "virtual-list", "excalidraw"],
      baselineVariant: "A",
      candidateVariant: "C",
      platforms: { "linux-x64": { fixtures: {} } },
    };
    for (const fixture of ["counter", "virtual-list", "excalidraw"]) {
      const spec = {};
      for (const [side, variant] of [["baseline", "A"], ["candidate", "C"]]) {
        const record = recordsBy.get(`${fixture}/${variant}`);
        const entry = {
          ledger: path.join(comparison, `ledger/${fixture}-${variant}.json`),
          buildReport: path.join(comparison, fixture, variant, "build-report.json"),
          map: variant === "A" ? v8Map : compactMap,
          buildMs: record.buildMs,
        };
        if (variant === "C") entry.coldCache = path.join(comparison, fixture, variant, "bytecode");
        spec[side] = entry;
      }
      manifest.platforms["linux-x64"].fixtures[fixture] = spec;
    }
    const manifestPath = path.join(dir, "manifest.json");
    writeJson(manifestPath, manifest);
    const result = runLedger(["aggregate", "--manifest", manifestPath], { timeout: 150_000 });
    assert.equal(result.status, 0, result.stderr);
    const parsed = JSON.parse(result.stdout);
    assert.equal(parsed.kind, "ledger-aggregate");
    assert.equal(parsed.gate.status, "blocked", "other platforms are still missing");
    assert.equal(parsed.gate.promotionAllowed, false);
    assert.deepEqual(parsed.gate.missingPlatforms ?? parsed.missingPlatforms, ["darwin-arm64", "win32-x64"]);
    assert.equal(parsed.gate.reasons.length, 0);

    const linux = parsed.platforms["linux-x64"];
    assert.equal(linux.status, "pass");
    assert.equal(linux.gate.status, "pass");
    assert.equal(linux.gate.verification, true);
    assert.equal(linux.gate.wholeSmaller, true);
    assert.equal(linux.gate.runtimeReductionPct, 54.712514);
    assert.equal(linux.gate.wholeDeltaBytes, -32005328);
    assert.equal(linux.gate.wholeReductionPct, 28.506195);
    assert.equal(linux.gate.met50PctRuntimeObjective, true);

    const counter = linux.fixtures.counter;
    assert.equal(counter.status, "complete");
    assert.equal(counter.errors.length, 0);
    assert.equal(counter.verification.ok, true);
    assert.equal(counter.delta.delta.wholeDeltaBytes, -48886024);
    assert.equal(counter.delta.delta.runtimeReductionPct, 54.712514);
    assert.equal(counter.delta.delta.met50PctRuntimeObjective, true);
    assert.equal(counter.delta.buildResources.delta.compilerUs.baseline, 11724);
    assert.equal(counter.delta.buildResources.delta.compilerUs.candidate, 21401);
    assert.equal(counter.coldCaches.baselineBytes, 0);
    assert.equal(counter.coldCaches.candidateBytes, 576073);
    assert.equal(counter.coldCaches.candidate[0].fileCount, 1);
    assert.equal(counter.baseline.attribution.categories.v8, 28895155);
    assert.equal(counter.baseline.attribution.categories.icu, 13278996);
    assert.equal(counter.candidate.attribution.categories.v8, 0);
    assert.equal(counter.candidate.attribution.categories.icu, 128627);
    assert.equal(counter.baseline.moduleAttribution.source, "pack+build-report");
    assert.equal(counter.moduleAttribution.candidate.totals.moduleCount, 1);
    assert.equal(counter.moduleAttribution.candidate.totals.moduleSourceBytes, 187555);
    assert.equal(counter.delta.buildResources.delta.webBytes.baseline, 189511);
    assert.equal(counter.delta.buildResources.delta.webBytes.candidate, 189511);

    const virtualList = linux.fixtures["virtual-list"];
    assert.equal(virtualList.status, "complete");
    assert.equal(virtualList.delta.delta.wholeDeltaBytes, -48841280);
    assert.equal(virtualList.gate.met50PctRuntimeObjective, true);
    assert.equal(virtualList.baseline.attribution.totalBytes,
      virtualList.baseline.runtimeBytes, "map attribution reconciles with runtime");
    assert.equal(virtualList.candidate.attribution.categories.v8, 0);

    const excalidraw = linux.fixtures.excalidraw;
    assert.equal(excalidraw.status, "complete");
    assert.equal(excalidraw.delta.delta.wholeDeltaBytes, -32005328);
    assert.equal(excalidraw.delta.delta.runtimeReductionPct, 54.712514);
    assert.equal(excalidraw.delta.delta.wholeReductionPct, 28.506195);
    assert.equal(excalidraw.delta.delta.met50PctRuntimeObjective, true);
    assert.equal(excalidraw.delta.delta.movedAssets.packDeltaBytes, 17457968);
    assert.equal(excalidraw.delta.delta.movedAssets.nonRuntimeDeltaBytes, 17456584);
    assert.equal(excalidraw.delta.delta.movedAssets.movedAssetBytes, 17456584);
    assert.equal(excalidraw.delta.delta.movedAssets.packGroupDeltas["bytecode-aot"].deltaBytes, 17439369);
    assert.equal(excalidraw.delta.delta.movedAssets.packGroupDeltas.fonts, undefined);
    assert.equal(excalidraw.delta.delta.compression["gzip-9"].baseline, 52262591);
    assert.equal(excalidraw.delta.delta.compression["gzip-9"].candidate, 39058106);
    assert.equal(excalidraw.delta.buildResources.delta.compilerUs.baseline, 253906);
    assert.equal(excalidraw.delta.buildResources.delta.compilerUs.candidate, 557272);
    assert.equal(excalidraw.coldCaches.candidateBytes, 17396165);
    assert.equal(excalidraw.coldCaches.candidate[0].fileCount, 123);
    assert.equal(excalidraw.moduleAttribution.candidate.totals.moduleCount, 125);
    assert.equal(excalidraw.moduleAttribution.candidate.totals.moduleSourceBytes, 7998647);
    assert.equal(excalidraw.moduleAttribution.candidate.totals.inputFileCount, 500);
    assert.equal(excalidraw.moduleAttribution.candidate.totals.inputFileBytes, 44170327);
    assert.ok(excalidraw.moduleAttribution.delta.packGroups["bytecode-aot"].deltaBytes > 17000000);
    assert.equal(excalidraw.baseline.attribution.categories.v8, 28895155);
    assert.equal(excalidraw.candidate.attribution.categories.icu, 128627);
    assert.equal(excalidraw.verification.baseline.ok, true);
    assert.equal(excalidraw.verification.candidate.ok, true);
    assert.equal(excalidraw.verification.baseline.checkedFiles.some((entry) => entry.role === "build-report"), true);
    assert.equal(excalidraw.verification.candidate.checkedFiles.some((entry) => entry.role === "cold-cache"), true);
    assert.equal(excalidraw.baseline.verification.artifactVerification, true);
    assert.equal(excalidraw.candidate.verification.platformOk, true);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
