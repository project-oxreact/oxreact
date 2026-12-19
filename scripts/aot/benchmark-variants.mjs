// SPDX-License-Identifier: MIT
// Variant registry (A-F), pure-JS .oxpak trailer/manifest inspection,
// runtime descriptor probing, and fail-closed variant/pair verification.

import { execFileSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";

import {
  detectStrippedBinary,
  hostPlatformId,
  inspectRuntimePrefix,
  sha256File,
} from "./benchmark-env.mjs";

/** Deterministic JSON serialization with sorted object keys for descriptor hashing. */
export function canonicalJsonString(value) {
  if (value === null || typeof value !== "object") return JSON.stringify(value);
  if (Array.isArray(value)) return `[${value.map((v) => canonicalJsonString(v)).join(",")}]`;
  const keys = Object.keys(value).sort();
  return `{${keys.map((k) => `${JSON.stringify(k)}:${canonicalJsonString(value[k])}`).join(",")}}`;
}

export function canonicalJsonSha256(value) {
  if (value === null || value === undefined) return null;
  return crypto.createHash("sha256").update(canonicalJsonString(value)).digest("hex");
}

const TRAILER_MAGIC = Buffer.from("OXPACK\0\0", "ascii");
const TRAILER_SIZE = 32;
const TRAILER_VERSION = 1;
const TRAILER_ALIGN = 4096;

const OXPK_V1_MAGIC = Buffer.from([0x4f, 0x58, 0x50, 0x4b, 0x00, 0x01, 0x00, 0x00]);
const OXPK_V2_MAGIC = Buffer.from([0x4f, 0x58, 0x50, 0x4b, 0x00, 0x02, 0x00, 0x00]);
const PACK_HEADER_SIZE = 32;
const PACK_ENTRY_SIZE = 32;

export const VARIANTS = Object.freeze({
  A: Object.freeze({
    id: "A",
    name: "V8 baseline",
    changeFromPrevious: "Current V8 distribution",
    question: "What does the existing app cost?",
    expectedEngine: "v8",
    expectedRuntimeKind: "v8",
    bytecodePolicy: "forbidden",
    requiresDescriptor: false,
    requiresCapabilitySelection: false,
    requiresPrecalculation: false,
    requiresUiir: false,
  }),
  B: Object.freeze({
    id: "B",
    name: "Compact source",
    changeFromPrevious: "Compact engine, full host, source execution",
    question: "What changes with the engine alone?",
    expectedEngine: "compact",
    expectedRuntimeKind: "compact",
    bytecodePolicy: "forbidden",
    requiresDescriptor: true,
    requiresCapabilitySelection: false,
    requiresPrecalculation: false,
    requiresUiir: false,
  }),
  C: Object.freeze({
    id: "C",
    name: "Compact bytecode",
    changeFromPrevious: "B with precompiled bytecode",
    question: "What does precompilation save or add?",
    expectedEngine: "compact",
    expectedRuntimeKind: "compact",
    bytecodePolicy: "required",
    requiresDescriptor: true,
    requiresCapabilitySelection: false,
    requiresPrecalculation: false,
    requiresUiir: false,
  }),
  D: Object.freeze({
    id: "D",
    name: "Compact capability-selected",
    changeFromPrevious: "C with capability selection",
    question: "Which native modules disappear?",
    expectedEngine: "compact",
    expectedRuntimeKind: "compact",
    bytecodePolicy: "required",
    requiresDescriptor: true,
    requiresCapabilitySelection: true,
    requiresPrecalculation: false,
    requiresUiir: false,
  }),
  E: Object.freeze({
    id: "E",
    name: "Compact precalculated",
    changeFromPrevious: "D with precalculation",
    question: "How much application work remains?",
    expectedEngine: "compact",
    expectedRuntimeKind: "compact",
    bytecodePolicy: "required",
    requiresDescriptor: true,
    requiresCapabilitySelection: true,
    requiresPrecalculation: true,
    requiresUiir: false,
  }),
  F: Object.freeze({
    id: "F",
    name: "Compact UIIR",
    changeFromPrevious: "E with eligible UIIR optimizations",
    question: "Does template reuse improve actual interactions?",
    expectedEngine: "compact",
    expectedRuntimeKind: "compact",
    bytecodePolicy: "required",
    requiresDescriptor: true,
    requiresCapabilitySelection: true,
    requiresPrecalculation: true,
    requiresUiir: true,
  }),
});

export function normalizeVariantId(value) {
  const id = String(value ?? "").trim().toUpperCase();
  if (!Object.hasOwn(VARIANTS, id)) {
    throw new Error(`unknown variant "${value}"; expected one of ${Object.keys(VARIANTS).join(", ")}`);
  }
  return id;
}

/**
 * Resolves a binary or macOS .app bundle into executable path, bundle path,
 * companion bundle pack path (if macOS .app), and disk bytes.
 */
export function resolveLaunchable(targetPath) {
  if (!targetPath) return null;
  const resolved = path.resolve(targetPath);
  const asBundle = resolved.endsWith(".app") ? resolved : `${resolved}.app`;
  if (fs.existsSync(asBundle) && fs.statSync(asBundle).isDirectory()) {
    const appName = path.basename(asBundle, ".app");
    const macosDir = path.join(asBundle, "Contents", "MacOS");
    let executable = path.join(macosDir, appName);
    if (!fs.existsSync(executable) && fs.existsSync(macosDir)) {
      const first = fs.readdirSync(macosDir).sort()[0];
      if (first) executable = path.join(macosDir, first);
    }
    const bundlePack = path.join(asBundle, "Contents", "Resources", "app.oxpak");
    const execBytes = fs.existsSync(executable) ? fs.statSync(executable).size : null;
    const packBytes = fs.existsSync(bundlePack) ? fs.statSync(bundlePack).size : 0;
    return {
      inputPath: targetPath,
      resolvedPath: executable,
      bundlePath: asBundle,
      bundlePackPath: fs.existsSync(bundlePack) ? bundlePack : null,
      exists: fs.existsSync(executable),
      executableBytes: execBytes,
      wholeBytes: execBytes !== null ? execBytes + packBytes : null,
    };
  }

  const exe = process.platform === "win32" && !fs.existsSync(resolved) && fs.existsSync(`${resolved}.exe`)
    ? `${resolved}.exe`
    : resolved;
  const exists = fs.existsSync(exe) && fs.statSync(exe).isFile();
  const bytes = exists ? fs.statSync(exe).size : null;
  return {
    inputPath: targetPath,
    resolvedPath: exe,
    bundlePath: null,
    bundlePackPath: null,
    exists,
    executableBytes: bytes,
    wholeBytes: bytes,
  };
}

/**
 * Pure-JS read-only .oxpak inspector supporting standalone packs (v1 and v2)
 * and packs appended to native executables with the 32-byte OXPACK trailer.
 * Never loads the full executable into memory; seeks directly to trailer/header.
 */
export function inspectOxpak(filePath) {
  if (!filePath || !fs.existsSync(filePath)) {
    return { found: false, valid: false, error: "file does not exist" };
  }
  const stat = fs.statSync(filePath);
  if (!stat.isFile()) {
    return { found: false, valid: false, error: "not a regular file" };
  }
  const fileSize = stat.size;
  if (fileSize < PACK_HEADER_SIZE) {
    return { found: false, valid: false, error: "file too small to hold a pack" };
  }

  const fd = fs.openSync(filePath, "r");
  try {
    let container = null;
    let packOffset = 0;
    let packLen = fileSize;
    let trailer = null;

    const headBuf = Buffer.alloc(PACK_HEADER_SIZE);
    fs.readSync(fd, headBuf, 0, PACK_HEADER_SIZE, 0);
    const isStandaloneV1 = headBuf.subarray(0, 8).equals(OXPK_V1_MAGIC);
    const isStandaloneV2 = headBuf.subarray(0, 8).equals(OXPK_V2_MAGIC);

    if (isStandaloneV1 || isStandaloneV2) {
      container = "standalone";
      packOffset = 0;
      packLen = fileSize;
    } else if (fileSize >= TRAILER_SIZE) {
      const trailerBuf = Buffer.alloc(TRAILER_SIZE);
      fs.readSync(fd, trailerBuf, 0, TRAILER_SIZE, fileSize - TRAILER_SIZE);
      if (!trailerBuf.subarray(0, 8).equals(TRAILER_MAGIC)) {
        return { found: false, valid: true, container: "bare-binary", packOffset: null, packLen: null };
      }
      const version = trailerBuf.readUInt32LE(8);
      const flags = trailerBuf.readUInt32LE(12);
      const offsetBig = trailerBuf.readBigUInt64LE(16);
      const len = trailerBuf.readUInt32LE(24);
      const crc32 = trailerBuf.readUInt32LE(28);
      if (version !== TRAILER_VERSION) {
        return { found: true, valid: false, error: `unsupported trailer version ${version}` };
      }
      if (flags !== 0) {
        return { found: true, valid: false, error: `non-zero trailer flags ${flags}` };
      }
      const offset = Number(offsetBig);
      if (!Number.isSafeInteger(offset) || offset % TRAILER_ALIGN !== 0) {
        return { found: true, valid: false, error: `unaligned pack_offset ${offset}` };
      }
      if (offset + len + TRAILER_SIZE > fileSize) {
        return {
          found: true,
          valid: false,
          error: `pack extent ${offset}+${len}+${TRAILER_SIZE} exceeds file size ${fileSize}`,
        };
      }
      container = "appended";
      packOffset = offset;
      packLen = len;
      trailer = { version, packOffset: offset, packLen: len, packCrc32: crc32 };
      fs.readSync(fd, headBuf, 0, PACK_HEADER_SIZE, packOffset);
    } else {
      return { found: false, valid: true, container: "bare-binary", packOffset: null, packLen: null };
    }

    const magic = headBuf.subarray(0, 8);
    let packVersion = null;
    if (magic.equals(OXPK_V1_MAGIC)) packVersion = 1;
    else if (magic.equals(OXPK_V2_MAGIC)) packVersion = 2;
    else return { found: true, valid: false, container, error: "bad pack header magic" };

    const entryCount = headBuf.readUInt32LE(8);
    const indexOffset = headBuf.readUInt32LE(12);
    const stringsOffset = headBuf.readUInt32LE(16);
    const stringsLen = headBuf.readUInt32LE(20);
    const dataOffset = headBuf.readUInt32LE(24);
    const headerFlags = headBuf.readUInt32LE(28);

    if (indexOffset !== PACK_HEADER_SIZE || headerFlags !== 0) {
      return { found: true, valid: false, container, error: "malformed pack header offsets or flags" };
    }
    const indexBytes = entryCount * PACK_ENTRY_SIZE;
    if (
      indexOffset + indexBytes > packLen ||
      stringsOffset + stringsLen > packLen ||
      dataOffset > packLen ||
      entryCount > 200_000
    ) {
      return { found: true, valid: false, container, error: "pack index/string bounds exceed pack length" };
    }

    const indexBuf = Buffer.allocUnsafe(indexBytes);
    fs.readSync(fd, indexBuf, 0, indexBytes, packOffset + indexOffset);
    const stringsBuf = Buffer.allocUnsafe(stringsLen);
    fs.readSync(fd, stringsBuf, 0, stringsLen, packOffset + stringsOffset);

    const entries = [];
    const aotPaths = [];
    let totalDataBytes = 0;
    let manifestEntry = null;
    let aotManifestEntry = null;

    for (let i = 0; i < entryCount; i += 1) {
      const base = i * PACK_ENTRY_SIZE;
      const pathOff = indexBuf.readUInt32LE(base + 8);
      const pathLen = indexBuf.readUInt16LE(base + 12);
      const dataOff = indexBuf.readUInt32LE(base + 16);
      const dataLen = indexBuf.readUInt32LE(base + 20);
      if (pathOff + pathLen > stringsLen || dataOffset + dataOff + dataLen > packLen) {
        return { found: true, valid: false, container, error: `entry ${i} bounds exceed pack length` };
      }
      const entryPath = stringsBuf.subarray(pathOff, pathOff + pathLen).toString("utf8");
      totalDataBytes += dataLen;
      const record = { path: entryPath, dataOff, dataLen };
      entries.push(record);
      if (entryPath === "/__oxreact/manifest.json") manifestEntry = record;
      if (entryPath === "/__oxreact_aot/manifest.json") aotManifestEntry = record;
      if (entryPath.startsWith("/__oxreact_aot/")) aotPaths.push(entryPath);
    }

    const readEntryJson = (entry) => {
      if (!entry || entry.dataLen > 16 * 1024 * 1024) return { json: null, error: null };
      const buf = Buffer.allocUnsafe(entry.dataLen);
      fs.readSync(fd, buf, 0, entry.dataLen, packOffset + dataOffset + entry.dataOff);
      try {
        return { json: JSON.parse(buf.toString("utf8")), error: null };
      } catch (err) {
        return { json: null, error: `invalid JSON in ${entry.path}: ${err.message}` };
      }
    };

    const packManifest = readEntryJson(manifestEntry);
    const aotManifest = readEntryJson(aotManifestEntry);
    const bytecodeFiles = aotPaths.filter((p) => p.endsWith(".qbc") || p.endsWith(".bc"));

    return {
      found: true,
      valid: !packManifest.error && !aotManifest.error,
      error: packManifest.error || aotManifest.error || null,
      container,
      packVersion,
      packOffset,
      packLen,
      trailer,
      entryCount,
      totalDataBytes,
      hasDocumentBin: entries.some((e) => e.path === "/__oxreact/document.bin"),
      aotPaths,
      bytecodeFileCount: bytecodeFiles.length,
      hasAotManifest: aotManifestEntry !== null,
      manifest: packManifest.json,
      aotManifest: aotManifest.json,
    };
  } finally {
    fs.closeSync(fd);
  }
}

/** Executes `<binary> --aot-descriptor` with a timeout to identify compact runtimes. */
export function probeAotDescriptor(binaryPath, { timeoutMs = 10_000 } = {}) {
  try {
    const stdout = execFileSync(binaryPath, ["--aot-descriptor"], {
      encoding: "utf8",
      timeout: timeoutMs,
      maxBuffer: 2 * 1024 * 1024,
      stdio: ["ignore", "pipe", "pipe"],
    }).trim();
    const parsed = JSON.parse(stdout);
    if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
      return {
        supported: false,
        descriptor: null,
        exitCode: 0,
        error: "--aot-descriptor did not output a JSON object",
      };
    }
    return {
      supported: true,
      descriptor: parsed,
      exitCode: 0,
      error: null,
    };
  } catch (err) {
    return {
      supported: false,
      descriptor: null,
      exitCode: typeof err?.status === "number" ? err.status : null,
      error: err?.stderr ? String(err.stderr).trim().slice(0, 500) : String(err?.message ?? err),
    };
  }
}

