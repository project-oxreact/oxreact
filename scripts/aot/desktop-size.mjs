#!/usr/bin/env node
// SPDX-License-Identifier: MIT
// Validated M0/M8 cross-platform desktop size report and comparison command.
// Reads the downloaded per-platform release evidence, 6x3 fixture records and
// installer rehearsal reports, verifies provenance/identity/accounting and
// emits a sanitized measured report. Launch/compatibility outcomes are kept
// separate from size accounting.
//
// Lockfile provenance is always proved against the checkout at repoRoot
// (the current repository by default). Historical CI evidence may only be
// reproduced by explicitly pointing --repo-root at an exact historical lock
// snapshot; evidence hashes alone never override current checkout drift.

import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { validateDistributionMeasurement } from "./distribution-size.mjs";

export const SCHEMA = "oxreact-aot-desktop-size/1";
export const FIXTURES = Object.freeze(["shell", "counter", "virtual-list", "shadcn", "workbench", "excalidraw"]);
export const VARIANTS = Object.freeze(["A", "B", "C"]);
export const PLATFORMS = Object.freeze(["linux-x64", "darwin-arm64", "win32-x64"]);
export const REQUIRED_LOCKFILES = Object.freeze(["Cargo.lock", "package-lock.json", "rust-toolchain.toml"]);
const REQUIRED_CHECKS = Object.freeze(["compact-descriptor", "reference-version", "source-provenance", "pack-structure"]);
const REPO_ROOT = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

const PLATFORM_INFO = Object.freeze({
  "linux-x64": Object.freeze({
    os: "linux", arch: "x64", archName: "x86_64", hostPlatform: "linux", hostOs: "linux", descriptorOs: "linux",
    format: "elf", target: "linux-x86_64", installerKind: "AppImage",
    packaging: "single-file-appended", abi: "gnu",
  }),
  "darwin-arm64": Object.freeze({
    os: "darwin", arch: "arm64", archName: "aarch64", hostPlatform: "darwin", hostOs: "macos", descriptorOs: "macos",
    format: "macho", target: "darwin-aarch64", installerKind: "Dmg",
    packaging: "macos-app-bundle-split-pack", abi: "apple",
  }),
  "win32-x64": Object.freeze({
    os: "win32", arch: "x64", archName: "x86_64", hostPlatform: "win32", hostOs: "windows", descriptorOs: "windows",
    format: "pe", target: "windows-x86_64", installerKind: "Nsis",
    packaging: "single-file-appended", abi: "msvc",
  }),
});

export class DesktopSizeError extends Error {
  constructor(code, message, details = undefined) {
    super(message);
    this.name = "DesktopSizeError";
    this.code = code;
    if (details !== undefined) this.details = details;
  }
}

const isObject = (value) => value !== null && typeof value === "object" && !Array.isArray(value);
const isDigest = (value) => typeof value === "string" && /^[0-9a-f]{64}$/.test(value);
const isPositiveBytes = (value) => Number.isSafeInteger(value) && value > 0;
const isNonNegativeBytes = (value) => Number.isSafeInteger(value) && value >= 0;
const isRevision = (value) => typeof value === "string" && /^[0-9a-f]{40}$/.test(value);
const sha256 = (buffer) => crypto.createHash("sha256").update(buffer).digest("hex");
const round = (value, digits = 4) => Number.isFinite(value) ? Math.round(value * (10 ** digits)) / (10 ** digits) : null;
const reductionPct = (base, next) => (isPositiveBytes(base) && isNonNegativeBytes(next) ? round(((base - next) / base) * 100) : null);
const relativeDeltaPct = (base, next) => (isPositiveBytes(base) && isNonNegativeBytes(next) ? round(((next - base) / base) * 100) : null);

function readJsonInput(filePath, label, errors) {
  let buffer;
  try {
    buffer = fs.readFileSync(filePath);
  } catch (error) {
    errors.push(`${label}: missing or unreadable (${error.code ?? error.message})`);
    return null;
  }
  let data;
  try {
    data = JSON.parse(buffer.toString("utf8"));
  } catch (error) {
    errors.push(`${label}: invalid JSON (${error.message})`);
    return null;
  }
  return { data, sha256: sha256(buffer), size: buffer.length };
}

function check(condition, errors, message) {
  if (!condition) errors.push(message);
  return Boolean(condition);
}

function parseList(value, fallback, label) {
  if (value === undefined || value === null || value === "") return [...fallback];
  const list = Array.isArray(value) ? value : String(value).split(",");
  const clean = list.map((entry) => String(entry).trim()).filter(Boolean);
  if (clean.length === 0) throw new DesktopSizeError("BAD_ARGUMENT", `${label} must not be empty`);
  return [...new Set(clean)];
}

