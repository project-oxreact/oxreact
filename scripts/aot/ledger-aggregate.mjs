// SPDX-License-Identifier: MIT
// Verified cross-platform aggregate size summary across the required fixtures.
// Every input ledger is re-reconciled and its real files/digests are checked
// before it can contribute to a passing gate.

import fs from "node:fs";
import path from "node:path";

import {
  LedgerError,
  SCHEMA_VERSION,
  cwdRelative,
  reductionPercent,
  relativeDelta,
  round,
} from "./ledger-common.mjs";
import {
  DEFAULT_PLATFORMS,
  REQUIRED_FIXTURES,
  compareBuildEvidence,
  inferPlatform,
  parsePlatformId,
  platformMatchesLedger,
  probeExecutableContainer,
  summarizeBuildResources,
  verifyLedger,
} from "./ledger-build.mjs";
import {
  compareLedgers,
  enrichLoadedLedger,
  measureArtifact,
  resolveFixtureSpec,
} from "./ledger-lib.mjs";

function readJson(filePath, what) {
  let text;
  try {
    text = fs.readFileSync(filePath, "utf8");
  } catch (error) {
    throw new LedgerError("MISSING_FILE", `cannot read ${what} ${filePath}: ${error.message}`, { path: filePath });
  }
  try {
    return JSON.parse(text);
  } catch (error) {
    throw new LedgerError("MALFORMED_MANIFEST", `${what} is not valid JSON: ${error.message}`, { path: filePath });
  }
}

function validateLedgerShape(ledger, what) {
  if (!ledger || typeof ledger !== "object" || Array.isArray(ledger) ||
      ledger.kind !== "ledger" || ledger.schemaVersion !== SCHEMA_VERSION) {
    throw new LedgerError("MALFORMED_LEDGER", `${what} is not a schemaVersion 1 size ledger`);
  }
  return ledger;
}

function compactAttribution(attribution) {
  if (!attribution) return null;
  return {
    totalBytes: attribution.totalBytes,
    categories: attribution.categories,
    mapVirtualBytes: attribution.mapVirtualBytes ?? null,
    nonFileMapBytes: attribution.nonFileMapBytes ?? null,
    containerKind: attribution.containerKind ?? null,
    owners: (attribution.owners ?? []).slice(0, 25),
    ownerCount: (attribution.owners ?? []).length,
    unknownReasons: attribution.diagnostics?.unknown?.reasons ?? null,
  };
}

function sideSummary(ledger, verification, platformCheck, buildResources) {
  return {
    label: ledger.label ?? null,
    variant: ledger.variant ?? null,
    fixture: ledger.fixture ?? null,
    platform: ledger.platform ?? null,
    artifact: {
      path: ledger.artifact?.path ?? null,
      kind: ledger.artifact?.kind ?? null,
      bytes: ledger.artifact?.bytes ?? null,
      sha256: ledger.artifact?.sha256 ?? null,
      containerKind: ledger.artifact?.container?.kind ?? null,
      runtime: ledger.artifact?.runtime ? {
        path: ledger.artifact.runtime.path,
        bytes: ledger.artifact.runtime.bytes,
        sha256: ledger.artifact.runtime.sha256,
        source: ledger.artifact.runtime.source,
      } : null,
      pack: ledger.artifact?.pack ? {
        path: ledger.artifact.pack.path,
        bytes: ledger.artifact.pack.bytes,
        sha256: ledger.artifact.pack.sha256,
        container: ledger.artifact.pack.container,
      } : null,
    },
    runtimeBytes: ledger.runtimeBytes,
    packBytes: ledger.packBytes,
    appBytes: ledger.appBytes,
    wholeExecutableBytes: ledger.wholeExecutableBytes,
    installedBundleBytes: ledger.installedBundleBytes,
    wholeBytes: ledger.wholeBytes,
    helperBytes: ledger.helperBytes ?? 0,
    compressedBytes: ledger.compressedBytes ?? null,
    compressedByMethod: ledger.compressedByMethod ?? {},
    distribution: ledger.distribution,
    pack: ledger.pack ? {
      formatVersion: ledger.pack.formatVersion,
      entryCount: ledger.pack.entryCount,
      entriesTotalBytes: ledger.pack.entriesTotalBytes,
      metadataBytes: ledger.pack.metadataBytes,
      byGroup: ledger.pack.byGroup,
      byMime: ledger.pack.byMime,
      entries: ledger.pack.entries,
    } : null,
    attribution: compactAttribution(ledger.attribution),
    buildResources: summarizeBuildResources(buildResources),
    caches: {
      caches: buildResources?.caches ?? [],
      coldCaches: buildResources?.coldCaches ?? [],
    },
    moduleAttribution: ledger.moduleAttribution ?? null,
    verification: {
      ok: Boolean(verification.ok && platformCheck.ok),
      artifactVerification: verification.ok,
      platformOk: platformCheck.ok,
      platformExpected: platformCheck.expected?.id ?? null,
      platformInferred: platformCheck.inferred ?? null,
      platformErrors: platformCheck.errors ?? [],
      errors: [...(platformCheck.errors ?? []), ...(verification.errors ?? [])],
      missingFiles: verification.missingFiles ?? [],
      checkedFiles: verification.checkedFiles ?? [],
    },
  };
}