/** Executes `<binary> --version` with a timeout. */
export function probeVersion(binaryPath, { timeoutMs = 5_000 } = {}) {
  try {
    const stdout = execFileSync(binaryPath, ["--version"], {
      encoding: "utf8",
      timeout: timeoutMs,
      maxBuffer: 1024 * 1024,
      stdio: ["ignore", "pipe", "pipe"],
    }).trim();
    return { supported: Boolean(stdout), version: stdout || null };
  } catch {
    return { supported: false, version: null };
  }
}

/**
 * Checks whether `<binary> --third-party-notices` mentions V8 (supported by V8
 * oxreact-runtime) without executing app code.
 */
export function probeV8Notices(binaryPath, { timeoutMs = 5_000 } = {}) {
  try {
    const stdout = execFileSync(binaryPath, ["--third-party-notices"], {
      encoding: "utf8",
      timeout: timeoutMs,
      maxBuffer: 8 * 1024 * 1024,
      stdio: ["ignore", "pipe", "ignore"],
    });
    const hasV8 = /\b(?:rusty_v8|v8)\b/i.test(stdout) && /Google|V8/i.test(stdout);
    return { supported: true, mentionsV8: hasV8 };
  } catch {
    return { supported: false, mentionsV8: false };
  }
}

/** Loads an optional build-report.json produced by `oxreact build --explain`. */
export function loadBuildReport(reportPath) {
  if (!reportPath) return null;
  const resolved = path.resolve(reportPath);
  if (!fs.existsSync(resolved)) {
    throw new Error(`build report not found at ${resolved}`);
  }
  const parsed = JSON.parse(fs.readFileSync(resolved, "utf8"));
  const buildTimeMs =
    parsed.buildTimeMs ??
    parsed.timings?.totalMs ??
    parsed.timings?.buildMs ??
    (typeof parsed.compilerUs === "number" ? Number((parsed.compilerUs / 1000).toFixed(3)) : null) ??
    (typeof parsed.timingsUs?.total === "number"
      ? Number((parsed.timingsUs.total / 1000).toFixed(3))
      : null);
  const aotArtifactBytes =
    parsed.artifactBytes && typeof parsed.artifactBytes === "object"
      ? Object.values(parsed.artifactBytes).reduce(
          (sum, v) => sum + (typeof v === "number" ? v : 0),
          0,
        )
      : null;
  return {
    path: resolved,
    sha256: sha256File(resolved),
    raw: parsed,
    buildTimeMs,
    analysisTimeMs:
      typeof parsed.timingsUs?.total === "number"
        ? Number((parsed.timingsUs.total / 1000).toFixed(3))
        : null,
    cacheKey: parsed.cacheKey ?? null,
    cacheSizeBytes: parsed.cacheSizeBytes ?? parsed.cache?.bytes ?? null,
    compilerPeakMemoryBytes: parsed.compilerPeakMemoryBytes ?? parsed.timings?.peakMemoryBytes ?? null,
    selectedRuntimeBytes: parsed.selectedRuntime?.bytes ?? null,
    selectedRuntimeSha256: parsed.selectedRuntime?.templateSha256 ?? null,
    executionMode: parsed.selectedRuntime?.execution ?? null,
    aotArtifactBytes,
    runtimeVariant:
      parsed.runtimeVariant ??
      parsed.runtime?.variant ??
      parsed.runtime?.selected ??
      parsed.runtime?.requested ??
      null,
    capabilities: parsed.capabilities ?? parsed.runtime?.capabilities ?? null,
    precalculation: parsed.precalculation ?? parsed.optimizations?.precalculation ?? null,
    uiir: parsed.uiir ?? parsed.optimizations?.uiir ?? null,
    engine: parsed.engine ?? parsed.selectedRuntime?.descriptor?.engine ?? parsed.runtime?.engine ?? null,
  };
}