function validateEvidence(raw, platformId, errors) {
  const info = PLATFORM_INFO[platformId];
  if (!isObject(raw)) {
    errors.push("evidence: must be a JSON object");
    return null;
  }
  check(raw.schema === "oxreact-aot-release-evidence/1", errors, `evidence: unsupported schema ${JSON.stringify(raw.schema)}`);
  check(raw.ok === true, errors, "evidence: ok must be true");
  check(raw.platform === platformId, errors, `evidence: platform ${JSON.stringify(raw.platform)} does not match ${platformId}`);
  if (Array.isArray(raw.errors) && raw.errors.length > 0) errors.push(`evidence: reports errors: ${raw.errors.join("; ")}`);
  else check(Array.isArray(raw.errors), errors, "evidence: errors must be an array");
  if (Array.isArray(raw.checks)) {
    for (const id of REQUIRED_CHECKS) {
      const entry = raw.checks.find((checkEntry) => checkEntry?.id === id);
      if (!entry) errors.push(`evidence: missing required check ${id}`);
      else if (entry.ok !== true) errors.push(`evidence: check ${id} did not pass`);
    }
    for (const entry of raw.checks) {
      if (entry?.ok !== true) errors.push(`evidence: check ${JSON.stringify(entry?.id)} did not pass`);
    }
  } else {
    errors.push("evidence: checks must be an array");
  }
  const host = isObject(raw.host) ? raw.host : {};
  check(host.platform === info.hostPlatform, errors, `evidence: host.platform ${JSON.stringify(host.platform)} does not match ${info.hostPlatform}`);
  check(host.arch === info.arch, errors, `evidence: host.arch ${JSON.stringify(host.arch)} does not match ${info.arch}`);
  check(host.archName === info.archName, errors, `evidence: host.archName ${JSON.stringify(host.archName)} does not match ${info.archName}`);
  check(host.os === info.hostOs, errors, `evidence: host.os ${JSON.stringify(host.os)} does not match ${info.hostOs}`);

  const source = isObject(raw.source) ? raw.source : {};
  check(typeof source.repository === "string" && source.repository.length > 0, errors, "evidence: source.repository is missing");
  check(isRevision(source.gitRevision), errors, `evidence: source.gitRevision ${JSON.stringify(source.gitRevision)} is not a 40-hex revision`);
  const lockfilesRaw = isObject(source.lockfiles) ? source.lockfiles : null;
  if (!lockfilesRaw) errors.push("evidence: source.lockfiles is missing");

  const toolchain = isObject(raw.toolchain) ? raw.toolchain : {};
  check(typeof toolchain.node === "string" && toolchain.node.length > 0, errors, "evidence: toolchain.node is missing");
  check(toolchain.rustc?.ok === true && typeof toolchain.rustc?.version === "string" && toolchain.rustc.version.length > 0,
    errors, "evidence: rustc version check is missing or failed");
  check(toolchain.cargo?.ok === true && typeof toolchain.cargo?.version === "string" && toolchain.cargo.version.length > 0,
    errors, "evidence: cargo version check is missing or failed");

  const build = isObject(raw.build) ? raw.build : {};
  check(build.profile === "dist", errors, `evidence: build.profile ${JSON.stringify(build.profile)} is not dist`);
  const expected = isObject(build.expectedCommands) ? build.expectedCommands : {};
  check(typeof expected.reference === "string" && expected.reference.length > 0, errors, "evidence: build.expectedCommands.reference is missing");
  check(typeof expected.compact === "string" && expected.compact.length > 0, errors, "evidence: build.expectedCommands.compact is missing");

  const artifactsInput = isObject(raw.artifacts) ? raw.artifacts : {};
  const artifacts = {};
  for (const role of ["compact", "reference"]) {
    const entry = artifactsInput[role];
    if (!isObject(entry)) {
      errors.push(`evidence: artifact ${role} is missing`);
      continue;
    }
    const artifact = isObject(entry.artifact) ? entry.artifact : {};
    check(typeof artifact.path === "string" && artifact.path.length > 0, errors, `evidence: ${role} artifact path is missing`);
    check(isPositiveBytes(artifact.size), errors, `evidence: ${role} artifact size is invalid`);
    check(isDigest(artifact.sha256), errors, `evidence: ${role} artifact SHA-256 is invalid`);
    check(entry.formatMatchesHost === true, errors, `evidence: ${role} formatMatchesHost is not true`);
    check(Array.isArray(entry.errors) && entry.errors.length === 0, errors,
      `evidence: ${role} reports format errors: ${(entry.errors ?? []).join("; ")}`);
    check(typeof entry.expectedBuildCommand === "string" && entry.expectedBuildCommand.length > 0,
      errors, `evidence: ${role} expectedBuildCommand is missing`);
    const format = isObject(entry.format) ? entry.format : {};
    check(format.format === info.format, errors, `evidence: ${role} format ${JSON.stringify(format.format)} does not match ${info.format}`);
    check(format.arch === info.archName, errors, `evidence: ${role} arch ${JSON.stringify(format.arch)} does not match ${info.archName}`);
    check(format.bits === 64, errors, `evidence: ${role} bits ${JSON.stringify(format.bits)} is not 64`);
    if (role === "compact") {
      const descriptorBlock = isObject(entry.descriptor) ? entry.descriptor : {};
      check(descriptorBlock.ok === true, errors, "evidence: compact descriptor probe did not succeed");
      check(descriptorBlock.validation?.ok === true, errors, "evidence: compact descriptor validation failed");
      const descriptor = isObject(descriptorBlock.descriptor) ? descriptorBlock.descriptor : {};
      check(descriptor.schema === 1, errors, `evidence: compact descriptor schema ${JSON.stringify(descriptor.schema)} is not 1`);
      check(descriptor.runtime === "compact", errors, `evidence: compact descriptor runtime ${JSON.stringify(descriptor.runtime)} is not compact`);
      check(descriptor.engine === "quickjs-ng", errors, `evidence: compact descriptor engine ${JSON.stringify(descriptor.engine)} is not quickjs-ng`);
      check(descriptor.os === info.descriptorOs, errors, `evidence: compact descriptor os ${JSON.stringify(descriptor.os)} does not match ${info.descriptorOs}`);
      check(descriptor.arch === info.archName, errors, `evidence: compact descriptor arch ${JSON.stringify(descriptor.arch)} does not match ${info.archName}`);
      check(descriptor.abi === info.abi, errors, `evidence: compact descriptor abi ${JSON.stringify(descriptor.abi)} does not match ${info.abi}`);
      check(typeof descriptor.engineBuild === "string" && descriptor.engineBuild.includes("quickjs-ng/"),
        errors, "evidence: compact descriptor engineBuild is missing");
      check(typeof descriptor.compilerBuild === "string" && descriptor.compilerBuild.length > 0,
        errors, "evidence: compact descriptor compilerBuild is missing");
      artifacts[role] = {
        sha256: artifact.sha256 ?? null,
        size: artifact.size ?? null,
        format: { format: format.format ?? null, arch: format.arch ?? null, bits: format.bits ?? null },
        descriptor: {
          schema: descriptor.schema ?? null,
          runtime: descriptor.runtime ?? null,
          engine: descriptor.engine ?? null,
          engineBuild: descriptor.engineBuild ?? null,
          compilerBuild: descriptor.compilerBuild ?? null,
          bytecodeFormat: descriptor.bytecodeFormat ?? null,
          abi: descriptor.abi ?? null,
          os: descriptor.os ?? null,
          arch: descriptor.arch ?? null,
          pointerBits: descriptor.pointerBits ?? null,
          parser: typeof descriptor.parser === "boolean" ? descriptor.parser : null,
        },
      };
    } else {
      check(entry.versionCheck?.ok === true, errors, "evidence: reference version check did not succeed");
      artifacts[role] = {
        sha256: artifact.sha256 ?? null,
        size: artifact.size ?? null,
        format: { format: format.format ?? null, arch: format.arch ?? null, bits: format.bits ?? null },
        version: typeof entry.versionCheck?.stdout === "string" ? entry.versionCheck.stdout.trim() : null,
      };
    }
  }
  if (artifacts.compact?.sha256 && artifacts.reference?.sha256 &&
      artifacts.compact.sha256 === artifacts.reference.sha256) {
    errors.push("evidence: compact and reference binaries share the same SHA-256");
  }
  return {
    schema: raw.schema ?? null,
    host: {
      platform: host.platform ?? null,
      arch: host.arch ?? null,
      archName: host.archName ?? null,
      os: host.os ?? null,
      release: typeof host.release === "string" ? host.release : null,
    },
    source: {
      repository: source.repository ?? null,
      gitRevision: source.gitRevision ?? null,
      lockfiles: lockfilesRaw,
    },
    toolchain: {
      node: toolchain.node ?? null,
      rustc: toolchain.rustc?.version ?? null,
      cargo: toolchain.cargo?.version ?? null,
    },
    build: {
      profile: build.profile ?? null,
      expectedCommands: { reference: expected.reference ?? null, compact: expected.compact ?? null },
    },
    artifacts,
  };
}

function normalizeLockfiles(platformEvidence, platformErrors, repoRoot, globalErrors, inputDigests) {
  const result = {};
  const repoLockfiles = {};
  for (const lockName of REQUIRED_LOCKFILES) {
    const filePath = path.join(repoRoot, lockName);
    let local;
    try {
      local = fs.readFileSync(filePath);
    } catch (error) {
      globalErrors.push(`provenance: cannot read repository lockfile ${lockName} (${error.code ?? error.message})`);
      continue;
    }
    const lf = local.includes(Buffer.from("\r\n")) ? Buffer.from(local.toString("utf8").replaceAll("\r\n", "\n")) : local;
    const crlf = Buffer.from(lf.toString("utf8").replaceAll("\n", "\r\n"));
    const localIsLf = local.equals(lf);
    const localIsCrlf = local.equals(crlf);
    if (!localIsLf && !localIsCrlf) {
      globalErrors.push(`provenance: repository lockfile ${lockName} has mixed or unsupported line endings`);
      continue;
    }
    const payload = {
      path: lockName,
      canonicalLineEnding: "lf",
      canonicalSha256: sha256(lf),
      canonicalSize: lf.length,
      crlfSha256: sha256(crlf),
      crlfSize: crlf.length,
      platforms: {},
    };
    repoLockfiles[lockName] = {
      local, lfSha: sha256(lf), lfSize: lf.length, crlfSha: sha256(crlf), crlfSize: crlf.length,
    };
    for (const platformId of Object.keys(platformEvidence)) {
      const raw = platformEvidence[platformId]?.source?.lockfiles?.[lockName];
      if (!isObject(raw)) {
        const message = `evidence.lockfiles.${lockName}: entry is missing`;
        platformErrors[platformId]?.push(message);
        globalErrors.push(`provenance: ${platformId} ${lockName}: entry is missing`);
        continue;
      }
      const entryErrors = [];
      if (raw.present !== true) entryErrors.push("present is not true");
      if (!isDigest(raw.sha256)) entryErrors.push("sha256 is invalid");
      if (!isPositiveBytes(raw.size)) entryErrors.push("size is invalid");
      let lineEnding = null;
      if (entryErrors.length === 0) {
        if (raw.sha256 === payload.canonicalSha256 && raw.size === payload.canonicalSize) {
          lineEnding = "lf";
        } else if (raw.sha256 === payload.crlfSha256 && raw.size === payload.crlfSize) {
          lineEnding = "crlf";
        } else {
          entryErrors.push("digest/size do not match the repository lockfile under LF or exact CRLF transformation");
        }
      }
      if (entryErrors.length > 0) {
        for (const message of entryErrors) {
          globalErrors.push(`provenance: ${platformId} ${lockName}: ${message}`);
          platformErrors[platformId]?.push(`evidence.lockfiles.${lockName}: ${message}`);
        }
      }
      payload.platforms[platformId] = {
        rawSha256: raw.sha256 ?? null,
        rawSize: raw.size ?? null,
        lineEnding,
        matchesCanonical: entryErrors.length === 0,
        normalization: lineEnding === "crlf" ? "exact-lf-to-crlf" : lineEnding === "lf" ? "exact-lf" : null,
      };
    }
    result[lockName] = payload;
  }
  // Ensure each platform actually supplied every required lockfile.
  for (const platformId of Object.keys(platformEvidence)) {
    for (const lockName of REQUIRED_LOCKFILES) {
      if (!result[lockName]?.platforms?.[platformId]) {
        const message = `missing verifiable ${lockName} evidence`;
        if (!platformErrors[platformId]?.some((entry) => entry.includes(lockName))) {
          platformErrors[platformId]?.push(`evidence.lockfiles.${lockName}: ${message}`);
        }
      }
    }
  }
  void inputDigests;
  return result;
}