async function loadAggregateSide(spec, { baseDir, fixtureName, side, platformId, manifestPlatform }) {
  if (spec === null || spec === undefined) {
    return { error: `fixture ${fixtureName} is missing ${side}` };
  }
  const resolved = resolveFixtureSpec(spec, baseDir, fixtureName, side);
  try {
    if (resolved.kind === "ledgerPath") {
      const raw = readJson(resolved.path, `${fixtureName} ${side} ledger`);
      const ledger = validateLedgerShape(raw, `${fixtureName} ${side} ledger`);
      const enriched = await enrichLoadedLedger(ledger, resolved.spec ?? {}, baseDir, { platform: platformId });
      // enrichLoadedLedger validated platform consistency; preserve supplemental
      // only when the ledger itself did not already carry build resources.
      return {
        ledger,
        supplemental: enriched.supplemental,
        ledgerDir: path.dirname(resolved.path),
        source: resolved.path,
      };
    }
    const options = {
      ...resolved.options,
      platform: resolved.options.platform ?? manifestPlatform ?? platformId,
      compression: resolved.options.compression ?? "gzip-9",
      timeoutMs: resolved.options.timeoutMs ?? 180_000,
    };
    const ledger = await measureArtifact(options);
    if (!ledger.fixture) ledger.fixture = fixtureName;
    return { ledger, supplemental: null, ledgerDir: baseDir, source: ledger.artifact?.path ?? null };
  } catch (error) {
    if (error instanceof LedgerError) return { error: `${error.code}: ${error.message}` };
    return { error: error?.message ?? String(error) };
  }
}

function makeFixtureGate(entry) {
  const delta = entry?.delta?.delta ?? null;
  if (!entry || !delta) return null;
  return {
    wholeSmaller: delta.wholeSmaller === true,
    wholeDeltaBytes: delta.wholeDeltaBytes,
    wholeReductionPct: delta.wholeReductionPct,
    runtimeReductionPct: delta.runtimeReductionPct,
    met50PctRuntimeObjective: delta.met50PctRuntimeObjective,
    movedBytesDetected: delta.movedBytesDetected,
    movedAssets: {
      movedAssetBytes: delta.movedAssets?.movedAssetBytes ?? 0,
      nonRuntimeDeltaBytes: delta.movedAssets?.nonRuntimeDeltaBytes ?? null,
      packGroupDeltas: delta.movedAssets?.packGroupDeltas ?? {},
      distributionComponents: delta.movedAssets?.distributionComponents ?? {},
    },
  };
}