/** Infers Cargo profile from binary path when not explicitly provided. */
export function inferBuildProfile(filePath) {
  if (!filePath) return "unknown";
  const normalized = filePath.replaceAll("\\", "/");
  if (normalized.includes("/target/dist/")) return "dist";
  if (normalized.includes("/target/release/")) return "release";
  if (normalized.includes("/target/debug/")) return "debug";
  return "explicit";
}

/**
 * Inspects a benchmark target artifact (executable, optional separate runtime
 * binary, optional external pack, optional helpers, optional build-report.json).
 */
export function inspectArtifact({
  binaryPath,
  variant = "A",
  runtimePath = null,
  packPath = null,
  reportPath = null,
  helperPaths = [],
  allowNonDist = false,
  skipProbe = false,
  probeTimeoutMs = 10_000,
} = {}) {
  const variantId = normalizeVariantId(variant);
  const launchable = resolveLaunchable(binaryPath);
  const resolvedBinary = launchable?.resolvedPath ?? null;
  const exists = Boolean(launchable?.exists);

  const binarySha256 = exists ? sha256File(resolvedBinary) : null;
  const stripped = exists ? detectStrippedBinary(resolvedBinary) : null;

  const resolvedRuntime = runtimePath ? path.resolve(runtimePath) : null;
  const runtimeExists = Boolean(resolvedRuntime && fs.existsSync(resolvedRuntime));
  const runtimeBytes = runtimeExists ? fs.statSync(resolvedRuntime).size : null;
  const runtimeSha256 = runtimeExists ? sha256File(resolvedRuntime) : null;
  const runtimeStripped = runtimeExists ? detectStrippedBinary(resolvedRuntime) : stripped;

  const effectivePackTarget = packPath
    ? path.resolve(packPath)
    : launchable?.bundlePackPath ?? (exists ? resolvedBinary : null);
  const packInfo = effectivePackTarget ? inspectOxpak(effectivePackTarget) : { found: false, valid: false };

  const helpers = [];
  let helperBytes = 0;
  for (const hp of helperPaths ?? []) {
    if (!hp) continue;
    const resolved = path.resolve(hp);
    const hExists = fs.existsSync(resolved);
    const bytes = hExists ? fs.statSync(resolved).size : null;
    if (typeof bytes === "number") helperBytes += bytes;
    helpers.push({
      path: resolved,
      exists: hExists,
      bytes,
      sha256: hExists ? sha256File(resolved) : null,
    });
  }

  const buildReport = reportPath ? loadBuildReport(reportPath) : null;

  let descriptorProbe = { supported: false, descriptor: null, exitCode: null, error: "skipped" };
  let versionProbe = { supported: false, version: null };
  let noticesProbe = { supported: false, mentionsV8: false };

  if (exists && !skipProbe) {
    // Prefer probing the runtime binary if supplied, otherwise the packaged executable.
    const probeTarget = runtimeExists ? resolvedRuntime : resolvedBinary;
    descriptorProbe = probeAotDescriptor(probeTarget, { timeoutMs: probeTimeoutMs });
    if (!descriptorProbe.supported && runtimeExists && resolvedRuntime !== resolvedBinary) {
      descriptorProbe = probeAotDescriptor(resolvedBinary, { timeoutMs: probeTimeoutMs });
    }
    versionProbe = probeVersion(probeTarget, { timeoutMs: Math.min(probeTimeoutMs, 5000) });
    if (!descriptorProbe.supported) {
      noticesProbe = probeV8Notices(probeTarget, { timeoutMs: Math.min(probeTimeoutMs, 5000) });
    }
  }

  let engineId = "unknown";
  let engineSource = "unverified";
  let runtimeKind = "unknown";
  let engineBuild = null;
  let features = [];
  let capabilities = [];

  if (descriptorProbe.supported && descriptorProbe.descriptor) {
    const desc = descriptorProbe.descriptor;
    engineId = String(desc.engine ?? "unknown").toLowerCase();
    engineSource = "aot-descriptor";
    runtimeKind = String(desc.runtime ?? (engineId === "v8" ? "v8" : "compact")).toLowerCase();
    engineBuild = desc.engineBuild ?? desc.engine_build ?? null;
    if (Array.isArray(desc.features)) features = [...desc.features];
    if (Array.isArray(desc.capabilities)) capabilities = [...desc.capabilities];
  } else if (noticesProbe.supported && noticesProbe.mentionsV8) {
    engineId = "v8";
    engineSource = "third-party-notices";
    runtimeKind = "v8";
    engineBuild = versionProbe.version ?? null;
  } else if (versionProbe.supported && /^oxreact-runtime\b/i.test(versionProbe.version ?? "")) {
    engineId = "v8";
    engineSource = "cli-version";
    runtimeKind = "v8";
    engineBuild = versionProbe.version;
  } else if (packInfo.aotManifest?.descriptor?.engine || packInfo.aotManifest?.engine) {
    engineId = String(packInfo.aotManifest.descriptor?.engine ?? packInfo.aotManifest.engine).toLowerCase();
    engineSource = "pack-aot-manifest";
    runtimeKind = engineId === "v8" ? "v8" : "compact";
    engineBuild = packInfo.aotManifest.descriptor?.engineBuild ?? packInfo.aotManifest.engineBuild ?? null;
  } else if (buildReport?.engine) {
    engineId = String(buildReport.engine).toLowerCase();
    engineSource = "build-report";
    runtimeKind = engineId === "v8" ? "v8" : "compact";
  }

  if (capabilities.length === 0 && Array.isArray(packInfo.aotManifest?.capabilities)) {
    capabilities = [...packInfo.aotManifest.capabilities];
  } else if (capabilities.length === 0 && Array.isArray(buildReport?.capabilities)) {
    capabilities = [...buildReport.capabilities];
  }

  const derivedRuntimeBytes =
    runtimeBytes ??
    buildReport?.selectedRuntimeBytes ??
    (packInfo.found && packInfo.container === "appended" && typeof packInfo.packOffset === "number"
      ? packInfo.packOffset
      : launchable?.bundlePackPath
        ? launchable.executableBytes
        : !packInfo.found
          ? launchable?.executableBytes ?? null
          : null);

  const packBytes =
    packInfo.found && typeof packInfo.packLen === "number"
      ? packInfo.packLen
      : packPath && fs.existsSync(packPath)
        ? fs.statSync(packPath).size
        : null;

  const wholeBytes =
    launchable?.wholeBytes !== null && launchable?.wholeBytes !== undefined
      ? launchable.wholeBytes +
        helperBytes +
        (packPath && !packInfo.container?.includes("appended") && packBytes ? packBytes : 0)
      : null;

  const profile = inferBuildProfile(resolvedRuntime ?? resolvedBinary);

  // Verify embedded runtime binding for appended executables against the
  // explicit --*-runtime binary (or build-report selectedRuntime template SHA).
  let runtimeHooksPolicy = null;
  let embeddedRuntimeBinding = null;
  if (exists) {
    const expectedRtBytes = runtimeBytes ?? buildReport?.selectedRuntimeBytes ?? null;
    const expectedRtSha = runtimeSha256 ?? buildReport?.selectedRuntimeSha256 ?? null;
    if (runtimeExists && resolvedRuntime === resolvedBinary) {
      const selfPrefix = inspectRuntimePrefix(resolvedBinary, runtimeBytes);
      runtimeHooksPolicy = selfPrefix?.runtimeHooksPolicy ?? null;
      embeddedRuntimeBinding = {
        checked: true,
        matched: binarySha256 === runtimeSha256,
        method: "identical-file",
        expectedRuntimeSha256: runtimeSha256,
        actualTemplateNormalizedSha256: selfPrefix?.templateNormalizedSha256 ?? binarySha256,
        runtimeHooksPolicy,
        error: binarySha256 === runtimeSha256 ? null : "runtime and binary SHA-256 mismatch",
      };
    } else if (
      packInfo.found &&
      packInfo.container === "appended" &&
      typeof packInfo.packOffset === "number" &&
      typeof expectedRtBytes === "number" &&
      expectedRtBytes > 0
    ) {
      if (expectedRtBytes > packInfo.packOffset) {
        embeddedRuntimeBinding = {
          checked: true,
          matched: false,
          method: "appended-prefix",
          expectedRuntimeSha256: expectedRtSha,
          actualTemplateNormalizedSha256: null,
          runtimeHooksPolicy: null,
          error: `runtime binary size (${expectedRtBytes} B) exceeds appended pack offset (${packInfo.packOffset} B)`,
        };
      } else {
        const exePrefix = inspectRuntimePrefix(resolvedBinary, expectedRtBytes, {
          packOffset: packInfo.packOffset,
        });
        const rtPrefix = runtimeExists ? inspectRuntimePrefix(resolvedRuntime, expectedRtBytes) : null;
        runtimeHooksPolicy = exePrefix?.runtimeHooksPolicy ?? null;
        const expectedNormSha = rtPrefix?.templateNormalizedSha256 ?? expectedRtSha;
        const shaMatched = Boolean(
          exePrefix?.ok && expectedNormSha && exePrefix.templateNormalizedSha256 === expectedNormSha,
        );
        const padOk = exePrefix?.paddingAllZero !== false;
        const matched = shaMatched && padOk;
        embeddedRuntimeBinding = {
          checked: true,
          matched,
          method: "appended-prefix-template-normalized",
          expectedRuntimeSha256: expectedRtSha,
          expectedTemplateNormalizedSha256: expectedNormSha,
          actualRawPrefixSha256: exePrefix?.rawPrefixSha256 ?? null,
          actualTemplateNormalizedSha256: exePrefix?.templateNormalizedSha256 ?? null,
          runtimeHooksPolicy,
          policyRecordCount: exePrefix?.policyRecordCount ?? 0,
          paddingAllZero: exePrefix?.paddingAllZero ?? null,
          error: matched
            ? null
            : !shaMatched
              ? `embedded runtime prefix (${exePrefix?.templateNormalizedSha256?.slice(0, 12) ?? "none"}) does not match release runtime (${expectedNormSha?.slice(0, 12) ?? "none"})`
              : "non-zero bytes found in pre-pack alignment padding",
        };
      }
    } else if (exists && launchable?.executableBytes) {
      const scanBytes =
        packInfo.found && packInfo.container === "appended" && typeof packInfo.packOffset === "number"
          ? packInfo.packOffset
          : launchable.executableBytes;
      if (scanBytes <= 256 * 1024 * 1024) {
        const info = inspectRuntimePrefix(resolvedBinary, scanBytes);
        runtimeHooksPolicy = info?.runtimeHooksPolicy ?? null;
      }
    }
  }

  const descriptorSha256 = descriptorProbe.descriptor
    ? canonicalJsonSha256(descriptorProbe.descriptor)
    : null;

  const artifact = {
    variant: variantId,
    variantSpec: VARIANTS[variantId],
    path: binaryPath ?? null,
    resolvedPath: resolvedBinary,
    bundlePath: launchable?.bundlePath ?? null,
    exists,
    sha256: binarySha256,
    executableBytes: launchable?.executableBytes ?? null,
    wholeBytes,
    runtimePath: resolvedRuntime,
    runtimeSha256,
    runtimeBytes: derivedRuntimeBytes,
    runtimeWithHelpersBytes: derivedRuntimeBytes !== null ? derivedRuntimeBytes + helperBytes : null,
    runtimeHooksPolicy,
    embeddedRuntimeBinding,
    packPath: packPath ? path.resolve(packPath) : launchable?.bundlePackPath ?? null,
    externalPackSha256: effectivePackTarget && effectivePackTarget !== resolvedBinary && packInfo.found
      ? sha256File(effectivePackTarget) : null,
    packBytes,
    helpers,
    helperBytes,
    profile,
    stripped: runtimeStripped,
    engineId,
    engineBuild,
    engineSource,
    runtimeKind,
    features,
    capabilities,
    descriptor: descriptorProbe.descriptor,
    descriptorSha256,
    descriptorSupported: descriptorProbe.supported,
    descriptorError: descriptorProbe.supported ? null : descriptorProbe.error,
    version: versionProbe.version,
    pack: packInfo,
    bytecodePresent: Boolean(packInfo.hasAotManifest || (packInfo.bytecodeFileCount ?? 0) > 0),
    buildReport,
  };

  artifact.verification = verifyVariant(artifact, { expectedVariant: variantId, allowNonDist });
  return artifact;
}