function validateInstaller(raw, platformId, compactSha, errors) {
  const info = PLATFORM_INFO[platformId];
  if (!isObject(raw)) {
    errors.push("installation: must be a JSON object");
    return null;
  }
  check(raw.schema === 1, errors, `installation: schema ${JSON.stringify(raw.schema)} is not 1`);
  check(raw.kind === info.installerKind, errors, `installation: kind ${JSON.stringify(raw.kind)} does not match ${info.installerKind}`);
  check(raw.target === info.target, errors, `installation: target ${JSON.stringify(raw.target)} does not match ${info.target}`);
  check(isDigest(raw.templateSha256), errors, "installation: templateSha256 is invalid");
  check(raw.templateSha256 === compactSha, errors, "installation: templateSha256 does not match the compact artifact digest");
  check(raw.ephemeralOnly === true, errors, "installation: ephemeralOnly must be true for the offline rehearsal");
  check(raw.developerHooks === true, errors, "installation: developerHooks must be true for this rehearsal");
  check(raw.offline === true, errors, "installation: offline must be true for the offline rehearsal");
  check(typeof raw.method === "string" && raw.method.length > 0, errors, "installation: method is missing");
  const releases = [];
  if (!Array.isArray(raw.releases) || raw.releases.length !== 2) {
    errors.push("installation: releases must contain exactly two versions");
  } else {
    for (let i = 0; i < raw.releases.length; i += 1) {
      const release = raw.releases[i];
      if (!isObject(release)) {
        errors.push(`installation: releases[${i}] must be an object`);
        continue;
      }
      check(typeof release.version === "string" && release.version.length > 0, errors,
        `installation: releases[${i}].version is missing`);
      check(isDigest(release.sha256), errors, `installation: releases[${i}].sha256 is invalid`);
      check(isPositiveBytes(release.imageBytes), errors, `installation: releases[${i}].imageBytes is invalid`);
      check(isPositiveBytes(release.executableBytes), errors, `installation: releases[${i}].executableBytes is invalid`);
      releases.push({
        version: release.version ?? null,
        sha256: release.sha256 ?? null,
        imageBytes: release.imageBytes ?? null,
        executableBytes: release.executableBytes ?? null,
      });
    }
    if (releases.length === 2) {
      check(releases[0].sha256 !== releases[1].sha256, errors, "installation: the two release images share a SHA-256");
      check(releases[0].version !== releases[1].version, errors, "installation: the two releases share a version");
    }
  }
  const launchClaims = {
    launches: Array.isArray(raw.launches) ? raw.launches.filter((entry) => typeof entry === "string") : null,
    damagedUpdateRejected: raw.damagedUpdateRejected === true,
    storagePreserved: raw.storagePreserved === true,
    usedForSizeGate: false,
  };
  const warnings = [];
  if (!Array.isArray(raw.launches) || raw.launches.length === 0) {
    warnings.push("installation: launch sequence not recorded; ignored for size accounting");
  }
  if (raw.damagedUpdateRejected !== true) warnings.push("installation: damaged-update claim is not true; ignored for size accounting");
  if (raw.storagePreserved !== true) warnings.push("installation: storage-preservation claim is not true; ignored for size accounting");
  const oldRelease = releases[0] ?? null;
  const nextRelease = releases[1] ?? null;
  return {
    kind: raw.kind ?? null,
    target: raw.target ?? null,
    method: typeof raw.method === "string" ? raw.method : null,
    templateSha256: raw.templateSha256 ?? null,
    matchesCompactTemplate: raw.templateSha256 === compactSha,
    ephemeralOnly: raw.ephemeralOnly === true,
    developerHooks: raw.developerHooks === true,
    offline: raw.offline === true,
    releases,
    delta: oldRelease && nextRelease ? {
      imageBytes: nextRelease.imageBytes - oldRelease.imageBytes,
      executableBytes: nextRelease.executableBytes - oldRelease.executableBytes,
    } : null,
    launchClaims,
    warnings,
  };
}

function distributionFor(platformId, row) {
  const packaging = PLATFORM_INFO[platformId].packaging;
  const mac = packaging === "macos-app-bundle-split-pack";
  return {
    packaging,
    runtimeBytes: row.runtimeBytes,
    executableBytes: row.wholeExecutableBytes,
    packBytes: row.packBytes,
    embeddedPackBytes: mac ? 0 : row.packBytes,
    splitPackBytes: mac ? row.packBytes : 0,
    reportedOutputBytes: row.outputBytes,
    totalBytes: mac ? row.wholeExecutableBytes + row.packBytes : row.wholeExecutableBytes,
    formula: mac ? "executable + split Contents/Resources/app.oxpak" : "single-file appended executable",
    bundleMetadataBytes: null,
    bundleMetadataAccounted: false,
  };
}

function compareVariants(platformId, baseline, candidate) {
  const base = baseline.distribution;
  const cand = candidate.distribution;
  const runtimeDeltaBytes = cand.runtimeBytes - base.runtimeBytes;
  const packDeltaBytes = cand.packBytes - base.packBytes;
  const executableDeltaBytes = cand.executableBytes - base.executableBytes;
  const totalDeltaBytes = cand.totalBytes - base.totalBytes;
  return {
    platform: platformId,
    baselineVariant: baseline.variant,
    candidateVariant: candidate.variant,
    baseline: {
      runtimeBytes: base.runtimeBytes,
      packBytes: base.packBytes,
      executableBytes: base.executableBytes,
      totalDistributionBytes: base.totalBytes,
      embeddedPackBytes: base.embeddedPackBytes,
      splitPackBytes: base.splitPackBytes,
    },
    candidate: {
      runtimeBytes: cand.runtimeBytes,
      packBytes: cand.packBytes,
      executableBytes: cand.executableBytes,
      totalDistributionBytes: cand.totalBytes,
      embeddedPackBytes: cand.embeddedPackBytes,
      splitPackBytes: cand.splitPackBytes,
    },
    runtimeDeltaBytes,
    runtimeDeltaPct: relativeDeltaPct(base.runtimeBytes, cand.runtimeBytes),
    runtimeReductionPct: reductionPct(base.runtimeBytes, cand.runtimeBytes),
    packDeltaBytes,
    executableDeltaBytes,
    totalDistributionDeltaBytes: totalDeltaBytes,
    totalDistributionDeltaPct: relativeDeltaPct(base.totalBytes, cand.totalBytes),
    totalDistributionReductionPct: reductionPct(base.totalBytes, cand.totalBytes),
    wholeSmaller: totalDeltaBytes < 0,
    movedAssetBytes: totalDeltaBytes - runtimeDeltaBytes > 0 ? totalDeltaBytes - runtimeDeltaBytes : 0,
    met50PctRuntimeObjective: reductionPct(base.runtimeBytes, cand.runtimeBytes) >= 50,
  };
}