async function evaluateFixture(name, spec, context) {
  const base = {
    name,
    required: context.requiredFixtures.includes(name),
    status: "missing-evidence",
    errors: [],
    baseline: null,
    candidate: null,
    delta: null,
    gate: null,
  };
  if (!spec) {
    base.errors.push(`missing fixture ${name}`);
    return base;
  }
  if (typeof spec !== "object" || Array.isArray(spec)) {
    base.status = "invalid";
    base.errors.push(`fixture ${name} must be an object with baseline and candidate`);
    return base;
  }
  const baselineLoaded = await loadAggregateSide(spec.baseline, {
    ...context, fixtureName: name, side: "baseline",
  });
  const candidateLoaded = await loadAggregateSide(spec.candidate, {
    ...context, fixtureName: name, side: "candidate",
  });
  if (baselineLoaded.error || candidateLoaded.error) {
    base.status = "invalid";
    if (baselineLoaded.error) base.errors.push(`baseline: ${baselineLoaded.error}`);
    if (candidateLoaded.error) base.errors.push(`candidate: ${candidateLoaded.error}`);
    return base;
  }
  const baseline = baselineLoaded.ledger;
  const candidate = candidateLoaded.ledger;
  const baselineBuild = baseline.buildResources ?? null;
  const candidateBuild = candidate.buildResources ?? null;
  const baselineVerify = await verifyLedger(baseline, {
    baseDir: context.baseDir,
    ledgerDir: baselineLoaded.ledgerDir,
    buildResources: baselineBuild,
    verifyFiles: true,
  });
  const candidateVerify = await verifyLedger(candidate, {
    baseDir: context.baseDir,
    ledgerDir: candidateLoaded.ledgerDir,
    buildResources: candidateBuild,
    verifyFiles: true,
  });
  const platformCheck = (ledger, buildResources, verification) => {
    let target = ledger;
    const inferred = inferPlatform(ledger, buildResources);
    if (!inferred.arch) {
      const checked = (verification.checkedFiles ?? []).find((entry) =>
        ["artifact", "runtime", "executable", "bundle"].includes(entry.role) ||
        (ledger.artifact?.path && entry.path === ledger.artifact.path));
      if (checked?.resolvedPath) {
        const probed = probeExecutableContainer(checked.resolvedPath);
        if (probed.arch) {
          target = {
            ...ledger,
            artifact: {
              ...ledger.artifact,
              container: {
                ...(ledger.artifact?.container ?? {}),
                kind: ledger.artifact?.container?.kind && ledger.artifact.container.kind !== "unknown"
                  ? ledger.artifact.container.kind : probed.kind,
                arch: probed.arch,
                bits: ledger.artifact?.container?.bits ?? probed.bits,
              },
            },
          };
        }
      }
    }
    return platformMatchesLedger(target, context.platformId, buildResources);
  };
  const baselinePlatform = platformCheck(baseline, baselineBuild, baselineVerify);
  const candidatePlatform = platformCheck(candidate, candidateBuild, candidateVerify);
  const buildEvidence = compareBuildEvidence(baseline, candidate, null, null);
  const delta = compareLedgers(baseline, candidate, {
    pairedResults: spec.pairedResults ?? null,
    pairedSource: spec.pairedResultsPath ? cwdRelative(path.resolve(context.baseDir, spec.pairedResultsPath)) : null,
  });
  const errors = [];
  if (baselineVariantExpected(context)) {
    if (baseline.variant !== context.baselineVariant) {
      errors.push(`baseline variant is ${JSON.stringify(baseline.variant)}, expected ${JSON.stringify(context.baselineVariant)}`);
    }
  }
  if (context.candidateVariant) {
    if (candidate.variant !== context.candidateVariant) {
      errors.push(`candidate variant is ${JSON.stringify(candidate.variant)}, expected ${JSON.stringify(context.candidateVariant)}`);
    }
  } else if (!candidate.variant || candidate.variant === baseline.variant) {
    errors.push(`candidate variant ${JSON.stringify(candidate.variant)} must differ from baseline variant ${JSON.stringify(baseline.variant)}`);
  }
  if (baseline.fixture && baseline.fixture !== name) errors.push(`baseline fixture is ${JSON.stringify(baseline.fixture)}, expected ${name}`);
  if (candidate.fixture && candidate.fixture !== name) errors.push(`candidate fixture is ${JSON.stringify(candidate.fixture)}, expected ${name}`);
  if (!baselineVerify.ok) errors.push("baseline verification failed");
  if (!candidateVerify.ok) errors.push("candidate verification failed");
  if (!baselinePlatform.ok) errors.push("baseline platform verification failed");
  if (!candidatePlatform.ok) errors.push("candidate platform verification failed");
  for (const message of buildEvidence.errors ?? []) errors.push(`build: ${message}`);
  if (delta.buildResources?.errors?.length) {
    for (const message of delta.buildResources.errors) {
      if (!errors.includes(`build: ${message}`)) errors.push(`build: ${message}`);
    }
  }
  const baselineSummary = sideSummary(baseline, baselineVerify, baselinePlatform, baselineBuild);
  const candidateSummary = sideSummary(candidate, candidateVerify, candidatePlatform, candidateBuild);
  const fixture = {
    name,
    required: base.required,
    status: errors.length > 0 ? "invalid" : "complete",
    errors,
    baseline: baselineSummary,
    candidate: candidateSummary,
    delta,
    buildResourcesComparison: {
      baseline: summarizeBuildResources(baselineBuild),
      candidate: summarizeBuildResources(candidateBuild),
      delta: buildEvidence.delta.metrics,
      moduleDelta: buildEvidence.delta.moduleAttribution,
    },
    moduleAttribution: {
      baseline: baseline.moduleAttribution ?? null,
      candidate: candidate.moduleAttribution ?? null,
      delta: buildEvidence.delta.moduleAttribution,
    },
    coldCaches: {
      baseline: baselineBuild?.coldCaches ?? [],
      candidate: candidateBuild?.coldCaches ?? [],
      baselineBytes: baselineBuild?.totals?.coldCacheBytes ?? 0,
      candidateBytes: candidateBuild?.totals?.coldCacheBytes ?? 0,
      deltaBytes: (candidateBuild?.totals?.coldCacheBytes ?? 0) - (baselineBuild?.totals?.coldCacheBytes ?? 0),
    },
    gate: null,
    verification: {
      ok: baselineVerify.ok && candidateVerify.ok && baselinePlatform.ok && candidatePlatform.ok && errors.length === 0,
      baseline: baselineVerify,
      candidate: candidateVerify,
      baselinePlatform,
      candidatePlatform,
    },
  };
  fixture.gate = makeFixtureGate(fixture);
  return fixture;
}