/**
 * Verifies that an inspected artifact satisfies the contract of its declared
 * variant (A-F). Fails closed on missing descriptors, wrong engine, or
 * unexpected bytecode/feature configuration.
 */
export function verifyVariant(artifact, { expectedVariant = artifact?.variant, allowNonDist = false } = {}) {
  const checks = [];
  const errors = [];
  const warnings = [];
  const add = (id, passed, detail, severity = "error") => {
    checks.push({ id, passed, detail, severity });
    if (!passed) {
      if (severity === "warning") warnings.push(`${id}: ${detail}`);
      else errors.push(`${id}: ${detail}`);
    }
  };

  let spec;
  try {
    spec = VARIANTS[normalizeVariantId(expectedVariant)];
  } catch (err) {
    add("variant-id", false, err.message);
    return { passed: false, checks, errors, warnings };
  }

  add(
    "binary-exists",
    Boolean(artifact?.exists && artifact?.resolvedPath),
    artifact?.exists ? `found ${artifact.resolvedPath}` : `missing binary ${artifact?.path ?? "<none>"}`,
  );

  if (artifact?.exists) {
    let executable = true;
    if (process.platform !== "win32") {
      try {
        fs.accessSync(artifact.resolvedPath, fs.constants.X_OK);
      } catch {
        executable = false;
      }
    }
    add("binary-executable", executable, executable ? "executable bit set" : "binary is not executable");
  }

  for (const helper of artifact?.helpers ?? []) {
    add(
      `helper-exists:${path.basename(helper.path)}`,
      helper.exists,
      helper.exists ? `${helper.bytes} bytes` : `missing helper ${helper.path}`,
    );
  }

  if (artifact?.pack?.found) {
    add(
      "pack-valid",
      artifact.pack.valid === true,
      artifact.pack.valid
        ? `valid v${artifact.pack.packVersion} ${artifact.pack.container} pack (${artifact.pack.entryCount} entries)`
        : `invalid pack: ${artifact.pack.error}`,
    );
  }

  if (artifact?.embeddedRuntimeBinding?.checked) {
    add(
      "embedded-runtime-binding",
      artifact.embeddedRuntimeBinding.matched === true,
      artifact.embeddedRuntimeBinding.matched
        ? `embedded runtime matches release template (${artifact.embeddedRuntimeBinding.expectedRuntimeSha256?.slice(0, 12)}, hooks=${artifact.runtimeHooksPolicy ?? "none"})`
        : artifact.embeddedRuntimeBinding.error ?? "embedded runtime does not match supplied runtime binary",
    );
  }

  if (spec.expectedEngine === "v8") {
    add(
      "engine-is-v8",
      artifact?.engineId === "v8" && artifact?.runtimeKind === "v8",
      `expected V8 baseline for variant ${spec.id}, detected engine="${artifact?.engineId}" (${artifact?.engineSource})`,
    );
    add(
      "no-compact-descriptor",
      !artifact?.descriptorSupported || artifact?.descriptor?.engine === "v8",
      artifact?.descriptorSupported
        ? `unexpected --aot-descriptor engine="${artifact?.descriptor?.engine}" on V8 variant A`
        : "no compact descriptor on V8 baseline",
    );
  } else {
    add(
      "descriptor-supported",
      artifact?.descriptorSupported === true,
      artifact?.descriptorSupported
        ? `--aot-descriptor reported engine="${artifact.descriptor?.engine}"`
        : `compact variant ${spec.id} must respond to --aot-descriptor (${artifact?.descriptorError ?? "unsupported"})`,
    );
    const isNonV8 = Boolean(
      artifact?.engineId && artifact.engineId !== "v8" && artifact.engineId !== "unknown",
    );
    add(
      "engine-is-non-v8",
      isNonV8 && artifact?.runtimeKind !== "v8",
      `expected compact non-V8 engine for variant ${spec.id}, detected engine="${artifact?.engineId}" runtime="${artifact?.runtimeKind}"`,
    );
  }

  if (spec.bytecodePolicy === "forbidden") {
    add(
      "bytecode-absent",
      !artifact?.bytecodePresent,
      artifact?.bytecodePresent
        ? `variant ${spec.id} must not contain /__oxreact_aot/ bytecode records (found ${artifact.pack?.aotPaths?.join(", ")})`
        : `variant ${spec.id} confirmed source-only (no /__oxreact_aot/ bytecode records)`,
    );
  } else if (spec.bytecodePolicy === "required") {
    add(
      "bytecode-present",
      artifact?.bytecodePresent === true,
      artifact?.bytecodePresent
        ? `found /__oxreact_aot/ bytecode manifest (${artifact.pack?.bytecodeFileCount ?? 0} bytecode files)`
        : `variant ${spec.id} requires precompiled bytecode under /__oxreact_aot/manifest.json`,
    );
    if (artifact?.pack?.aotManifest && artifact?.descriptor) {
      const mDesc = artifact.pack.aotManifest.descriptor ?? artifact.pack.aotManifest;
      const mEngine = String(mDesc.engine ?? "").toLowerCase();
      const dEngine = String(artifact.descriptor.engine ?? "").toLowerCase();
      const mBuild = mDesc.engineBuild ?? null;
      const dBuild = artifact.descriptor.engineBuild ?? null;
      const mFmt = mDesc.bytecodeFormat ?? null;
      const dFmt = artifact.descriptor.bytecodeFormat ?? null;
      const engineMatches = !mEngine || mEngine === dEngine;
      const buildMatches = !mBuild || !dBuild || mBuild === dBuild;
      const fmtMatches = mFmt === null || dFmt === null || mFmt === dFmt;
      add(
        "bytecode-descriptor-match",
        engineMatches && buildMatches && fmtMatches,
        engineMatches && buildMatches && fmtMatches
          ? `pack bytecode manifest matches runtime descriptor (${dEngine} ${dBuild ?? ""})`.trim()
          : `pack bytecode manifest (${mEngine}/${mBuild}/bc${mFmt}) does not match runtime descriptor (${dEngine}/${dBuild}/bc${dFmt})`,
      );
    }
  }

  if (spec.requiresCapabilitySelection) {
    const reportRuntime = artifact?.buildReport?.raw?.runtime ?? null;
    const explicitSelected =
      reportRuntime && typeof reportRuntime === "object"
        ? Boolean(reportRuntime.verified && reportRuntime.selected && reportRuntime.selected !== "compact-full")
        : null;
    const nonFullCaps = (artifact?.capabilities ?? []).filter((c) => c !== "full-compact");
    const hasCapMeta =
      explicitSelected !== null
        ? explicitSelected
        : Boolean(
            nonFullCaps.length > 0 ||
              (artifact?.buildReport?.runtimeVariant && artifact.buildReport.runtimeVariant !== "compact-full") ||
              artifact?.descriptor?.runtimeVariant,
          );
    add(
      "capability-selection-evidence",
      hasCapMeta,
      hasCapMeta
        ? `recorded capability selection (${artifact?.buildReport?.runtimeVariant ?? nonFullCaps.join(", ")})`
        : `variant ${spec.id} requires verified capability-selected runtime metadata (not full-compact)`,
    );
  }

  if (spec.requiresPrecalculation) {
    const precalcOn = Boolean(
      artifact?.buildReport?.precalculation?.enabled ||
        artifact?.pack?.aotManifest?.precalculation?.enabled ||
        artifact?.descriptor?.precalculation === true,
    );
    add(
      "precalculation-enabled",
      precalcOn,
      precalcOn
        ? "precalculation enabled in manifest/build report"
        : `variant ${spec.id} requires precalculation.enabled evidence in manifest or build-report.json`,
    );
  }

  if (spec.requiresUiir) {
    const uiirOn = Boolean(
      artifact?.buildReport?.uiir?.enabled ||
        artifact?.pack?.aotManifest?.uiir?.enabled ||
        artifact?.descriptor?.uiir === true,
    );
    add(
      "uiir-enabled",
      uiirOn,
      uiirOn
        ? "UIIR optimizations enabled in manifest/build report"
        : `variant ${spec.id} requires uiir.enabled evidence in manifest or build-report.json`,
    );
  }

  const isDebug = artifact?.profile === "debug";
  const isUnstripped = artifact?.stripped === false;
  if (isDebug || isUnstripped) {
    add(
      "dist-stripped-profile",
      false,
      `shipping comparisons require stripped dist profile (detected profile="${artifact?.profile}", stripped=${artifact?.stripped})`,
      allowNonDist ? "warning" : "error",
    );
  } else {
    add(
      "dist-stripped-profile",
      true,
      `profile="${artifact?.profile}", stripped=${artifact?.stripped}`,
    );
  }

  return {
    passed: errors.length === 0,
    checks,
    errors,
    warnings,
  };
}