function compareCompleteDistribution(platformId, baselineVariant, candidateVariant, baseline, candidate) {
  const installedDeltaBytes = candidate.totalInstalledBytes - baseline.totalInstalledBytes;
  const compressedProxyDeltaBytes = candidate.compressedDownloadProxyBytes - baseline.compressedDownloadProxyBytes;
  return {
    platform: platformId,
    baselineVariant,
    candidateVariant,
    baseline: {
      totalInstalledBytes: baseline.totalInstalledBytes,
      executableBytes: baseline.executableBytes,
      splitPackBytes: baseline.splitPackBytes,
      ancillaryBytes: baseline.ancillaryBytes,
      compressedDownloadProxyBytes: baseline.compressedDownloadProxyBytes,
    },
    candidate: {
      totalInstalledBytes: candidate.totalInstalledBytes,
      executableBytes: candidate.executableBytes,
      splitPackBytes: candidate.splitPackBytes,
      ancillaryBytes: candidate.ancillaryBytes,
      compressedDownloadProxyBytes: candidate.compressedDownloadProxyBytes,
    },
    installedDeltaBytes,
    installedDeltaPct: relativeDeltaPct(baseline.totalInstalledBytes, candidate.totalInstalledBytes),
    installedReductionPct: reductionPct(baseline.totalInstalledBytes, candidate.totalInstalledBytes),
    installedSmaller: installedDeltaBytes < 0,
    compressedProxyDeltaBytes,
    compressedProxyDeltaPct: relativeDeltaPct(baseline.compressedDownloadProxyBytes, candidate.compressedDownloadProxyBytes),
    compressedProxyReductionPct: reductionPct(baseline.compressedDownloadProxyBytes, candidate.compressedDownloadProxyBytes),
    compressedProxySmaller: compressedProxyDeltaBytes < 0,
    bothSmaller: installedDeltaBytes < 0 && compressedProxyDeltaBytes < 0,
    executableDeltaBytes: candidate.executableBytes - baseline.executableBytes,
    splitPackDeltaBytes: candidate.splitPackBytes - baseline.splitPackBytes,
    ancillaryDeltaBytes: candidate.ancillaryBytes - baseline.ancillaryBytes,
  };
}

function summarizeCompleteVariant(measurement) {
  return {
    totalInstalledBytes: measurement.totalInstalledBytes,
    executableBytes: measurement.executableBytes,
    splitPackBytes: measurement.splitPackBytes,
    ancillaryBytes: measurement.ancillaryBytes,
    ancillary: measurement.ancillary,
    ancillaryFileCount: measurement.ancillaryFileCount,
    fileCount: measurement.fileCount,
    files: measurement.files,
    ancillaryFiles: measurement.ancillaryFiles,
    compressedDownloadProxyBytes: measurement.compressedDownloadProxyBytes,
    compressedDownloadProxy: measurement.compressedDownloadProxy,
  };
}

function validateFixtureRows(platformId, raw, platformIdInfo, evidence, errors, selectedFixtures) {
  const info = platformIdInfo;
  if (!Array.isArray(raw)) {
    errors.push("apps/fixtures.json: must be a JSON array");
    return { fixtures: {}, hooksConsistent: false, hookValue: null, measurements: { detected: false, present: 0, missing: [] } };
  }
  const hasAnyDistributionMeasurement = raw.some((row) => isObject(row) &&
    Object.prototype.hasOwnProperty.call(row, "distributionSize"));
  const rowsByPair = new Map();
  for (let i = 0; i < raw.length; i += 1) {
    const row = raw[i];
    if (!isObject(row)) {
      errors.push(`apps/fixtures.json: entry ${i} must be an object`);
      continue;
    }
    const name = row.name;
    const variant = row.variant;
    if (typeof name !== "string" || !FIXTURES.includes(name)) {
      errors.push(`apps/fixtures.json: entry ${i} has unknown fixture name ${JSON.stringify(name)}`);
      continue;
    }
    if (typeof variant !== "string" || !VARIANTS.includes(variant)) {
      errors.push(`apps/fixtures.json: ${name} has unknown variant ${JSON.stringify(variant)}`);
      continue;
    }
    const key = `${name}\u0000${variant}`;
    if (rowsByPair.has(key)) errors.push(`apps/fixtures.json: duplicate ${name} ${variant} entry`);
    else rowsByPair.set(key, row);
  }
  const hookValues = new Set();
  const normalized = {};
  const measurementMissing = [];
  let measurementPresent = 0;
  for (const name of selectedFixtures) {
    normalized[name] = { variants: {}, comparisons: {} };
    for (const variant of VARIANTS) {
      const row = rowsByPair.get(`${name}\u0000${variant}`);
      if (!row) {
        errors.push(`apps/fixtures.json: missing ${name} ${variant} entry`);
        continue;
      }
      const label = `${name} ${variant}`;
      const rowErrors = [];
      const checkRow = (condition, message) => check(condition, rowErrors, message);
      checkRow(typeof row.hooks === "boolean", "hooks must be boolean");
      if (typeof row.hooks === "boolean") hookValues.add(row.hooks);
      checkRow(typeof row.binary === "string" && row.binary.length > 0, "binary path is missing");
      checkRow(typeof row.pack === "string" && row.pack.length > 0, "pack path is missing");
      checkRow(row.bundlePack === null || (typeof row.bundlePack === "string" && row.bundlePack.length > 0),
        "bundlePack must be null or a path string");
      checkRow(isDigest(row.input), "input digest is invalid");
      checkRow(isDigest(row.templateSha256), "templateSha256 is invalid");
      checkRow(isPositiveBytes(row.runtimeBytes), "runtimeBytes is invalid");
      checkRow(isPositiveBytes(row.packBytes), "packBytes is invalid");
      checkRow(isPositiveBytes(row.wholeExecutableBytes), "wholeExecutableBytes is invalid");
      checkRow(isPositiveBytes(row.outputBytes), "outputBytes is invalid");
      checkRow(isDigest(row.executableSha256), "executableSha256 is invalid");
      checkRow(isDigest(row.packSha256), "packSha256 is invalid");
      checkRow(typeof row.compiled === "boolean", "compiled must be boolean");
      const expectedCompiled = variant === "C" && name !== "shell";
      checkRow(row.compiled === expectedCompiled, `compiled ${JSON.stringify(row.compiled)} disagrees with expected ${expectedCompiled}`);
      const role = variant === "A" ? "reference" : "compact";
      const expectedArtifact = evidence?.artifacts?.[role] ?? null;
      if (!expectedArtifact) {
        rowErrors.push(`cannot bind ${role} artifact evidence because evidence is invalid`);
      } else {
        checkRow(row.templateSha256 === expectedArtifact.sha256,
          `templateSha256 does not match ${role} artifact SHA-256`);
        checkRow(row.runtimeBytes === expectedArtifact.size,
          `runtimeBytes ${row.runtimeBytes} does not match ${role} artifact size ${expectedArtifact.size}`);
      }
      const mac = info.packaging === "macos-app-bundle-split-pack";
      if (mac) {
        checkRow(typeof row.bundlePack === "string" &&
          row.bundlePack.replaceAll("\\", "/").endsWith("/Contents/Resources/app.oxpak"),
          "macOS bundlePack must point to Contents/Resources/app.oxpak");
        checkRow(typeof row.binary === "string" &&
          row.binary.replaceAll("\\", "/").includes(".app/Contents/MacOS/"),
          "macOS binary must be inside .app/Contents/MacOS");
        checkRow(typeof row.bundlePack === "string" && row.bundlePack !== row.pack,
          "macOS split bundle pack must be distinct from the standalone pack");
      } else {
        checkRow(row.bundlePack === null, "non-macOS bundlePack must be null");
      }
      if (isPositiveBytes(row.runtimeBytes) && isPositiveBytes(row.packBytes) &&
          isPositiveBytes(row.wholeExecutableBytes) && isPositiveBytes(row.outputBytes)) {
        if (mac) {
          checkRow(row.outputBytes === row.runtimeBytes + row.packBytes,
            `macOS outputBytes ${row.outputBytes} must equal runtimeBytes + packBytes ${row.runtimeBytes + row.packBytes}`);
          checkRow(row.wholeExecutableBytes >= row.runtimeBytes,
            `macOS wholeExecutableBytes ${row.wholeExecutableBytes} is smaller than runtimeBytes ${row.runtimeBytes}`);
        } else {
          checkRow(row.outputBytes === row.wholeExecutableBytes,
            `outputBytes ${row.outputBytes} must equal wholeExecutableBytes ${row.wholeExecutableBytes} for single-file distribution`);
          checkRow(row.wholeExecutableBytes >= row.runtimeBytes + row.packBytes,
            `wholeExecutableBytes ${row.wholeExecutableBytes} is smaller than runtimeBytes + packBytes ${row.runtimeBytes + row.packBytes}`);
        }
      }
      let distributionValidation = null;
      if (hasAnyDistributionMeasurement) {
        if (!isObject(row.distributionSize)) {
          rowErrors.push("distributionSize measurement is missing");
          measurementMissing.push({ platform: platformId, fixture: name, variant });
        } else {
          distributionValidation = validateDistributionMeasurement(row.distributionSize, { platform: platformId, row });
          for (const message of distributionValidation.errors) rowErrors.push(message);
          if (distributionValidation.ok) measurementPresent += 1;
          if (Object.prototype.hasOwnProperty.call(row, "installedDistributionBytes") &&
              row.installedDistributionBytes !== row.distributionSize.totalInstalledBytes) {
            rowErrors.push("installedDistributionBytes does not match distributionSize.totalInstalledBytes");
          }
          if (Object.prototype.hasOwnProperty.call(row, "compressedDownloadProxyBytes") &&
              row.compressedDownloadProxyBytes !== row.distributionSize.compressedDownloadProxyBytes) {
            rowErrors.push("compressedDownloadProxyBytes does not match distributionSize.compressedDownloadProxyBytes");
          }
        }
      }
      if (rowErrors.length > 0) {
        for (const message of rowErrors) errors.push(`apps/fixtures.json ${label}: ${message}`);
      }
      const baseRow = {
        variant,
        name,
        hooks: typeof row.hooks === "boolean" ? row.hooks : null,
        inputSha256: isDigest(row.input) ? row.input : null,
        templateSha256: isDigest(row.templateSha256) ? row.templateSha256 : null,
        compiled: typeof row.compiled === "boolean" ? row.compiled : null,
        runtimeBytes: isPositiveBytes(row.runtimeBytes) ? row.runtimeBytes : null,
        packBytes: isPositiveBytes(row.packBytes) ? row.packBytes : null,
        wholeExecutableBytes: isPositiveBytes(row.wholeExecutableBytes) ? row.wholeExecutableBytes : null,
        outputBytes: isPositiveBytes(row.outputBytes) ? row.outputBytes : null,
        executableSha256: isDigest(row.executableSha256) ? row.executableSha256 : null,
        packSha256: isDigest(row.packSha256) ? row.packSha256 : null,
      };
      if (rowErrors.length === 0) {
        baseRow.distribution = distributionFor(platformId, baseRow);
      }
      if (hasAnyDistributionMeasurement && distributionValidation?.ok) {
        baseRow.distributionSize = row.distributionSize;
      }
      normalized[name].variants[variant] = baseRow;
    }
    const variants = normalized[name].variants;
    if (variants.A && variants.B && variants.C) {
      if (new Set([variants.A.inputSha256, variants.B.inputSha256, variants.C.inputSha256]).size !== 1) {
        errors.push(`apps/fixtures.json ${name}: web input digest differs between variants`);
      }
      if (variants.A.hooks !== variants.B.hooks || variants.A.hooks !== variants.C.hooks) {
        errors.push(`apps/fixtures.json ${name}: hooks flag differs between variants`);
      }
      if (variants.A.packBytes !== variants.B.packBytes || variants.A.packSha256 !== variants.B.packSha256) {
        errors.push(`apps/fixtures.json ${name}: source pack differs between V8 and compact source variants`);
      }
      if (variants.B.compiled === false && variants.C.compiled === false) {
        for (const field of ["runtimeBytes", "packBytes", "wholeExecutableBytes", "outputBytes", "executableSha256", "packSha256"]) {
          if (variants.B[field] !== variants.C[field]) {
            errors.push(`apps/fixtures.json ${name}: un-compiled B/C variant field ${field} differs`);
          }
        }
      } else if (variants.B.compiled === false && variants.C.compiled === true) {
        if (!(variants.C.packBytes > variants.B.packBytes)) {
          errors.push(`apps/fixtures.json ${name}: compiled C packBytes ${variants.C.packBytes} is not larger than B ${variants.B.packBytes}`);
        }
        if (variants.C.runtimeBytes !== variants.B.runtimeBytes) {
          errors.push(`apps/fixtures.json ${name}: compiled C runtimeBytes differs from B`);
        }
      }
      if (variants.A.distribution && variants.B.distribution && variants.C.distribution) {
        normalized[name].comparisons["A->B"] = compareVariants(platformId, variants.A, variants.B);
        normalized[name].comparisons["A->C"] = compareVariants(platformId, variants.A, variants.C);
        normalized[name].comparisons["B->C"] = compareVariants(platformId, variants.B, variants.C);
      }
    }
  }
  if (hookValues.size > 1) {
    errors.push("apps/fixtures.json: hooks flag is not consistent across fixture rows");
  }
  return {
    fixtures: normalized,
    hooksConsistent: hookValues.size <= 1,
    hookValue: hookValues.size === 1 ? [...hookValues][0] : null,
    measurements: {
      detected: hasAnyDistributionMeasurement,
      present: measurementPresent,
      missing: measurementMissing,
    },
  };
}