function baselineVariantExpected(context) {
  return Boolean(context.baselineVariant);
}

function evaluatePlatformGate(platformId, fixtures, requiredFixtures) {
  const reasons = [];
  const missingEvidence = [];
  let anyInvalid = false;
  let anyMissing = false;
  for (const name of requiredFixtures) {
    const fixture = fixtures[name];
    if (!fixture || fixture.status === "missing-evidence") {
      anyMissing = true;
      missingEvidence.push(`${platformId}/${name}: missing ledger evidence`);
      continue;
    }
    if (fixture.status === "invalid") {
      anyInvalid = true;
      for (const error of fixture.errors ?? []) reasons.push(`${platformId}/${name}: ${error}`);
      continue;
    }
    if (!fixture.gate || fixture.gate.wholeSmaller !== true) {
      anyInvalid = true;
      reasons.push(`${platformId}/${name}: complete distribution is not smaller than baseline (${fixture.gate?.wholeDeltaBytes ?? "n/a"} bytes)`);
    }
    if (fixture.gate?.movedBytesDetected) {
      anyInvalid = true;
      reasons.push(`${platformId}/${name}: runtime shrank while whole distribution grew/stayed (moved bytes)`);
    }
  }
  const requiredEntries = requiredFixtures.map((name) => fixtures[name]).filter(Boolean);
  const complete = requiredFixtures.every((name) => fixtures[name]?.status === "complete");
  const allSmaller = complete ? requiredEntries.every((entry) => entry.gate?.wholeSmaller === true) : null;
  const excalidraw = fixtures.excalidraw ?? null;
  const status = anyInvalid ? "fail" : anyMissing ? "blocked" : allSmaller ? "pass" : "fail";
  const gateFixtures = {};
  for (const name of Object.keys(fixtures)) {
    const entry = fixtures[name];
    gateFixtures[name] = entry.status === "complete" && entry.gate ? {
      ...entry.gate,
      verified: entry.verification?.ok === true,
      candidateVariant: entry.candidate?.variant ?? null,
      baselineVariant: entry.baseline?.variant ?? null,
      wholeBytes: entry.candidate?.wholeBytes ?? null,
      baselineWholeBytes: entry.baseline?.wholeBytes ?? null,
      runtimeBytes: entry.candidate?.runtimeBytes ?? null,
      baselineRuntimeBytes: entry.baseline?.runtimeBytes ?? null,
      compressedBytes: entry.candidate?.compressedBytes ?? null,
      baselineCompressedBytes: entry.baseline?.compressedBytes ?? null,
      installedBundleBytes: entry.candidate?.installedBundleBytes ?? null,
      buildResources: entry.buildResourcesComparison?.delta ?? null,
      coldCaches: entry.coldCaches ?? null,
      moduleAttribution: entry.moduleAttribution?.delta ?? null,
    } : {
      status: entry.status,
      errors: entry.errors ?? [],
    };
  }
  return {
    status,
    fixtures: gateFixtures,
    reasons,
    missingEvidence,
    wholeSmaller: allSmaller,
    wholeDeltaBytes: excalidraw?.gate?.wholeDeltaBytes ?? null,
    wholeReductionPct: excalidraw?.gate?.wholeReductionPct ?? null,
    runtimeReductionPct: excalidraw?.gate?.runtimeReductionPct ?? null,
    met50PctRuntimeObjective: excalidraw?.gate?.met50PctRuntimeObjective ?? null,
    movedBytesDetected: requiredEntries.some((entry) => entry.gate?.movedBytesDetected === true),
    requiredFixtures: [...requiredFixtures],
  };
}