/**
 * Verifies a baseline/candidate pair before benchmarking so the harness never
 * silently compares the same binary twice or launches V8 as a compact candidate.
 */
export function verifyPair(baseline, candidate, { allowIdenticalBinaries = false } = {}) {
  const checks = [];
  const errors = [];
  const warnings = [];
  const add = (id, passed, detail, severity = "error") => {
    checks.push({ id, passed, detail, severity });
    if (!passed) {
      if (severity === "warning") warnings.push(`${id}: ${detail}`);
      else errors.push(`${id}: ${detail}`);
    }
  };

  add(
    "baseline-verified",
    baseline?.verification?.passed === true,
    baseline?.verification?.passed
      ? `baseline variant ${baseline.variant} verified (${baseline.engineId})`
      : `baseline verification failed: ${(baseline?.verification?.errors ?? ["unknown"]).join("; ")}`,
  );

  if (!candidate) {
    return {
      mode: "baseline",
      passed: errors.length === 0,
      checks,
      errors,
      warnings,
    };
  }

  add(
    "candidate-verified",
    candidate?.verification?.passed === true,
    candidate?.verification?.passed
      ? `candidate variant ${candidate.variant} verified (${candidate.engineId})`
      : `candidate verification failed: ${(candidate?.verification?.errors ?? ["unknown"]).join("; ")}`,
  );

  const sameSha = Boolean(baseline?.sha256 && candidate?.sha256 && baseline.sha256 === candidate.sha256);
  const sameVariant = baseline?.variant === candidate?.variant;
  if (sameSha && (!allowIdenticalBinaries || !sameVariant)) {
    add(
      "distinct-binaries",
      false,
      sameVariant
        ? `baseline and candidate have identical SHA-256 ${baseline.sha256}; pass --allow-identical-binaries for A/A calibration`
        : `baseline (${baseline.variant}) and candidate (${candidate.variant}) point to identical SHA-256 ${baseline.sha256}`,
    );
  } else {
    add(
      "distinct-binaries",
      true,
      sameSha
        ? `A/A identical binary calibration explicitly allowed (${baseline.sha256.slice(0, 12)})`
        : `distinct binaries (baseline ${baseline?.sha256?.slice(0, 12)}, candidate ${candidate?.sha256?.slice(0, 12)})`,
    );
  }

  if (candidate.variant !== "A") {
    const compactNotV8 = candidate.engineId !== "v8" && candidate.runtimeKind !== "v8";
    add(
      "candidate-v8-free-engine",
      compactNotV8,
      compactNotV8
        ? `candidate ${candidate.variant} identified as ${candidate.engineId}`
        : `candidate ${candidate.variant} unexpectedly resolved to V8`,
    );
  }

  return {
    mode: "paired",
    comparison: `${baseline.variant} -> ${candidate.variant}`,
    question: candidate.variantSpec?.question ?? null,
    passed: errors.length === 0,
    checks,
    errors,
    warnings,
  };
}