/**
 * Validates the three platform directories and builds the sanitized size report.
 * Returns the report even when validation or the size gate fails; callers can
 * inspect `gate.status`, `gate.reasons` and per-platform errors.
 */
export function buildDesktopSizeReport(options = {}) {
  const evidenceDir = path.resolve(options.evidenceDir ?? path.join(REPO_ROOT, "target/aot/gates"));
  const repoRoot = path.resolve(options.repoRoot ?? REPO_ROOT);
  const platforms = parseList(options.platforms, PLATFORMS, "platforms");
  const fixtures = parseList(options.fixtures, FIXTURES, "fixtures");
  for (const platform of platforms) {
    if (!PLATFORM_INFO[platform]) {
      throw new DesktopSizeError("BAD_ARGUMENT", `unsupported platform ${JSON.stringify(platform)} (expected ${PLATFORMS.join(", ")})`);
    }
  }
  for (const fixture of fixtures) {
    if (!FIXTURES.includes(fixture)) {
      throw new DesktopSizeError("BAD_ARGUMENT", `unsupported fixture ${JSON.stringify(fixture)} (expected ${FIXTURES.join(", ")})`);
    }
  }
  if (!fs.existsSync(evidenceDir) || !fs.statSync(evidenceDir).isDirectory()) {
    throw new DesktopSizeError("MISSING_DIR", `evidence directory not found: ${evidenceDir}`);
  }
  const globalErrors = [];
  const platformErrors = {};
  const platformEvidence = {};
  const inputDigests = {};
  const evidenceReports = {};
  for (const platformId of platforms) {
    const dir = path.join(evidenceDir, platformId);
    const errors = [];
    platformErrors[platformId] = errors;
    if (!fs.existsSync(dir) || !fs.statSync(dir).isDirectory()) {
      errors.push(`platform directory ${platformId} is missing`);
      inputDigests[platformId] = { evidence: null, fixtures: null, installation: null };
      continue;
    }
    const evidenceInput = readJsonInput(path.join(dir, "evidence.json"), "evidence.json", errors);
    inputDigests[platformId] = {
      evidence: evidenceInput ? { sha256: evidenceInput.sha256, size: evidenceInput.size } : null,
      fixtures: null,
      installation: null,
    };
    if (evidenceInput) {
      platformEvidence[platformId] = validateEvidence(evidenceInput.data, platformId, errors);
      evidenceReports[platformId] = platformEvidence[platformId];
    }
  }
  const lockfiles = normalizeLockfiles(platformEvidence, platformErrors, repoRoot, globalErrors, inputDigests);

  // Cross-platform provenance consistency.
  const loaded = platforms.filter((id) => platformEvidence[id]);
  const revisions = new Set(loaded.map((id) => platformEvidence[id].source.gitRevision));
  if (revisions.size > 1) globalErrors.push(`provenance: platforms disagree on git revision (${[...revisions].join(", ")})`);
  const repositories = new Set(loaded.map((id) => platformEvidence[id].source.repository));
  if (repositories.size > 1) globalErrors.push(`provenance: platforms disagree on source repository (${[...repositories].join(", ")})`);
  for (const key of ["node", "rustc", "cargo"]) {
    const values = new Set(loaded.map((id) => platformEvidence[id].toolchain[key]));
    if (values.size > 1) globalErrors.push(`provenance: platforms disagree on ${key} version (${[...values].join(", ")})`);
  }
  const profiles = new Set(loaded.map((id) => platformEvidence[id].build.profile));
  if (profiles.size > 1) globalErrors.push(`provenance: platforms disagree on build profile (${[...profiles].join(", ")})`);
  for (const lockName of REQUIRED_LOCKFILES) {
    const entry = lockfiles[lockName];
    if (!entry) continue;
    const canonical = new Set(Object.values(entry.platforms).map((p) => p.rawSha256 && p.lineEnding ? entry.canonicalSha256 : null).filter(Boolean));
    if (canonical.size > 1) globalErrors.push(`provenance: ${lockName} canonical digests differ`);
  }

  const platformsReport = {};
  const requiredFixtures = [...fixtures];
  const platformGateSummary = {};
  const platformMeasurementInfo = {};
  for (const platformId of platforms) {
    const info = PLATFORM_INFO[platformId];
    const errors = platformErrors[platformId];
    const srcDir = path.join(evidenceDir, platformId);
    let fixturesRaw = null;
    let installerRaw = null;
    if (fs.existsSync(srcDir) && fs.statSync(srcDir).isDirectory()) {
      const fixturesInput = readJsonInput(path.join(srcDir, "apps", "fixtures.json"), "apps/fixtures.json", errors);
      if (fixturesInput) {
        fixturesRaw = fixturesInput.data;
        inputDigests[platformId].fixtures = { sha256: fixturesInput.sha256, size: fixturesInput.size };
      }
      const installerInput = readJsonInput(path.join(srcDir, "installation.json"), "installation.json", errors);
      if (installerInput) {
        installerRaw = installerInput.data;
        inputDigests[platformId].installation = { sha256: installerInput.sha256, size: installerInput.size };
      }
    }
    const evidence = platformEvidence[platformId] ?? null;
    const compactSha = evidence?.artifacts?.compact?.sha256 ?? null;
    const fixtureResult = fixturesRaw !== null
      ? validateFixtureRows(platformId, fixturesRaw, info, evidence, errors, fixtures)
      : { fixtures: {}, hooksConsistent: false, hookValue: null, measurements: { detected: false, present: 0, missing: [] } };
    platformMeasurementInfo[platformId] = fixtureResult.measurements ?? { detected: false, present: 0, missing: [] };
    // Filter to the selected fixture scope while rejecting invalid required rows.
    const selectedFixtures = {};
    for (const fixtureName of fixtures) {
      if (fixtureResult.fixtures[fixtureName]) selectedFixtures[fixtureName] = fixtureResult.fixtures[fixtureName];
      else selectedFixtures[fixtureName] = { variants: {}, comparisons: {} };
    }
    const installer = validateInstaller(installerRaw, platformId, compactSha, errors);
    // If evidence failed, lockfile/platform errors were already appended above.
    const validationOk = errors.length === 0;
    const comparisonEntries = {};
    let allSmaller = validationOk;
    for (const fixtureName of fixtures) {
      const comparison = selectedFixtures[fixtureName]?.comparisons?.["A->C"] ?? null;
      if (!comparison) allSmaller = false;
      comparisonEntries[fixtureName] = comparison;
      if (!comparison || comparison.wholeSmaller !== true) allSmaller = false;
    }
    const excalidrawComparison = comparisonEntries.excalidraw ?? null;
    const platformGateReasons = [];
    if (!validationOk) platformGateReasons.push(...errors);
    for (const fixtureName of fixtures) {
      const comparison = comparisonEntries[fixtureName];
      if (!comparison) continue;
      if (comparison.wholeSmaller !== true) {
        platformGateReasons.push(`${fixtureName}: complete distribution is not smaller (${comparison.totalDistributionDeltaBytes} bytes)`);
      }
    }
    const metadataHooks = fixtureResult.hookValue;
    const platformReport = {
      platform: platformId,
      packaging: info.packaging,
      host: evidence?.host ?? null,
      fixtures: selectedFixtures,
      comparisons: {
        "A->C": Object.fromEntries(fixtures.map((name) => [name, comparisonEntries[name]])),
        byFixture: Object.fromEntries(fixtures.map((name) => [name, selectedFixtures[name]?.comparisons ?? {}])),
      },
      installer,
      evidence: evidence ? {
        schema: evidence.schema,
        ok: evidence.schema === "oxreact-aot-release-evidence/1" && validationOk,
        artifacts: evidence.artifacts,
        build: evidence.build,
        toolchain: evidence.toolchain,
        developerHooks: metadataHooks,
      } : null,
      inputs: inputDigests[platformId],
      validation: {
        ok: validationOk,
        errors: [...errors],
        warnings: installer?.warnings ?? [],
      },
      gate: {
        scope: "size",
        status: validationOk && allSmaller ? "pass" : "fail",
        validation: validationOk ? "pass" : "fail",
        allFixturesSmaller: allSmaller,
        requiredFixtures,
        runtimeReductionPct: excalidrawComparison?.runtimeReductionPct ?? null,
        totalDistributionReductionPct: excalidrawComparison?.totalDistributionReductionPct ?? null,
        met50PctRuntimeObjective: excalidrawComparison?.met50PctRuntimeObjective ?? null,
        reasons: [...new Set(platformGateReasons)],
      },
    };
    platformsReport[platformId] = platformReport;
    platformGateSummary[platformId] = platformReport.gate;
  }

  const validationOk = globalErrors.length === 0 && platforms.every((id) => platformsReport[id]?.validation?.ok === true);
  const allFixturesSmaller = platforms.every((id) => platformsReport[id]?.gate?.allFixturesSmaller === true);
  const gateReasons = [...globalErrors];
  for (const platformId of platforms) {
    if (!platformsReport[platformId]) {
      gateReasons.push(`${platformId}: platform report missing`);
      continue;
    }
    for (const error of platformsReport[platformId].validation.errors) gateReasons.push(`${platformId}: ${error}`);
    for (const reason of platformsReport[platformId].gate.reasons) {
      if (!reason.startsWith(platformId)) gateReasons.push(`${platformId}: ${reason}`);
    }
  }
  for (const extraPlatform of Object.keys(platformEvidence)) {
    if (!platforms.includes(extraPlatform)) continue;
  }
  for (const [platformId, platform] of Object.entries(platformsReport)) {
    for (const fixtureName of fixtures) {
      const comparison = platform.comparisons["A->C"][fixtureName];
      if (!comparison || comparison.wholeSmaller !== true) {
        const message = `${platformId}/${fixtureName}: complete distribution is not smaller`;
        if (!gateReasons.includes(message)) gateReasons.push(message);
      }
    }
  }
  const provenanceOk = globalErrors.length === 0;
  const installerOk = platforms.every((id) => {
    const installer = platformsReport[id]?.installer;
    if (!installer) return false;
    return installer.matchesCompactTemplate === true &&
      installer.kind === PLATFORM_INFO[id].installerKind &&
      installer.target === PLATFORM_INFO[id].target &&
      installer.ephemeralOnly === true && installer.developerHooks === true && installer.offline === true &&
      installer.releases.length === 2;
  });
  const anyCompleteMeasurements = platforms.some((id) => platformMeasurementInfo[id]?.detected === true);
  let completeDistribution = null;
  if (anyCompleteMeasurements || options.explainMissing === true) {
    const completePlatforms = {};
    const allMissingMeasurements = [];
    for (const platformId of platforms) {
      const platform = platformsReport[platformId];
      const validation = platform?.validation?.ok === true;
      const platformErrors = [...(platform?.validation?.errors ?? [])];
      const completeFixtures = {};
      const platformReasons = [];
      if (!validation) platformReasons.push(...platformErrors);
      for (const fixtureName of fixtures) {
        const fixture = platform?.fixtures?.[fixtureName] ?? { variants: {}, comparisons: {} };
        const measurements = {};
        const summaryVariants = {};
        for (const variant of VARIANTS) {
          const measurement = fixture.variants?.[variant]?.distributionSize;
          if (isObject(measurement)) {
            measurements[variant] = measurement;
            summaryVariants[variant] = summarizeCompleteVariant(measurement);
          } else {
            summaryVariants[variant] = null;
            allMissingMeasurements.push({ platform: platformId, fixture: fixtureName, variant });
          }
        }
        const comparisons = {};
        for (const [baselineVariant, candidateVariant] of [["A", "B"], ["A", "C"], ["B", "C"]]) {
          const baseline = measurements[baselineVariant];
          const candidate = measurements[candidateVariant];
          if (isObject(baseline) && isObject(candidate)) {
            comparisons[`${baselineVariant}->${candidateVariant}`] =
              compareCompleteDistribution(platformId, baselineVariant, candidateVariant, baseline, candidate);
          }
        }
        const primary = comparisons["A->C"] ?? null;
        const fixtureReasons = [];
        if (!primary) fixtureReasons.push(`${fixtureName}: complete installed/compressed distribution measurement is missing`);
        else {
          if (!primary.installedSmaller) {
            fixtureReasons.push(`${fixtureName}: complete installed distribution is not smaller (${primary.installedDeltaBytes} bytes)`);
          }
          if (!primary.compressedProxySmaller) {
            fixtureReasons.push(`${fixtureName}: compressed download proxy is not smaller (${primary.compressedProxyDeltaBytes} bytes)`);
          }
        }
        const fixturePass = validation && primary?.bothSmaller === true;
        if (!fixturePass) platformReasons.push(...fixtureReasons);
        completeFixtures[fixtureName] = {
          variants: summaryVariants,
          comparisons,
          gate: {
            scope: "complete-installed-and-compressed-proxy",
            status: fixturePass ? "pass" : "fail",
            installedSmaller: primary?.installedSmaller ?? null,
            compressedProxySmaller: primary?.compressedProxySmaller ?? null,
            bothSmaller: primary?.bothSmaller ?? null,
            installedDeltaBytes: primary?.installedDeltaBytes ?? null,
            installedReductionPct: primary?.installedReductionPct ?? null,
            compressedProxyDeltaBytes: primary?.compressedProxyDeltaBytes ?? null,
            compressedProxyReductionPct: primary?.compressedProxyReductionPct ?? null,
            reasons: [...new Set(fixtureReasons)],
          },
        };
      }
      const requiredComparisons = fixtures.map((name) => completeFixtures[name]?.comparisons?.["A->C"] ?? null);
      const allInstalledSmaller = requiredComparisons.length > 0 &&
        requiredComparisons.every((entry) => entry?.installedSmaller === true);
      const allCompressedProxySmaller = requiredComparisons.length > 0 &&
        requiredComparisons.every((entry) => entry?.compressedProxySmaller === true);
      const platformMissing = allMissingMeasurements.filter((entry) => entry.platform === platformId);
      const platformPass = validation && allInstalledSmaller && allCompressedProxySmaller && platformMissing.length === 0;
      if (!platformPass && platformReasons.length === 0) {
        platformReasons.push("complete installed/compressed distribution measurements are incomplete or invalid");
      }
      completePlatforms[platformId] = {
        platform: platformId,
        packaging: platform?.packaging ?? PLATFORM_INFO[platformId].packaging,
        fixtures: completeFixtures,
        gate: {
          scope: "complete-installed-and-compressed-proxy",
          status: platformPass ? "pass" : "fail",
          measured: platformMissing.length === 0,
          validation: validation ? "pass" : "fail",
          allFixturesInstalledSmaller: allInstalledSmaller,
          allFixturesCompressedProxySmaller: allCompressedProxySmaller,
          requiredFixtures: [...fixtures],
          missingMeasurements: platformMissing,
          reasons: [...new Set(platformReasons)],
        },
      };
    }
    const completeReasons = [];
    for (const missing of allMissingMeasurements) {
      completeReasons.push(`${missing.platform}/${missing.fixture} ${missing.variant}: complete distribution measurement is missing`);
    }
    for (const platformId of platforms) {
      if (completePlatforms[platformId]?.gate?.status !== "pass") {
        for (const reason of completePlatforms[platformId]?.gate?.reasons ?? []) {
          if (!completeReasons.includes(`${platformId}: ${reason}`)) completeReasons.push(`${platformId}: ${reason}`);
        }
      }
    }
    const completeMeasured = allMissingMeasurements.length === 0 && anyCompleteMeasurements;
    const completePass = validationOk && completeMeasured && platforms.every((id) => completePlatforms[id]?.gate?.status === "pass");
    if (!completePass && allMissingMeasurements.length === 0 && completeReasons.length === 0) {
      completeReasons.push("complete installed/compressed distribution evidence is incomplete or invalid");
    }
    completeDistribution = {
      schema: "oxreact-aot-desktop-complete-distribution/1",
      scope: "m0-m8-complete-installed-and-compressed-distribution",
      measured: completeMeasured,
      historicalMeasurementAvailable: anyCompleteMeasurements,
      missingMeasurements: allMissingMeasurements,
      explanation: completeMeasured
        ? "Complete installed distribution sizes include every regular file in each actual output (executable, split macOS pack and ancillary bundle metadata/resources), and compressedDownloadProxyBytes is a deterministic deflateRawSync(level=1) proxy named as such, not an installer/archive download size."
        : anyCompleteMeasurements
          ? "One or more apps/fixtures.json rows are missing valid distributionSize measurements or compressedDownloadProxyBytes; complete installed/compressed distribution evidence is incomplete. Re-run scripts/aot/fixtures.mjs (or supply measured fixture records with distributionSize) for every fixture variant."
          : "Historical apps/fixtures.json records do not include distributionSize measurements or compressedDownloadProxyBytes. Re-run scripts/aot/fixtures.mjs on each platform (or supply measured fixture records with distributionSize) to measure complete installed distributions including macOS ancillary bundle files and the deterministic compressed download proxy.",
      platforms: completePlatforms,
      gate: {
        scope: "m0-m8-complete-installed-and-compressed-distribution",
        status: completePass ? "pass" : "fail",
        measured: completeMeasured,
        requiredPlatforms: [...platforms],
        requiredFixtures: [...fixtures],
        reasons: [...new Set(completeReasons)],
        platforms: Object.fromEntries(platforms.map((id) => [id, completePlatforms[id]?.gate ?? null])),
      },
    };
    if (anyCompleteMeasurements) {
      for (const platformId of platforms) {
        platformsReport[platformId].completeDistributionGate = completePlatforms[platformId]?.gate ?? null;
      }
    }
  }
  const completeStatusPass = completeDistribution === null || !anyCompleteMeasurements
    ? true
    : completeDistribution.gate.status === "pass";
  const effectiveAllFixturesSmaller = allFixturesSmaller && completeStatusPass;
  const status = validationOk && effectiveAllFixturesSmaller && installerOk ? "pass" : "fail";
  const reasons = [...new Set(gateReasons)];
  if (!installerOk && validationOk) reasons.push("one or more installer provenance/size records are missing or invalid");
  if (anyCompleteMeasurements && completeDistribution) {
    for (const reason of completeDistribution.gate.reasons) {
      if (!reasons.includes(reason)) reasons.push(reason);
    }
    if (!completeStatusPass && reasons.length === 0) {
      reasons.push("complete installed/compressed distribution gate did not pass");
    }
  }
  const met50Values = platforms.map((id) => platformsReport[id]?.gate?.met50PctRuntimeObjective ?? null);
  const met50 = met50Values.every((value) => value === true) ? true
    : met50Values.some((value) => value === false) ? false : null;
  const provenance = {
    ok: provenanceOk,
    gitRevision: revisions.size === 1 ? [...revisions][0] : null,
    repository: repositories.size === 1 ? [...repositories][0] : null,
    toolchain: loaded.length > 0 ? platformEvidence[loaded[0]].toolchain : null,
    buildProfile: profiles.size === 1 ? [...profiles][0] : null,
    buildCommands: loaded.length > 0 ? platformEvidence[loaded[0]].build.expectedCommands : null,
    lockfiles,
    platforms: Object.fromEntries(loaded.map((id) => [id, {
      schema: platformEvidence[id].schema,
      host: platformEvidence[id].host,
      compact: platformEvidence[id].artifacts.compact,
      reference: platformEvidence[id].artifacts.reference,
      inputs: inputDigests[id],
    }])),
    errors: [...globalErrors],
  };
  const summary = {
    platformCount: platforms.length,
    fixtureCount: fixtures.length,
    variantCount: VARIANTS.length,
    fixtureRuns: Object.values(platformsReport).reduce(
      (count, platform) => count + Object.values(platform.fixtures).reduce((sum, fixture) => sum + Object.keys(fixture.variants).length, 0),
      0,
    ),
    requiredPlatforms: [...platforms],
    requiredFixtures: [...fixtures],
    platforms: platformGateSummary,
    allFixturesSmaller,
    allPlatformsValid: platforms.every((id) => platformsReport[id]?.validation?.ok === true),
    installers: Object.fromEntries(platforms.map((id) => [id, platformsReport[id]?.installer ? {
      kind: platformsReport[id].installer.kind,
      target: platformsReport[id].installer.target,
      templateSha256: platformsReport[id].installer.templateSha256,
      releases: platformsReport[id].installer.releases,
      delta: platformsReport[id].installer.delta,
    } : null])),
    sizeObjective50: {
      targetPct: 50,
      reportedSeparately: true,
      met: met50,
      byPlatform: Object.fromEntries(platforms.map((id) => [id, {
        runtimeReductionPct: platformsReport[id]?.gate?.runtimeReductionPct ?? null,
        totalDistributionReductionPct: platformsReport[id]?.gate?.totalDistributionReductionPct ?? null,
        met: platformsReport[id]?.gate?.met50PctRuntimeObjective ?? null,
      }])),
    },
  };
  if (anyCompleteMeasurements && completeDistribution) {
    summary.completeDistribution = {
      measured: completeDistribution.measured,
      status: completeDistribution.gate.status,
      allFixturesInstalledSmaller: completeDistribution.gate.platforms !== undefined &&
        platforms.every((id) => completeDistribution.gate.platforms[id]?.allFixturesInstalledSmaller === true),
      allFixturesCompressedProxySmaller: platforms.every((id) =>
        completeDistribution.gate.platforms[id]?.allFixturesCompressedProxySmaller === true),
      platforms: Object.fromEntries(platforms.map((id) => [id, {
        status: completeDistribution.platforms[id]?.gate?.status ?? "fail",
        allFixturesInstalledSmaller: completeDistribution.platforms[id]?.gate?.allFixturesInstalledSmaller ?? false,
        allFixturesCompressedProxySmaller: completeDistribution.platforms[id]?.gate?.allFixturesCompressedProxySmaller ?? false,
      }])),
    };
  }
  const gate = {
    scope: "m8-size-evidence",
    status,
    validation: validationOk ? "pass" : "fail",
    provenance: provenanceOk ? "pass" : "fail",
    size: effectiveAllFixturesSmaller ? "pass" : "fail",
    installerProvenance: installerOk ? "pass" : "fail",
    requiredPlatforms: [...platforms],
    requiredFixtures: [...fixtures],
    met50PctRuntimeObjective: met50,
    reasons,
    platforms: platformGateSummary,
  };
  if (anyCompleteMeasurements && completeDistribution) {
    gate.completeDistribution = completeDistribution.gate.status;
  }
  const historicalResidualLimits = [
    "macOS app bundles store the pack at Contents/Resources/app.oxpak; apps/fixtures.json records the executable and standalone split pack sizes but not Info.plist, PkgInfo, _CodeSignature or other bundle metadata, so totalDistributionBytes sums the measured executable and split pack and excludes unmeasured metadata from both comparison sides.",
    "Installer rehearse sizes come from ephemeral developer-hooks offline runs without production signing; launch/update claims in installation.json and packaged launch results are recorded separately and are not used as size evidence or size gate failures.",
    "This report evaluates size evidence only; compatibility, performance, signing, publishing and rollback gates are independent.",
  ];
  const residualLimits = anyCompleteMeasurements
    ? [
      "Complete installed distribution measurements include all regular files in each actual output: single-file executables plus macOS Contents/Info.plist, PkgInfo, _CodeSignature, THIRD_PARTY_NOTICES and other ancillary bundle files alongside the split Contents/Resources/app.oxpak pack. compressedDownloadProxyBytes is a deterministic deflateRawSync(level=1) proxy over the complete installed file set, named as a proxy rather than an installer/archive download size.",
      ...historicalResidualLimits.slice(1),
    ]
    : options.explainMissing === true
      ? [
        ...historicalResidualLimits,
        "Historical report compatibility: this legacy apps/fixtures.json has no distributionSize measurements; complete installed/compressed distribution measurements are missing and explained under completeDistribution.missingMeasurements. Re-run scripts/aot/fixtures.mjs on each platform or supply measured fixture records to populate them.",
      ]
      : historicalResidualLimits;
  const report = {
    schema: SCHEMA,
    kind: "desktop-size-report",
    scope: "m0-m8-cross-platform-size",
    sanitized: true,
    platforms: platformsReport,
    provenance,
    summary,
    gate,
    residualLimits,
  };
  if (completeDistribution !== null) report.completeDistribution = completeDistribution;
  return report;
}