function normalizePlatformEntries(manifest, options) {
  if (manifest.platforms && typeof manifest.platforms === "object" && !Array.isArray(manifest.platforms)) {
    return Object.entries(manifest.platforms).map(([platform, entry]) => {
      if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
        throw new LedgerError("MALFORMED_MANIFEST", `platform ${platform} entry must be an object`);
      }
      return { platform, entry };
    });
  }
  if (Array.isArray(manifest.platforms)) {
    return manifest.platforms.map((entry, index) => {
      if (!entry || typeof entry !== "object" || typeof entry.platform !== "string") {
        throw new LedgerError("MALFORMED_MANIFEST", `platforms[${index}] needs a string platform`);
      }
      return { platform: entry.platform, entry };
    });
  }
  if (manifest.fixtures && typeof manifest.fixtures === "object") {
    const platform = manifest.platform ?? options.platform ?? null;
    if (!platform) {
      throw new LedgerError("MALFORMED_MANIFEST", "flat aggregate manifest needs top-level platform or platforms object");
    }
    return [{ platform, entry: { fixtures: manifest.fixtures } }];
  }
  throw new LedgerError("MALFORMED_MANIFEST", "aggregate manifest needs platforms or fixtures");
}

export async function aggregateLedgers(manifestPath, options = {}) {
  const baseDir = options.baseDir ?? process.cwd();
  const absManifest = path.resolve(baseDir, manifestPath);
  const manifest = readJson(absManifest, "aggregate manifest");
  if (!manifest || typeof manifest !== "object" || Array.isArray(manifest)) {
    throw new LedgerError("MALFORMED_MANIFEST", "aggregate manifest must be a JSON object");
  }
  const requiredPlatforms = [...new Set(manifest.requiredPlatforms ?? DEFAULT_PLATFORMS)];
  for (const id of requiredPlatforms) {
    if (!parsePlatformId(id)) throw new LedgerError("MALFORMED_MANIFEST", `invalid required platform id ${JSON.stringify(id)}`);
  }
  const requiredFixtures = [...new Set(manifest.requiredFixtures ?? REQUIRED_FIXTURES)];
  if (requiredFixtures.length === 0 || requiredFixtures.some((name) => typeof name !== "string" || !name)) {
    throw new LedgerError("MALFORMED_MANIFEST", "requiredFixtures must be a non-empty array of fixture names");
  }
  const baselineVariant = manifest.baselineVariant ?? "A";
  const candidateVariant = manifest.candidateVariant ?? null;
  const suppliedEntries = normalizePlatformEntries(manifest, options);
  const supplied = new Map();
  for (const { platform, entry } of suppliedEntries) {
    if (!parsePlatformId(platform)) {
      throw new LedgerError("MALFORMED_MANIFEST", `invalid platform id ${JSON.stringify(platform)}`);
    }
    if (entry.platform !== undefined && entry.platform !== platform) {
      throw new LedgerError("MALFORMED_MANIFEST", `platform entry key ${platform} disagrees with platform field ${entry.platform}`);
    }
    if (supplied.has(platform)) throw new LedgerError("MALFORMED_MANIFEST", `duplicate platform ${platform}`);
    const fixtures = entry.fixtures;
    if (!fixtures || typeof fixtures !== "object" || Array.isArray(fixtures)) {
      throw new LedgerError("MALFORMED_MANIFEST", `platform ${platform} needs a fixtures object`);
    }
    supplied.set(platform, fixtures);
  }
  const allPlatformIds = [...new Set([...requiredPlatforms, ...supplied.keys()])].sort();
  const platforms = {};
  const aggregateReasons = [];
  const aggregateMissing = [];
  let aggregateInvalid = false;
  let anyMissing = false;
  for (const platformId of allPlatformIds) {
    const provided = supplied.has(platformId);
    if (!provided) {
      anyMissing = true;
      aggregateMissing.push(`platform ${platformId}: missing platform evidence`);
      platforms[platformId] = {
        platform: platformId,
        provided: false,
        status: "blocked",
        fixtures: {},
        gate: {
          status: "blocked",
          promotionAllowed: false,
          reasons: [],
          missingEvidence: [`platform ${platformId}: missing platform evidence`],
        },
      };
      continue;
    }
    const fixtureSpecs = supplied.get(platformId);
    const fixtureNames = [...new Set([...requiredFixtures, ...Object.keys(fixtureSpecs)])];
    const fixtures = {};
    const context = {
      baseDir,
      platformId,
      manifestPlatform: platformId,
      requiredFixtures,
      baselineVariant,
      candidateVariant,
    };
    for (const name of fixtureNames) {
      fixtures[name] = await evaluateFixture(name, fixtureSpecs[name] ?? null, context);
    }
    const platformGate = evaluatePlatformGate(platformId, fixtures, requiredFixtures);
    if (platformGate.status === "fail") {
      aggregateInvalid = true;
      for (const reason of platformGate.reasons) aggregateReasons.push(reason);
    } else if (platformGate.status === "blocked") {
      anyMissing = true;
      for (const message of platformGate.missingEvidence) aggregateMissing.push(message);
    }
    for (const fixture of Object.values(fixtures)) {
      if (fixture.status === "invalid") {
        aggregateInvalid = true;
        for (const error of fixture.errors ?? []) {
          const message = `${platformId}/${fixture.name}: ${error}`;
          if (!aggregateReasons.includes(message)) aggregateReasons.push(message);
        }
      }
    }
    const platformVerificationOk = Object.values(fixtures).every((entry) => entry.status === "complete" && entry.verification?.ok === true) &&
      requiredFixtures.every((name) => fixtures[name]?.status === "complete");
    const gate = {
      status: platformGate.status,
      promotionAllowed: platformGate.status === "pass",
      reasons: platformGate.reasons,
      missingEvidence: platformGate.missingEvidence,
      fixtures: platformGate.fixtures,
      requiredFixtures: platformGate.requiredFixtures,
      verification: platformVerificationOk,
      wholeSmaller: platformGate.wholeSmaller,
      wholeDeltaBytes: platformGate.wholeDeltaBytes,
      wholeReductionPct: platformGate.wholeReductionPct,
      runtimeReductionPct: platformGate.runtimeReductionPct,
      met50PctRuntimeObjective: platformGate.met50PctRuntimeObjective,
      movedBytesDetected: platformGate.movedBytesDetected,
    };
    platforms[platformId] = {
      platform: platformId,
      provided: true,
      status: platformGate.status,
      verification: { ok: platformVerificationOk },
      fixtures,
      gate,
      sizeGate: gate,
      // Shape consumable by the existing benchmark/release size gates for this platform.
      ledgerView: {
        platform: platformId,
        baseline: fixtures.excalidraw?.baseline ?? null,
        candidate: fixtures.excalidraw?.candidate ?? null,
        variants: {
          A: fixtures.excalidraw?.baseline ? {
            runtimeBytes: fixtures.excalidraw.baseline.runtimeBytes,
            packBytes: fixtures.excalidraw.baseline.packBytes,
            wholeBytes: fixtures.excalidraw.baseline.wholeBytes,
            wholeExecutableBytes: fixtures.excalidraw.baseline.wholeExecutableBytes,
            installedBundleBytes: fixtures.excalidraw.baseline.installedBundleBytes,
            compressedBytes: fixtures.excalidraw.baseline.compressedBytes,
            helperBytes: fixtures.excalidraw.baseline.helperBytes,
          } : null,
          [fixtures.excalidraw?.candidate?.variant ?? "C"]: fixtures.excalidraw?.candidate ? {
            runtimeBytes: fixtures.excalidraw.candidate.runtimeBytes,
            packBytes: fixtures.excalidraw.candidate.packBytes,
            wholeBytes: fixtures.excalidraw.candidate.wholeBytes,
            wholeExecutableBytes: fixtures.excalidraw.candidate.wholeExecutableBytes,
            installedBundleBytes: fixtures.excalidraw.candidate.installedBundleBytes,
            compressedBytes: fixtures.excalidraw.candidate.compressedBytes,
            helperBytes: fixtures.excalidraw.candidate.helperBytes,
          } : null,
        },
        fixtures: Object.fromEntries(Object.entries(fixtures).map(([name, entry]) => [
          name,
          entry.status === "complete" && entry.baseline && entry.candidate ? {
            [entry.baseline.variant ?? "A"]: { ...entry.baseline },
            [entry.candidate.variant ?? "C"]: { ...entry.candidate },
          } : {},
        ])),
      },
    };
  }
  const requiredPlatformEntries = requiredPlatforms.map((id) => platforms[id]).filter(Boolean);
  const requiredFixtureChecks = [];
  for (const platformId of requiredPlatforms) {
    const platform = platforms[platformId];
    for (const fixtureName of requiredFixtures) {
      const fixture = platform?.fixtures?.[fixtureName] ?? null;
      requiredFixtureChecks.push({
        platform: platformId,
        fixture: fixtureName,
        status: fixture?.status ?? "missing-evidence",
        verified: fixture?.status === "complete" && fixture.verification?.ok === true,
        wholeSmaller: fixture?.gate?.wholeSmaller ?? null,
        wholeDeltaBytes: fixture?.gate?.wholeDeltaBytes ?? null,
        wholeReductionPct: fixture?.gate?.wholeReductionPct ?? null,
        runtimeReductionPct: fixture?.gate?.runtimeReductionPct ?? null,
        met50PctRuntimeObjective: fixture?.gate?.met50PctRuntimeObjective ?? null,
        movedAssetBytes: fixture?.gate?.movedAssets?.movedAssetBytes ?? null,
        coldCacheBytes: fixture?.coldCaches ? {
          baseline: fixture.coldCaches.baselineBytes,
          candidate: fixture.coldCaches.candidateBytes,
          delta: fixture.coldCaches.deltaBytes,
        } : null,
        buildResources: fixture?.buildResourcesComparison?.delta ?? null,
      });
    }
  }
  const allRequiredComplete = requiredPlatforms.every((id) => {
    const platform = platforms[id];
    return platform?.provided === true && requiredFixtures.every((name) => platform.fixtures[name]?.status === "complete");
  });
  const overallStatus = aggregateInvalid ? "fail" : anyMissing || !allRequiredComplete ? "blocked" : "pass";
  const allPlatformPass = requiredPlatforms.every((id) => platforms[id]?.gate?.status === "pass");
  const finalStatus = aggregateInvalid || (allRequiredComplete && !allPlatformPass) ? "fail" : overallStatus;
  const finalReasons = [...aggregateReasons];
  if (finalStatus === "fail" && finalReasons.length === 0) {
    for (const id of requiredPlatforms) {
      if (platforms[id]?.gate?.status === "fail") finalReasons.push(...(platforms[id].gate.reasons ?? []));
    }
  }
  const finalMissing = [...aggregateMissing];
  for (const id of requiredPlatforms) {
    if (platforms[id]?.gate?.status === "blocked") {
      for (const message of platforms[id].gate.missingEvidence ?? []) {
        if (!finalMissing.includes(message)) finalMissing.push(message);
      }
    }
  }
  const excalidrawObjectiveValues = requiredPlatforms.map((id) => platforms[id]?.gate?.met50PctRuntimeObjective ?? null);
  const met50 = excalidrawObjectiveValues.every((value) => value === true) ? true
    : excalidrawObjectiveValues.some((value) => value === false) ? false : null;
  const allWholeSmaller = requiredFixtureChecks.length > 0 && requiredFixtureChecks.every((entry) => entry.wholeSmaller === true)
    ? true
    : requiredFixtureChecks.some((entry) => entry.status === "complete" && entry.wholeSmaller !== true) ? false : null;
  const result = {
    schemaVersion: SCHEMA_VERSION,
    kind: "ledger-aggregate",
    generatedAt: new Date().toISOString(),
    label: manifest.label ?? null,
    manifest: cwdRelative(absManifest),
    requiredPlatforms,
    requiredFixtures,
    baselineVariant,
    candidateVariant,
    platforms,
    missingPlatforms: requiredPlatforms.filter((id) => !platforms[id]?.provided),
    requiredFixtureChecks,
    verification: {
      ok: allRequiredComplete && requiredFixtureChecks.every((entry) => entry.verified),
      requiredComplete: allRequiredComplete,
    },
    gate: {
      status: finalStatus,
      promotionAllowed: finalStatus === "pass",
      reasons: finalReasons,
      missingEvidence: finalMissing,
      requiredPlatforms,
      requiredFixtures,
      allPlatformsComplete: allRequiredComplete,
      verification: allRequiredComplete && requiredFixtureChecks.every((entry) => entry.verified),
      wholeSmaller: allWholeSmaller,
      movedBytesDetected: requiredFixtureChecks.some((entry) => {
        const platform = platforms[entry.platform];
        return platform?.fixtures?.[entry.fixture]?.gate?.movedBytesDetected === true;
      }),
      met50PctRuntimeObjective: met50,
      fixtureChecks: requiredFixtureChecks,
      platforms: Object.fromEntries(requiredPlatforms.map((id) => [id, {
        status: platforms[id]?.gate?.status ?? "blocked",
        promotionAllowed: platforms[id]?.gate?.promotionAllowed === true,
        wholeSmaller: platforms[id]?.gate?.wholeSmaller ?? null,
        runtimeReductionPct: platforms[id]?.gate?.runtimeReductionPct ?? null,
        wholeReductionPct: platforms[id]?.gate?.wholeReductionPct ?? null,
        met50PctRuntimeObjective: platforms[id]?.gate?.met50PctRuntimeObjective ?? null,
      }])),
    },
    sizeObjective50: {
      targetPct: 50,
      reportedSeparately: true,
      met: met50,
      byPlatform: Object.fromEntries(requiredPlatforms.map((id) => [id, {
        excalidrawRuntimeReductionPct: platforms[id]?.gate?.runtimeReductionPct ?? null,
        met: platforms[id]?.gate?.met50PctRuntimeObjective ?? null,
      }])),
    },
  };
  return result;
}