/**
 * Verifies after a real process launch that runtime telemetry matches the
 * artifact's expected engine identity (preventing silent V8 fallback).
 */
export function assertRuntimeLaunch(artifact, observed) {
  const reasons = [];
  if (!artifact || !observed) {
    return { passed: false, reasons: ["missing artifact or observed launch telemetry"] };
  }
  if (observed.binaryPath && artifact.resolvedPath && path.resolve(observed.binaryPath) !== artifact.resolvedPath) {
    reasons.push(`launched ${observed.binaryPath} instead of verified ${artifact.resolvedPath}`);
  }
  if (observed.observedEngine) {
    const obs = String(observed.observedEngine).toLowerCase();
    if (artifact.engineId !== "unknown" && obs !== artifact.engineId) {
      reasons.push(`launched process reported engine "${obs}", expected "${artifact.engineId}"`);
    }
    if (artifact.variant !== "A" && obs === "v8") {
      reasons.push(`compact variant ${artifact.variant} unexpectedly executed V8`);
    }
  }
  if (observed.phases && artifact.variant !== "A") {
    const v8Phase = Object.keys(observed.phases).find((p) => /\bv8\b/i.test(p));
    if (v8Phase) {
      reasons.push(`compact variant ${artifact.variant} emitted V8 startup phase "${v8Phase}"`);
    }
  }
  return { passed: reasons.length === 0, reasons };
}