function parseArgs(argv) {
  const opts = {
    evidenceDir: path.join(REPO_ROOT, "target/aot/gates"),
    repoRoot: REPO_ROOT,
    platforms: null,
    fixtures: null,
    out: null,
    explainMissing: false,
    help: false,
  };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--help" || arg === "-h") {
      opts.help = true;
      continue;
    }
    if (arg === "--explain-missing") {
      opts.explainMissing = true;
      continue;
    }
    if (!arg.startsWith("--")) throw new DesktopSizeError("BAD_ARGUMENT", `unexpected argument ${JSON.stringify(arg)}`);
    const eq = arg.indexOf("=");
    const name = eq === -1 ? arg.slice(2) : arg.slice(2, eq);
    const nextValue = () => {
      if (eq !== -1) return arg.slice(eq + 1);
      i += 1;
      if (i >= argv.length) throw new DesktopSizeError("BAD_ARGUMENT", `--${name} requires a value`);
      return argv[i];
    };
    switch (name) {
      case "evidence-dir": opts.evidenceDir = path.resolve(nextValue()); break;
      case "repo-root": opts.repoRoot = path.resolve(nextValue()); break;
      case "platforms": opts.platforms = nextValue(); break;
      case "fixtures": opts.fixtures = nextValue(); break;
      case "out": opts.out = path.resolve(nextValue()); break;
      default: throw new DesktopSizeError("BAD_ARGUMENT", `unknown option --${name}`);
    }
  }
  return opts;
}