/**
 * Cryptographically binds benchmark artifacts, runtime templates, descriptors,
 * and ingested fixture ledgers to a release-evidence.mjs report
 * (`oxreact-aot-release-evidence/1`). Always returns structured provenance;
 * fails closed when `releaseEvidence` is supplied and any artifact/platform/
 * descriptor/ledger runtime digest mismatches.
 */
export function bindReleaseEvidence({
  baseline,
  candidate = null,
  environment = null,
  releaseEvidence = null,
  releaseEvidencePath = null,
  ledgerEntries = [],
} = {}) {
  const platform = environment?.host?.platformId ?? hostPlatformId();
  const checks = [];
  const errors = [];
  const warnings = [];
  const add = (id, passed, detail, severity = "error") => {
    checks.push({ id, passed, detail, severity });
    if (!passed) {
      if (severity === "warning") warnings.push(`${id}: ${detail}`);
      else errors.push(`${id}: ${detail}`);
    }
  };

  const baseRuntimeSha =
    baseline?.runtimeSha256 ??
    baseline?.embeddedRuntimeBinding?.expectedRuntimeSha256 ??
    (!baseline?.pack?.found ? baseline?.sha256 : null) ??
    null;
  const candRuntimeSha =
    candidate?.runtimeSha256 ??
    candidate?.embeddedRuntimeBinding?.expectedRuntimeSha256 ??
    (!candidate?.pack?.found ? candidate?.sha256 : null) ??
    null;

  const summary = {
    schema: "oxreact-aot-benchmark-release-binding/1",
    platform,
    gitRevision: environment?.git?.head ?? null,
    lockfiles: Object.fromEntries(
      Object.entries(environment?.lockfiles ?? {})
        .filter(([, v]) => v?.exists)
        .map(([k, v]) => [k, v.sha256]),
    ),
    reference: baseline
      ? {
          variant: baseline.variant,
          engineId: baseline.engineId,
          version: baseline.version ?? null,
          runtimePath: baseline.runtimePath ?? null,
          runtimeSha256: baseRuntimeSha,
          runtimeBytes: baseline.runtimeBytes ?? null,
          executablePath: baseline.resolvedPath ?? null,
          executableSha256: baseline.sha256 ?? null,
          executableBytes: baseline.executableBytes ?? null,
          runtimeHooksPolicy: baseline.runtimeHooksPolicy ?? null,
          embeddedRuntimeMatched: baseline.embeddedRuntimeBinding?.matched ?? null,
        }
      : null,
    compact: candidate
      ? {
          variant: candidate.variant,
          engineId: candidate.engineId,
          runtimePath: candidate.runtimePath ?? null,
          runtimeSha256: candRuntimeSha,
          runtimeBytes: candidate.runtimeBytes ?? null,
          executablePath: candidate.resolvedPath ?? null,
          executableSha256: candidate.sha256 ?? null,
          executableBytes: candidate.executableBytes ?? null,
          runtimeHooksPolicy: candidate.runtimeHooksPolicy ?? null,
          embeddedRuntimeMatched: candidate.embeddedRuntimeBinding?.matched ?? null,
          descriptor: candidate.descriptor ?? null,
          descriptorSha256: candidate.descriptorSha256 ?? null,
        }
      : null,
    evidenceFile: releaseEvidencePath
      ? {
          path: path.resolve(releaseEvidencePath),
          sha256: fs.existsSync(releaseEvidencePath) ? sha256File(releaseEvidencePath) : null,
        }
      : null,
    evidenceProvided: Boolean(releaseEvidence),
    bound: false,
    passed: true,
    checks,
    errors,
    warnings,
  };

  // Even without --release-evidence, enforce embedded runtime consistency if checked.
  if (baseline?.embeddedRuntimeBinding?.checked) {
    add(
      "reference-embedded-runtime",
      baseline.embeddedRuntimeBinding.matched === true,
      baseline.embeddedRuntimeBinding.matched
        ? `reference executable matches runtime template ${baseRuntimeSha?.slice(0, 12)}`
        : baseline.embeddedRuntimeBinding.error ?? "reference embedded runtime mismatch",
    );
  }
  if (candidate?.embeddedRuntimeBinding?.checked) {
    add(
      "compact-embedded-runtime",
      candidate.embeddedRuntimeBinding.matched === true,
      candidate.embeddedRuntimeBinding.matched
        ? `compact executable matches runtime template ${candRuntimeSha?.slice(0, 12)}`
        : candidate.embeddedRuntimeBinding.error ?? "compact embedded runtime mismatch",
    );
  }

  if (!releaseEvidence) {
    summary.passed = errors.length === 0;
    return summary;
  }

  add(
    "release-evidence-schema",
    releaseEvidence.schema === "oxreact-aot-release-evidence/1",
    `expected schema oxreact-aot-release-evidence/1, got ${JSON.stringify(releaseEvidence.schema)}`,
  );
  add(
    "release-evidence-ok",
    releaseEvidence.ok === true,
    releaseEvidence.ok === true
      ? "release evidence ok=true"
      : `release evidence ok=${releaseEvidence.ok}: ${(releaseEvidence.errors ?? []).join("; ")}`,
  );
  add(
    "release-evidence-platform",
    releaseEvidence.platform === platform,
    `release evidence platform=${JSON.stringify(releaseEvidence.platform)} vs benchmark platform=${JSON.stringify(platform)}`,
  );

  const evRefSha = releaseEvidence.artifacts?.reference?.artifact?.sha256 ?? null;
  const evCompSha = releaseEvidence.artifacts?.compact?.artifact?.sha256 ?? null;
  const rawEvDesc = releaseEvidence.artifacts?.compact?.descriptor ?? null;
  const evDesc =
    rawEvDesc && typeof rawEvDesc === "object" && rawEvDesc.descriptor && typeof rawEvDesc.descriptor === "object"
      ? rawEvDesc.descriptor
      : rawEvDesc;

  if (baseline) {
    add(
      "release-reference-sha256",
      Boolean(evRefSha && baseRuntimeSha && evRefSha === baseRuntimeSha),
      evRefSha && baseRuntimeSha && evRefSha === baseRuntimeSha
        ? `baseline reference runtime matches release evidence (${evRefSha.slice(0, 12)})`
        : `baseline runtime SHA-256 (${baseRuntimeSha ?? "missing"}) does not match release evidence reference (${evRefSha ?? "missing"})`,
    );
  }

  if (candidate) {
    add(
      "release-compact-sha256",
      Boolean(evCompSha && candRuntimeSha && evCompSha === candRuntimeSha),
      evCompSha && candRuntimeSha && evCompSha === candRuntimeSha
        ? `candidate compact runtime matches release evidence (${evCompSha.slice(0, 12)})`
        : `candidate runtime SHA-256 (${candRuntimeSha ?? "missing"}) does not match release evidence compact (${evCompSha ?? "missing"})`,
    );
    const evDescSha = evDesc ? canonicalJsonSha256(evDesc) : null;
    const candDescSha = candidate.descriptor ? canonicalJsonSha256(candidate.descriptor) : null;
    add(
      "release-compact-descriptor",
      Boolean(evDescSha && candDescSha && evDescSha === candDescSha),
      evDescSha && candDescSha && evDescSha === candDescSha
        ? `candidate --aot-descriptor matches release evidence (${evDescSha.slice(0, 12)})`
        : `candidate --aot-descriptor does not match release evidence descriptor`,
    );
  }

  // Check provenance alignment (git revision & Cargo.lock) as warning or audit trail.
  if (releaseEvidence.source?.gitRevision && environment?.git?.head) {
    add(
      "release-git-revision",
      releaseEvidence.source.gitRevision === environment.git.head,
      releaseEvidence.source.gitRevision === environment.git.head
        ? `git revision matches (${environment.git.head.slice(0, 12)})`
        : `release evidence gitRevision (${releaseEvidence.source.gitRevision.slice(0, 12)}) differs from current checkout (${environment.git.head.slice(0, 12)})`,
      "warning",
    );
  }

  // Cross-check every ingested fixture ledger's runtime SHA-256 against release evidence.
  for (const entry of ledgerEntries ?? []) {
    const label = entry.fixture ?? "unknown";
    if (entry.baselineRuntimeSha256 && evRefSha) {
      add(
        `ledger-reference-sha256:${label}`,
        entry.baselineRuntimeSha256 === evRefSha,
        entry.baselineRuntimeSha256 === evRefSha
          ? `${label} baseline ledger runtime matches release reference`
          : `${label} baseline ledger runtime (${entry.baselineRuntimeSha256.slice(0, 12)}) != release reference (${evRefSha.slice(0, 12)})`,
      );
    }
    if (entry.candidateRuntimeSha256 && evCompSha) {
      add(
        `ledger-compact-sha256:${label}`,
        entry.candidateRuntimeSha256 === evCompSha,
        entry.candidateRuntimeSha256 === evCompSha
          ? `${label} candidate ledger runtime matches release compact`
          : `${label} candidate ledger runtime (${entry.candidateRuntimeSha256.slice(0, 12)}) != release compact (${evCompSha.slice(0, 12)})`,
      );
    }
  }

  summary.passed = errors.length === 0;
  summary.bound = summary.passed;
  return summary;
}