const USAGE = `Usage: node scripts/aot/desktop-size.mjs [options]

Validate and compare cross-platform macOS/Windows/Linux AOT distribution sizes
from downloaded evidence directories (linux-x64, darwin-arm64, win32-x64).

Options:
  --evidence-dir PATH   Directory containing per-platform evidence.json,
                        apps/fixtures.json and installation.json
                        (default: target/aot/gates)
  --repo-root PATH      Checkout supplying canonical lockfiles (default: current
                        checkout; historical reports need an exact historical lock
                        snapshot, while drifted current locks are always rejected)
  --platforms A,B       Platforms to validate (default: linux-x64,darwin-arm64,win32-x64)
  --fixtures A,B        Fixture names to report (default: all six)
  --explain-missing     Keep the historical report compatible and explain
                        which complete installed/compressed distribution
                        measurements are absent from legacy fixture records
  --out PATH            Also write the sanitized JSON report to PATH
  --help                Show this help

Prints JSON on stdout. Exits nonzero when validation or the size gate fails.
`;

export function main(argv = process.argv.slice(2)) {
  const opts = parseArgs(argv);
  if (opts.help) {
    process.stdout.write(USAGE);
    return 0;
  }
  const report = buildDesktopSizeReport({
    evidenceDir: opts.evidenceDir,
    repoRoot: opts.repoRoot,
    platforms: opts.platforms,
    fixtures: opts.fixtures,
    explainMissing: opts.explainMissing,
  });
  const json = `${JSON.stringify(report, null, 2)}\n`;
  if (opts.out) {
    fs.mkdirSync(path.dirname(opts.out), { recursive: true });
    fs.writeFileSync(opts.out, json);
  }
  process.stdout.write(json);
  return report.gate.status === "pass" ? 0 : 1;
}

const invokedDirectly = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (invokedDirectly) {
  try {
    process.exitCode = main();
  } catch (error) {
    if (error instanceof DesktopSizeError) {
      process.stderr.write(`desktop-size: ${error.code}: ${error.message}\n`);
    } else {
      process.stderr.write(`desktop-size: UNEXPECTED: ${error?.stack ?? error}\n`);
    }
    process.exitCode = 1;
  }
}
