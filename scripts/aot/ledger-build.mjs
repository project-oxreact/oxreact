// SPDX-License-Identifier: MIT
// Build resources, compiler/bundle caches, module attribution, platform
// identity and artifact verification for the AOT size ledger.

import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";

import {
  CATEGORIES,
  LedgerError,
  SCHEMA_VERSION,
  cwdRelative,
  isUint,
  relativeDelta,
  reductionPercent,
  round,
  sha256Buffer,
  sha256File,
} from "./ledger-common.mjs";

export const DEFAULT_PLATFORMS = Object.freeze(["linux-x64", "darwin-arm64", "win32-x64"]);
export const REQUIRED_FIXTURES = Object.freeze(["counter", "virtual-list", "excalidraw"]);
const PLATFORM_RE = /^(linux|darwin|win32)-(x64|arm64|x86)$/;

export function parsePlatformId(id) {
  if (typeof id !== "string") return null;
  const match = PLATFORM_RE.exec(id);
  if (!match) return null;
  return { id, os: match[1], arch: match[2], bits: match[2] === "x64" || match[2] === "arm64" ? 64 : 32 };
}

export function normalizeArch(arch) {
  if (typeof arch !== "string") return null;
  const lower = arch.trim().toLowerCase();
  if (["x86_64", "amd64", "x64", "x86-64"].includes(lower)) return "x64";
  if (["aarch64", "arm64", "arm64e"].includes(lower)) return "arm64";
  if (["x86", "i386", "i686", "ia32", "x86_32"].includes(lower)) return "x86";
  return null;
}

export function containerOs(kind) {
  if (kind === "elf") return "linux";
  if (kind === "macho") return "darwin";
  if (kind === "pe") return "win32";
  return null;
}

export function inferPlatform(ledger, buildResources = null) {
  const container = ledger?.artifact?.container ?? null;
  const os = containerOs(container?.kind ?? null);
  const report = buildResources?.report ?? ledger?.buildResources?.report ?? null;
  const descriptor = report?.selectedRuntime?.descriptor ?? null;
  const reportOs = descriptor?.os === "macos" ? "darwin" : descriptor?.os ?? null;
  const osMatches = os !== null && (reportOs === null || reportOs === os);
  const arch = normalizeArch(container?.arch) ?? normalizeArch(descriptor?.arch) ?? null;
  const bits = container?.bits ?? descriptor?.pointerBits ?? null;
  const inferred = os !== null ? `${os}-${arch ?? "unknown"}` : null;
  return {
    id: osMatches && arch ? `${os}-${arch}` : null,
    os: osMatches ? os : null,
    containerOs: os,
    reportOs,
    arch,
    bits,
    containerKind: container?.kind ?? null,
    source: container ? "artifact-container" : report ? "build-report" : "unknown",
    inferredId: inferred,
  };
}

/**
 * Reads only the executable header to identify container kind/arch for old
 * ledgers that predate the recorded container.arch field.
 */
export function probeExecutableContainer(filePath) {
  let fd;
  try {
    fd = fs.openSync(filePath, "r");
    const head = Buffer.alloc(4096);
    const read = fs.readSync(fd, head, 0, head.length, 0);
    const header = head.subarray(0, read);
    if (header.length >= 20 && header[0] === 0x7f && header[1] === 0x45 && header[2] === 0x4c && header[3] === 0x46) {
      const little = header[5] === 1;
      const machine = little ? header.readUInt16LE(18) : header.readUInt16BE(18);
      const arch = machine === 62 ? "x64" : machine === 183 ? "arm64" : machine === 3 ? "x86" : null;
      return { kind: "elf", os: "linux", arch, bits: header[4] === 2 ? 64 : 32 };
    }
    if (header.length >= 64 && header[0] === 0x4d && header[1] === 0x5a) {
      const lfanew = header.readUInt32LE(0x3c);
      let pe = Buffer.alloc(64);
      if (lfanew + 64 > header.length) {
        fs.readSync(fd, pe, 0, 64, lfanew);
      } else {
        pe = header.subarray(lfanew, lfanew + 64);
      }
      if (pe.subarray(0, 4).toString("latin1") === "PE\0\0") {
        const machine = pe.readUInt16LE(4);
        const magic = pe.length >= 26 ? pe.readUInt16LE(24) : 0;
        const arch = machine === 0x8664 ? "x64" : machine === 0xaa64 ? "arm64" : machine === 0x14c ? "x86" : null;
        return { kind: "pe", os: "win32", arch, bits: magic === 0x20b ? 64 : 32 };
      }
    }
    if (header.length >= 8) {
      const magic = header.readUInt32LE(0);
      if (magic === 0xfeedfacf || magic === 0xfeedface) {
        const cpu = header.readUInt32LE(4);
        const arch = cpu === 0x01000007 ? "x64" : cpu === 0x0100000c ? "arm64" : cpu === 7 ? "x86" : null;
        return { kind: "macho", os: "darwin", arch, bits: magic === 0xfeedfacf ? 64 : 32 };
      }
    }
    return { kind: "unknown", os: null, arch: null, bits: null };
  } catch {
    return { kind: "unknown", os: null, arch: null, bits: null };
  } finally {
    if (fd !== undefined) {
      try { fs.closeSync(fd); } catch { /* ignore */ }
    }
  }
}

export function platformMatchesLedger(ledger, platformId, buildResources = null) {
  const expected = parsePlatformId(platformId);
  if (!expected) {
    throw new LedgerError("BAD_ARGUMENT", `invalid platform id ${JSON.stringify(platformId)} (expected e.g. linux-x64, darwin-arm64, win32-x64)`);
  }
  const errors = [];
  const recorded = ledger?.platform ?? null;
  if (recorded?.id && recorded.id !== platformId) {
    errors.push(`ledger records platform ${recorded.id}, expected ${platformId}`);
  }
  const inferred = inferPlatform(ledger, buildResources);
  if (inferred.containerOs && inferred.containerOs !== expected.os) {
    errors.push(`artifact container is ${inferred.containerOs}, expected ${expected.os}`);
  }
  if (inferred.reportOs && inferred.reportOs !== expected.os) {
    errors.push(`build report descriptor os is ${inferred.reportOs}, expected ${expected.os}`);
  }
  if (inferred.arch && inferred.arch !== expected.arch) {
    errors.push(`artifact/report arch is ${inferred.arch}, expected ${expected.arch}`);
  }
  if (inferred.bits !== null && inferred.bits !== expected.bits) {
    errors.push(`artifact/report bit width is ${inferred.bits}, expected ${expected.bits}`);
  }
  if (!inferred.containerOs && !inferred.reportOs) {
    errors.push("no recognized executable container or build report verifies this platform OS");
  }
  if (!inferred.arch) {
    errors.push("architecture cannot be verified from the container or build report");
  }
  if (recorded?.o && recorded.o !== expected.os) {
    errors.push(`recorded platform os is ${recorded.os}, expected ${expected.os}`);
  }
  if (recorded?.arch && normalizeArch(recorded.arch) !== expected.arch) {
    errors.push(`recorded platform arch is ${recorded.arch}, expected ${expected.arch}`);
  }
  return { ok: errors.length === 0, expected, recorded, inferred, errors };
}

function displayPath(filePath, baseDir) {
  const rel = cwdRelative(filePath);
  if (rel && !path.isAbsolute(rel)) return rel.replaceAll(path.sep, "/");
  const resolved = path.resolve(baseDir ?? process.cwd(), filePath);
  return resolved;
}

function statPathOrThrow(filePath, label) {
  try {
    return fs.statSync(filePath);
  } catch (error) {
    throw new LedgerError("MISSING_FILE", `${label} not found: ${filePath} (${error.code ?? error.message})`, { path: filePath });
  }
}

function walkDirectory(root) {
  const files = [];
  const dirs = [];
  const symlinks = [];
  let bytes = 0;
  const visit = (dir, relative) => {
    let names;
    try {
      names = fs.readdirSync(dir).sort();
    } catch (error) {
      throw new LedgerError("READ_FAILED", `cannot read directory ${dir}: ${error.message}`);
    }
    for (const name of names) {
      const abs = path.join(dir, name);
      const rel = relative ? `${relative}/${name}` : name;
      const stat = fs.lstatSync(abs);
      if (stat.isSymbolicLink()) {
        symlinks.push({ path: rel, bytes: 0 });
      } else if (stat.isDirectory()) {
        dirs.push({ path: rel, bytes: 0 });
        visit(abs, rel);
      } else if (stat.isFile()) {
        files.push({ path: rel, abs, bytes: stat.size });
        bytes += stat.size;
      } else {
        symlinks.push({ path: rel, bytes: 0 });
      }
    }
  };
  visit(root, "");
  return { files, dirs, symlinks, bytes };
}

/**
 * Measures a real cache directory (or single cache file). The tree digest
 * binds relative paths, byte sizes and file content digests so a fresh/cold
 * cache can be compared reproducibly without copying every file into JSON.
 */
export function measureCachePath(inputPath, options = {}) {
  const baseDir = options.baseDir ?? process.cwd();
  const abs = path.resolve(baseDir, inputPath);
  const stat = statPathOrThrow(abs, "cache");
  const files = [];
  if (stat.isDirectory()) {
    const walk = walkDirectory(abs);
    for (const file of walk.files) {
      files.push({
        path: file.path,
        bytes: file.bytes,
        sha256: sha256Buffer(fs.readFileSync(file.abs)),
      });
    }
    const digestHash = crypto.createHash("sha256");
    const byExtension = {};
    for (const file of files.sort((a, b) => a.path.localeCompare(b.path))) {
      digestHash.update(file.path);
      digestHash.update("\0");
      digestHash.update(String(file.bytes));
      digestHash.update("\0");
      digestHash.update(file.sha256);
      digestHash.update("\n");
      const ext = path.posix.extname(file.path).toLowerCase() || "(none)";
      byExtension[ext] = (byExtension[ext] ?? 0) + file.bytes;
    }
    const totalBytes = files.reduce((sum, file) => sum + file.bytes, 0);
    return {
      path: displayPath(abs, baseDir),
      kind: "directory",
      bytes: totalBytes,
      fileCount: files.length,
      directoryCount: walk.dirs.length,
      symlinkCount: walk.symlinks.length,
      digest: digestHash.digest("hex"),
      byExtension: Object.fromEntries(Object.entries(byExtension).sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))),
      largest: [...files].sort((a, b) => b.bytes - a.bytes || a.path.localeCompare(b.path)).slice(0, 10)
        .map((file) => ({ path: file.path, bytes: file.bytes, sha256: file.sha256 })),
      role: options.role ?? "cache",
    };
  }
  if (!stat.isFile()) {
    throw new LedgerError("BAD_ARGUMENT", `cache path is not a regular file or directory: ${abs}`);
  }
  const bytes = fs.readFileSync(abs);
  return {
    path: displayPath(abs, baseDir),
    kind: "file",
    bytes: bytes.length,
    fileCount: 1,
    directoryCount: 0,
    symlinkCount: 0,
    digest: sha256Buffer(bytes),
    byExtension: { [path.extname(abs).toLowerCase() || "(none)"]: bytes.length },
    largest: [{ path: path.basename(abs), bytes: bytes.length, sha256: sha256Buffer(bytes) }],
    role: options.role ?? "cache",
  };
}

function classifyPath(filePath, mime = "") {
  const lowerPath = String(filePath).toLowerCase();
  const lowerMime = String(mime).toLowerCase();
  if (lowerPath.endsWith("/manifest.json")) return "pack-metadata";
  if (lowerPath.startsWith("/__oxreact_aot/") || /\.qbc(?:-cache)?$/.test(lowerPath)) return "bytecode-aot";
  if (lowerPath === "/__oxreact/document.bin") return "document";
  if (lowerPath.startsWith("/__oxreact/")) return "pack-metadata";
  if (lowerMime.includes("javascript") || /\.(?:[cm]?js|jsx|tsx?)$/.test(lowerPath)) return "javascript";
  if (lowerMime.includes("css") || lowerPath.endsWith(".css")) return "css";
  if (lowerMime.includes("html") || /\.html?$/.test(lowerPath)) return "html";
  if (lowerMime.includes("json") || /\.(?:json|webmanifest)$/.test(lowerPath)) return "json";
  if (lowerMime.startsWith("font/") || /\.(?:woff2?|ttf|otf|eot)$/.test(lowerPath)) return "fonts";
  if (lowerMime.startsWith("image/") || /\.(?:png|jpe?g|webp|gif|svg|ico|avif|bmp)$/.test(lowerPath)) return "images";
  if (lowerMime.includes("wasm") || lowerPath.endsWith(".wasm")) return "wasm";
  if (/\.map$/.test(lowerPath)) return "sourcemaps";
  if (lowerPath.endsWith(".qbc")) return "bytecode-aot";
  if (lowerMime.startsWith("text/")) return "text";
  return "other";
}

function numeric(value) {
  return typeof value === "number" && Number.isFinite(value) && value >= 0 ? value : null;
}

function stablePlain(value, depth = 0) {
  if (value === null || value === undefined) return null;
  if (typeof value !== "object") return value;
  if (Array.isArray(value)) {
    if (value.length > 1000) return { count: value.length, truncated: true };
    return value.map((entry) => stablePlain(entry, depth + 1));
  }
  if (depth > 8) return "[truncated]";
  const out = {};
  for (const key of Object.keys(value).sort()) out[key] = stablePlain(value[key], depth + 1);
  return out;
}

/**
 * Loads and normalizes an OxReact schema-1 build-report.json produced by
 * `oxreact build --explain`. No fields are invented when absent.
 */
export async function loadBuildReport(reportPath, options = {}) {
  const baseDir = options.baseDir ?? process.cwd();
  const abs = path.resolve(baseDir, reportPath);
  statPathOrThrow(abs, "build report");
  let raw;
  try {
    raw = JSON.parse(fs.readFileSync(abs, "utf8"));
  } catch (error) {
    throw new LedgerError("MALFORMED_BUILD_REPORT", `build report is not valid JSON: ${abs}: ${error.message}`);
  }
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) {
    throw new LedgerError("MALFORMED_BUILD_REPORT", `build report must be a JSON object: ${abs}`);
  }
  const sha256 = await sha256File(abs);
  const modulesRaw = raw.modules === undefined ? [] : raw.modules;
  if (!Array.isArray(modulesRaw)) throw new LedgerError("MALFORMED_BUILD_REPORT", "build report modules must be an array");
  const modules = [];
  const moduleByKind = {};
  let moduleBytes = 0;
  for (let i = 0; i < modulesRaw.length; i += 1) {
    const entry = modulesRaw[i];
    if (!entry || typeof entry !== "object" || typeof entry.id !== "string" || !isUint(entry.bytes)) {
      throw new LedgerError("MALFORMED_BUILD_REPORT", `build report module ${i} needs id and non-negative bytes`);
    }
    const kind = typeof entry.kind === "string" ? entry.kind : "unknown";
    const normalized = {
      id: entry.id,
      kind,
      bytes: entry.bytes,
      sha256: typeof entry.sha256 === "string" ? entry.sha256 : null,
      location: entry.location && typeof entry.location === "object" ? stablePlain(entry.location) : null,
    };
    modules.push(normalized);
    moduleBytes += normalized.bytes;
    if (!moduleByKind[kind]) moduleByKind[kind] = { count: 0, bytes: 0, sha256: crypto.createHash("sha256") };
    moduleByKind[kind].count += 1;
    moduleByKind[kind].bytes += normalized.bytes;
    moduleByKind[kind].sha256.update(normalized.id);
    moduleByKind[kind].sha256.update("\0");
    moduleByKind[kind].sha256.update(normalized.sha256 ?? "");
    moduleByKind[kind].sha256.update("\n");
  }
  const modulesByKind = Object.fromEntries(Object.entries(moduleByKind).sort((a, b) => b[1].bytes - a[1].bytes || a[0].localeCompare(b[0]))
    .map(([kind, value]) => [kind, { count: value.count, bytes: value.bytes, digest: value.sha256.digest("hex") }]));

  const filesObj = raw.files && typeof raw.files === "object" && !Array.isArray(raw.files) ? raw.files : {};
  const inputFilesByGroup = {};
  let inputFileBytes = 0;
  let inputFileCount = 0;
  for (const [filePath, info] of Object.entries(filesObj)) {
    if (!info || typeof info !== "object" || !isUint(info.bytes)) {
      throw new LedgerError("MALFORMED_BUILD_REPORT", `build report file ${filePath} has invalid bytes`);
    }
    const group = classifyPath(filePath);
    inputFilesByGroup[group] = (inputFilesByGroup[group] ?? 0) + info.bytes;
    inputFileBytes += info.bytes;
    inputFileCount += 1;
  }

  const artifactObj = raw.artifactBytes && typeof raw.artifactBytes === "object" && !Array.isArray(raw.artifactBytes)
    ? raw.artifactBytes : {};
  const artifacts = [];
  let artifactTotalBytes = 0;
  let bytecodeBytes = 0;
  let manifestBytes = 0;
  for (const [artifactPath, bytes] of Object.entries(artifactObj)) {
    if (!isUint(bytes)) throw new LedgerError("MALFORMED_BUILD_REPORT", `build report artifact ${artifactPath} has invalid bytes`);
    const group = classifyPath(artifactPath);
    artifacts.push({ path: artifactPath, group, bytes });
    artifactTotalBytes += bytes;
    if (group === "bytecode-aot") bytecodeBytes += bytes;
    else if (artifactPath.endsWith("manifest.json")) manifestBytes += bytes;
  }

  const sizesRaw = raw.sizes && typeof raw.sizes === "object" && !Array.isArray(raw.sizes) ? raw.sizes : null;
  const sections = {};
  if (sizesRaw && sizesRaw.sections && typeof sizesRaw.sections === "object") {
    for (const [key, value] of Object.entries(sizesRaw.sections)) {
      if (!isUint(value)) throw new LedgerError("MALFORMED_BUILD_REPORT", `build report size section ${key} is invalid`);
      sections[key] = value;
    }
  }
  const timingEntries = raw.timingsUs && typeof raw.timingsUs === "object" && !Array.isArray(raw.timingsUs)
    ? Object.fromEntries(Object.entries(raw.timingsUs).filter(([, value]) => numeric(value) !== null))
    : null;
  const precalcRaw = raw.precalculation && typeof raw.precalculation === "object" ? raw.precalculation : null;
  const precalcModules = precalcRaw?.modules && typeof precalcRaw.modules === "object"
    ? Object.keys(precalcRaw.modules).length : null;
  const diagnostics = Array.isArray(raw.diagnostics) ? raw.diagnostics : [];
  const diagnosticReasons = {};
  for (const diagnostic of diagnostics) {
    const reason = typeof diagnostic?.reason === "string" ? diagnostic.reason : "other";
    diagnosticReasons[reason] = (diagnosticReasons[reason] ?? 0) + 1;
  }
  const compilerUs = numeric(raw.compilerUs);
  const innerTimings = raw.timings && typeof raw.timings === "object" ? raw.timings : null;
  const buildTimeMs = numeric(raw.buildTimeMs) ?? numeric(innerTimings?.totalMs) ?? numeric(innerTimings?.buildMs) ??
    (compilerUs !== null ? round(compilerUs / 1000, 3) : null);
  const compilerPeakMemoryBytes = numeric(raw.compilerPeakMemoryBytes) ?? numeric(innerTimings?.peakMemoryBytes);
  const selected = raw.selectedRuntime && typeof raw.selectedRuntime === "object" ? raw.selectedRuntime : null;
  const descriptor = selected?.descriptor && typeof selected.descriptor === "object" ? selected.descriptor : null;
  const report = {
    path: displayPath(abs, baseDir),
    sha256,
    schema: raw.schema ?? null,
    compiler: raw.compiler && typeof raw.compiler === "object" ? stablePlain(raw.compiler) : null,
    inputSha256: typeof raw.inputSha256 === "string" ? raw.inputSha256 : null,
    cacheKey: typeof raw.cacheKey === "string" ? raw.cacheKey : null,
    entry: typeof raw.entry === "string" ? raw.entry : null,
    strict: typeof raw.strict === "boolean" ? raw.strict : null,
    compilerUs,
    compilerWallMs: compilerUs !== null ? round(compilerUs / 1000, 3) : null,
    buildTimeMs,
    compilerPeakMemoryBytes,
    timingsUs: timingEntries,
    timingsTotalUs: numeric(timingEntries?.total),
    sizes: sizesRaw ? {
      webBytes: numeric(sizesRaw.webBytes),
      emittedBytes: numeric(sizesRaw.emittedBytes),
      sections,
    } : null,
    webBytes: numeric(sizesRaw?.webBytes) ?? inputFileBytes,
    emittedBytes: numeric(sizesRaw?.emittedBytes) ?? 0,
    modules,
    moduleCount: modules.length,
    moduleBytes,
    modulesByKind,
    inputFiles: {
      count: inputFileCount,
      bytes: inputFileBytes,
      byGroup: Object.fromEntries(Object.entries(inputFilesByGroup).sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))),
    },
    artifacts,
    artifactCount: artifacts.length,
    artifactBytes: artifactTotalBytes,
    bytecodeBytes,
    manifestBytes,
    packBytes: numeric(raw.packBytes),
    outputBytes: numeric(raw.outputBytes),
    selectedRuntime: selected ? {
      bytes: numeric(selected.bytes),
      templateSha256: typeof selected.templateSha256 === "string" ? selected.templateSha256 : null,
      execution: typeof selected.execution === "string" ? selected.execution : null,
      descriptor: descriptor ? {
        schema: descriptor.schema ?? null,
        engine: descriptor.engine ?? null,
        engineBuild: descriptor.engineBuild ?? null,
        bytecodeFormat: descriptor.bytecodeFormat ?? null,
        compilerBuild: descriptor.compilerBuild ?? null,
        abi: descriptor.abi ?? null,
        arch: descriptor.arch ?? null,
        os: descriptor.os ?? null,
        pointerBits: descriptor.pointerBits ?? null,
        jsValueBytes: descriptor.jsValueBytes ?? null,
        parser: typeof descriptor.parser === "boolean" ? descriptor.parser : null,
      } : null,
    } : null,
    runtime: raw.runtime && typeof raw.runtime === "object" ? stablePlain(raw.runtime) : null,
    runtimeSelection: raw.runtimeSelection && typeof raw.runtimeSelection === "object" ? stablePlain(raw.runtimeSelection) : null,
    passes: raw.passes && typeof raw.passes === "object" ? stablePlain(raw.passes) : null,
    precalculation: precalcRaw ? {
      mode: precalcRaw.mode ?? null,
      moduleCount: precalcModules,
      rewrites: precalcRaw.rewrites ?? null,
      totals: precalcRaw.totals ? stablePlain(precalcRaw.totals) : null,
    } : null,
    diagnostics: {
      count: diagnostics.length,
      byReason: Object.fromEntries(Object.entries(diagnosticReasons).sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))),
    },
    capabilities: Array.isArray(raw.capabilities) ? raw.capabilities.filter((entry) => typeof entry === "string") : null,
  };
  return { report, raw };
}

export async function measureBuildSupplement(spec = {}, baseDir = process.cwd()) {
  const warnings = [];
  let report = null;
  if (spec.buildReportPath) {
    const loaded = await loadBuildReport(spec.buildReportPath, { baseDir });
    report = loaded.report;
  }
  const parsePathList = (value) => {
    if (value === undefined || value === null) return [];
    const list = Array.isArray(value) ? value : String(value).split(",");
    return list.map((entry) => entry.trim()).filter(Boolean);
  };
  const cachePaths = parsePathList(spec.cachePaths ?? spec.cachePath ?? spec.caches);
  const coldCachePaths = parsePathList(spec.coldCachePaths ?? spec.coldCachePath ?? spec.coldCaches);
  const caches = cachePaths.map((cachePath) => measureCachePath(cachePath, { baseDir, role: "cache" }));
  const coldCaches = coldCachePaths.map((cachePath) => measureCachePath(cachePath, { baseDir, role: "cold-cache" }));
  const buildMs = numeric(spec.buildMs) ?? report?.buildTimeMs ?? null;
  const compilerPeakMemoryBytes = numeric(spec.compilerPeakMemoryBytes) ?? report?.compilerPeakMemoryBytes ?? null;
  const cacheBytes = caches.reduce((sum, entry) => sum + entry.bytes, 0);
  const coldCacheBytes = coldCaches.reduce((sum, entry) => sum + entry.bytes, 0);
  const buildResources = {
    report,
    buildMs,
    buildTimeSource: numeric(spec.buildMs) !== null ? "fixture-record" : report ? "build-report" : null,
    compilerPeakMemoryBytes,
    caches,
    coldCaches,
    warnings,
    totals: {
      buildTimeMs: buildMs,
      compilerUs: report?.compilerUs ?? null,
      compilerWallMs: report?.compilerWallMs ?? null,
      peakMemoryBytes: compilerPeakMemoryBytes,
      cacheBytes,
      coldCacheBytes,
      webBytes: report?.webBytes ?? null,
      emittedBytes: report?.emittedBytes ?? null,
      moduleCount: report?.moduleCount ?? null,
      moduleBytes: report?.moduleBytes ?? null,
      inputFileCount: report?.inputFiles?.count ?? null,
      inputFileBytes: report?.inputFiles?.bytes ?? null,
      artifactCount: report?.artifactCount ?? null,
      artifactBytes: report?.artifactBytes ?? null,
      bytecodeBytes: report?.bytecodeBytes ?? null,
      manifestBytes: report?.manifestBytes ?? null,
      packBytes: report?.packBytes ?? null,
      outputBytes: report?.outputBytes ?? null,
    },
  };
  return { buildResources, report, coldCaches };
}

export function mergeSupplementalBuildResources(ledger, supplemental, buildMods = null) {
  if (!supplemental?.buildResources) return ledger?.buildResources ?? null;
  const existing = ledger?.buildResources ?? null;
  if (!existing) return supplemental.buildResources;
  if (existing.report && supplemental.buildResources.report &&
      existing.report.sha256 !== supplemental.buildResources.report.sha256) {
    throw new LedgerError("LEDGER_CONFLICT", `ledger build report ${existing.report.path} conflicts with supplemental report ${supplemental.buildResources.report.path}`);
  }
  const dedupeCaches = (list) => {
    const seen = new Set();
    return list.filter((entry) => {
      const key = `${entry.path}\u0000${entry.digest}\u0000${entry.role ?? ""}`;
      if (seen.has(key)) return false;
      seen.add(key);
      return true;
    });
  };
  const caches = dedupeCaches([...(existing.caches ?? []), ...(supplemental.buildResources.caches ?? [])]);
  const coldCaches = dedupeCaches([...(existing.coldCaches ?? []), ...(supplemental.buildResources.coldCaches ?? [])]);
  return {
    ...supplemental.buildResources,
    report: existing.report ?? supplemental.buildResources.report,
    caches,
    coldCaches,
    buildMs: existing.buildMs ?? supplemental.buildResources.buildMs,
    compilerPeakMemoryBytes: existing.compilerPeakMemoryBytes ?? supplemental.buildResources.compilerPeakMemoryBytes,
    totals: {
      ...supplemental.buildResources.totals,
      ...(existing.totals ?? {}),
      buildTimeMs: existing.buildMs ?? supplemental.buildResources.totals?.buildTimeMs ?? null,
      cacheBytes: caches.reduce((sum, entry) => sum + entry.bytes, 0),
      coldCacheBytes: coldCaches.reduce((sum, entry) => sum + entry.bytes, 0),
    },
  };
}

export function summarizeBuildResources(buildResources) {
  const report = buildResources?.report ?? null;
  return {
    hasBuildReport: Boolean(report),
    reportPath: report?.path ?? null,
    reportSha256: report?.sha256 ?? null,
    buildMs: buildResources?.buildMs ?? null,
    compilerUs: report?.compilerUs ?? null,
    compilerWallMs: report?.compilerWallMs ?? null,
    timingTotalUs: report?.timingsTotalUs ?? null,
    compilerPeakMemoryBytes: buildResources?.compilerPeakMemoryBytes ?? null,
    cacheBytes: buildResources?.totals?.cacheBytes ?? 0,
    coldCacheBytes: buildResources?.totals?.coldCacheBytes ?? 0,
    coldCacheFileCount: (buildResources?.coldCaches ?? []).reduce((sum, entry) => sum + entry.fileCount, 0),
    coldCacheDigests: (buildResources?.coldCaches ?? []).map((entry) => ({ path: entry.path, digest: entry.digest, bytes: entry.bytes, fileCount: entry.fileCount })),
    webBytes: report?.webBytes ?? null,
    emittedBytes: report?.emittedBytes ?? null,
    moduleCount: report?.moduleCount ?? null,
    moduleBytes: report?.moduleBytes ?? null,
    artifactCount: report?.artifactCount ?? null,
    artifactBytes: report?.artifactBytes ?? null,
    bytecodeBytes: report?.bytecodeBytes ?? null,
    manifestBytes: report?.manifestBytes ?? null,
    inputSha256: report?.inputSha256 ?? null,
    cacheKey: report?.cacheKey ?? null,
    selectedRuntime: report?.selectedRuntime ? {
      bytes: report.selectedRuntime.bytes,
      templateSha256: report.selectedRuntime.templateSha256,
      execution: report.selectedRuntime.execution,
      engine: report.selectedRuntime.descriptor?.engine ?? null,
      engineBuild: report.selectedRuntime.descriptor?.engineBuild ?? null,
      parser: report.selectedRuntime.descriptor?.parser ?? null,
    } : null,
  };
}

export function deriveModuleAttribution(ledger, buildResources = null) {
  const report = buildResources?.report ?? null;
  const pack = ledger?.pack ?? null;
  const packSummary = pack ? {
    packBytes: pack.packBytes,
    entryCount: pack.entryCount,
    entriesTotalBytes: pack.entriesTotalBytes,
    metadataBytes: pack.metadataBytes,
    byGroup: pack.byGroup ?? {},
    modules: (pack.entries ?? []).filter((entry) => ["javascript", "bytecode-aot", "html", "css"].includes(entry.group))
      .map((entry) => ({ path: entry.path, group: entry.group, bytes: entry.bytes })),
    assets: (pack.entries ?? []).filter((entry) => ["fonts", "images", "document", "json", "text", "other", "pack-metadata", "wasm"].includes(entry.group))
      .map((entry) => ({ path: entry.path, group: entry.group, bytes: entry.bytes })),
  } : null;
  const reportSummary = report ? {
    moduleCount: report.moduleCount,
    moduleBytes: report.moduleBytes,
    modulesByKind: report.modulesByKind,
    modules: report.modules,
    inputFiles: report.inputFiles,
    artifactCount: report.artifactCount,
    artifactBytes: report.artifactBytes,
    bytecodeBytes: report.bytecodeBytes,
    manifestBytes: report.manifestBytes,
    artifacts: report.artifacts,
    sizes: report.sizes,
  } : null;
  let source = "none";
  if (pack && report) source = "pack+build-report";
  else if (pack) source = "pack";
  else if (report) source = "build-report";
  return {
    source,
    pack: packSummary,
    buildReport: reportSummary,
    totals: {
      packBytes: pack?.packBytes ?? null,
      packEntriesTotalBytes: pack?.entriesTotalBytes ?? null,
      packMetadataBytes: pack?.metadataBytes ?? null,
      moduleCount: report?.moduleCount ?? null,
      moduleSourceBytes: report?.moduleBytes ?? null,
      inputFileCount: report?.inputFiles?.count ?? null,
      inputFileBytes: report?.inputFiles?.bytes ?? null,
      artifactCount: report?.artifactCount ?? null,
      artifactBytes: report?.artifactBytes ?? null,
      bytecodeBytes: report?.bytecodeBytes ?? null,
      manifestBytes: report?.manifestBytes ?? null,
    },
  };
}

export function buildResourcesDelta(baselineBuild, candidateBuild, baselineModules, candidateModules) {
  const b = summarizeBuildResources(baselineBuild);
  const c = summarizeBuildResources(candidateBuild);
  const metric = (key) => {
    const bv = b[key];
    const cv = c[key];
    const valid = typeof bv === "number" && typeof cv === "number";
    return {
      baseline: typeof bv === "number" ? bv : null,
      candidate: typeof cv === "number" ? cv : null,
      deltaBytes: key.endsWith("Bytes") && valid ? cv - bv : null,
      delta: valid ? cv - bv : null,
      deltaPct: valid ? round(relativeDelta(bv, cv)) : null,
      reductionPct: valid ? round(reductionPercent(bv, cv)) : null,
    };
  };
  return {
    baseline: b,
    candidate: c,
    metrics: {
      buildMs: metric("buildMs"),
      compilerUs: metric("compilerUs"),
      compilerPeakMemoryBytes: metric("compilerPeakMemoryBytes"),
      cacheBytes: metric("cacheBytes"),
      coldCacheBytes: metric("coldCacheBytes"),
      coldCacheFileCount: metric("coldCacheFileCount"),
      webBytes: metric("webBytes"),
      moduleBytes: metric("moduleBytes"),
      artifactBytes: metric("artifactBytes"),
      bytecodeBytes: metric("bytecodeBytes"),
      packBytes: metric("packBytes"),
    },
    moduleAttribution: (() => {
      const bGroups = baselineModules?.pack?.byGroup ?? {};
      const cGroups = candidateModules?.pack?.byGroup ?? {};
      const groups = {};
      for (const group of [...new Set([...Object.keys(bGroups), ...Object.keys(cGroups)])].sort()) {
        const bv = bGroups[group] ?? 0;
        const cv = cGroups[group] ?? 0;
        groups[group] = {
          baseline: bv,
          candidate: cv,
          deltaBytes: cv - bv,
          deltaPct: round(relativeDelta(bv, cv)),
          reductionPct: round(reductionPercent(bv, cv)),
        };
      }
      return {
        packGroups: groups,
        baselineModuleCount: baselineModules?.totals?.moduleCount ?? null,
        candidateModuleCount: candidateModules?.totals?.moduleCount ?? null,
        baselineModuleBytes: baselineModules?.totals?.moduleSourceBytes ?? null,
        candidateModuleBytes: candidateModules?.totals?.moduleSourceBytes ?? null,
        baselineArtifactBytes: baselineModules?.totals?.artifactBytes ?? null,
        candidateArtifactBytes: candidateModules?.totals?.artifactBytes ?? null,
      };
    })(),
  };
}

async function sha256Slice(filePath, start, length) {
  const hash = crypto.createHash("sha256");
  const stream = fs.createReadStream(filePath, { start, end: start + length - 1 });
  await new Promise((resolve, reject) => {
    stream.on("error", reject);
    stream.on("data", (chunk) => hash.update(chunk));
    stream.on("end", resolve);
  });
  return hash.digest("hex");
}

function resolveReferencedPath(rawPath, searchDirs) {
  if (!rawPath || typeof rawPath !== "string") return null;
  if (path.isAbsolute(rawPath)) return fs.existsSync(rawPath) ? path.resolve(rawPath) : null;
  for (const dir of searchDirs) {
    if (!dir) continue;
    const candidate = path.resolve(dir, rawPath);
    if (fs.existsSync(candidate)) return candidate;
  }
  return null;
}

function makeCheck(checks, id, ok, detail) {
  checks.push({ id, ok: Boolean(ok), detail: detail ?? null });
  return Boolean(ok);
}

/**
 * Fail-closed verification of ledger structure, arithmetic reconciliation,
 * pack/attribution invariants, real artifact digests and build-report binding.
 */
export async function verifyLedger(ledger, options = {}) {
  const baseDir = options.baseDir ?? process.cwd();
  const ledgerDir = options.ledgerDir ?? baseDir;
  const searchDirs = [baseDir, ledgerDir, process.cwd()];
  const checks = [];
  const errors = [];
  const checkedFiles = [];
  const missingFiles = [];
  const warnings = [];
  const fail = (id, detail) => {
    makeCheck(checks, id, false, detail);
    errors.push(`${id}: ${detail}`);
  };
  const pass = (id, detail) => makeCheck(checks, id, true, detail);
  if (!ledger || typeof ledger !== "object" || Array.isArray(ledger)) {
    return {
      ok: false, status: "failed", verifiedAt: new Date().toISOString(), checks: [],
      errors: ["ledger: not a JSON object"], checkedFiles: [], missingFiles: [], warnings: [],
    };
  }
  if (ledger.kind !== "ledger" || ledger.schemaVersion !== SCHEMA_VERSION) {
    fail("schema", `expected kind=ledger schemaVersion=${SCHEMA_VERSION}, got kind=${JSON.stringify(ledger.kind)} schemaVersion=${JSON.stringify(ledger.schemaVersion)}`);
  } else {
    pass("schema", `schemaVersion ${ledger.schemaVersion}`);
  }
  for (const key of ["runtimeBytes", "packBytes", "appBytes", "wholeBytes"]) {
    if (!isUint(ledger[key])) fail(`number.${key}`, `${key} must be a non-negative integer`);
  }
  if (ledger.wholeExecutableBytes !== null && ledger.wholeExecutableBytes !== undefined && !isUint(ledger.wholeExecutableBytes)) {
    fail("number.wholeExecutableBytes", "wholeExecutableBytes must be a non-negative integer or null");
  }
  if (ledger.installedBundleBytes !== null && ledger.installedBundleBytes !== undefined && !isUint(ledger.installedBundleBytes)) {
    fail("number.installedBundleBytes", "installedBundleBytes must be a non-negative integer or null");
  }
  if (ledger.compressedBytes !== null && ledger.compressedBytes !== undefined && !isUint(ledger.compressedBytes)) {
    fail("number.compressedBytes", "compressedBytes must be a non-negative integer or null");
  }
  const dist = ledger.distribution;
  if (!dist || typeof dist !== "object" || !Array.isArray(dist.components) || !Array.isArray(dist.files)) {
    fail("distribution.structure", "distribution must contain components and files arrays");
  } else {
    let componentSum = 0;
    let componentError = false;
    for (const entry of dist.components) {
      if (!entry || typeof entry.component !== "string" || !isUint(entry.bytes)) {
        fail("distribution.component", `invalid component entry ${JSON.stringify(entry)}`);
        componentError = true;
        break;
      }
      componentSum += entry.bytes;
    }
    if (!componentError) {
      if (componentSum !== ledger.wholeBytes) fail("distribution.components.reconcile", `components sum ${componentSum} != wholeBytes ${ledger.wholeBytes}`);
      else pass("distribution.components.reconcile", `${componentSum} bytes in ${dist.components.length} components`);
    }
    let fileSum = 0;
    let fileError = false;
    for (const entry of dist.files) {
      if (!entry || typeof entry.path !== "string" || !isUint(entry.bytes)) {
        fail("distribution.file", `invalid distribution file entry ${JSON.stringify(entry)}`);
        fileError = true;
        break;
      }
      fileSum += entry.bytes;
    }
    if (!fileError) {
      if (fileSum !== ledger.wholeBytes) fail("distribution.files.reconcile", `files sum ${fileSum} != wholeBytes ${ledger.wholeBytes}`);
      else pass("distribution.files.reconcile", `${fileSum} bytes in ${dist.files.length} files`);
    }
    if (dist.runtimeBytes !== undefined && dist.runtimeBytes !== ledger.runtimeBytes) {
      fail("distribution.runtime", `distribution.runtimeBytes ${dist.runtimeBytes} != runtimeBytes ${ledger.runtimeBytes}`);
    }
    if (dist.packBytes !== undefined && dist.packBytes !== ledger.packBytes) {
      fail("distribution.pack", `distribution.packBytes ${dist.packBytes} != packBytes ${ledger.packBytes}`);
    }
  }
  const pack = ledger.pack;
  if (pack) {
    const packOk = typeof pack === "object" && isUint(pack.packBytes) && isUint(pack.entriesTotalBytes) &&
      isUint(pack.metadataBytes) && isUint(pack.entryCount) && Array.isArray(pack.entries);
    if (!packOk) {
      fail("pack.structure", "pack metadata summary is incomplete");
    } else {
      if (pack.packBytes !== ledger.packBytes) fail("pack.bytes", `pack summary ${pack.packBytes} != ledger packBytes ${ledger.packBytes}`);
      if (pack.entriesTotalBytes + pack.metadataBytes !== pack.packBytes) {
        fail("pack.layout", `entries ${pack.entriesTotalBytes} + metadata ${pack.metadataBytes} != pack ${pack.packBytes}`);
      }
      if (pack.entryCount !== pack.entries.length) fail("pack.entryCount", `entryCount ${pack.entryCount} != ${pack.entries.length}`);
      const entrySum = pack.entries.reduce((sum, entry) => sum + (isUint(entry?.bytes) ? entry.bytes : 0), 0);
      if (entrySum !== pack.entriesTotalBytes) fail("pack.entries", `entry bytes ${entrySum} != entriesTotalBytes ${pack.entriesTotalBytes}`);
      const byGroupSum = Object.values(pack.byGroup ?? {}).reduce((sum, value) => sum + (isUint(value) ? value : 0), 0);
      if (byGroupSum !== pack.entriesTotalBytes) fail("pack.byGroup", `byGroup bytes ${byGroupSum} != entriesTotalBytes ${pack.entriesTotalBytes}`);
      const byMimeSum = Object.values(pack.byMime ?? {}).reduce((sum, value) => sum + (isUint(value) ? value : 0), 0);
      if (byMimeSum !== pack.entriesTotalBytes) fail("pack.byMime", `byMime bytes ${byMimeSum} != entriesTotalBytes ${pack.entriesTotalBytes}`);
      if (ledger.artifact?.pack && ledger.artifact.pack.bytes !== pack.packBytes) {
        fail("pack.artifact", `artifact.pack.bytes ${ledger.artifact.pack.bytes} != pack.packBytes ${pack.packBytes}`);
      }
      if (!errors.some((entry) => entry.startsWith("pack."))) pass("pack.reconcile", `${pack.entryCount} entries, ${pack.packBytes} bytes`);
    }
  }
  const attr = ledger.attribution;
  if (attr) {
    if (!attr.categories || typeof attr.categories !== "object" || !isUint(attr.totalBytes)) {
      fail("attribution.structure", "attribution needs categories and totalBytes");
    } else {
      let sum = 0;
      for (const category of CATEGORIES) {
        const bytes = attr.categories[category];
        if (!isUint(bytes)) {
          fail("attribution.category", `category ${category} is missing or not a non-negative integer`);
          continue;
        }
        sum += bytes;
      }
      if (sum !== attr.totalBytes) fail("attribution.reconcile", `categories sum ${sum} != totalBytes ${attr.totalBytes}`);
      else pass("attribution.reconcile", `${attr.totalBytes} bytes across ${CATEGORIES.length} categories`);
      if (attr.totalBytes !== ledger.runtimeBytes) {
        fail("attribution.runtime", `attribution total ${attr.totalBytes} != runtimeBytes ${ledger.runtimeBytes}`);
      }
      if (attr.diagnostics?.unknown?.reasons && typeof attr.diagnostics.unknown.reasons === "object") {
        const reasons = attr.diagnostics.unknown.reasons;
        const reasonSum = Object.values(reasons).reduce((total, value) => total + (isUint(value) ? value : 0), 0);
        if (reasonSum !== attr.categories.unknown) fail("attribution.unknownReasons", `unknown reasons sum ${reasonSum} != unknown ${attr.categories.unknown}`);
      }
      if (Array.isArray(attr.owners)) {
        const ownerSum = attr.owners.reduce((total, entry) => total + (isUint(entry?.bytes) ? entry.bytes : 0), 0);
        if (ownerSum !== attr.totalBytes) fail("attribution.owners", `owner bytes ${ownerSum} != totalBytes ${attr.totalBytes}`);
      }
    }
  }
  if (options.verifyFiles !== false) {
    const hashCache = new Map();
    const hashFile = async (abs) => {
      if (!hashCache.has(abs)) hashCache.set(abs, await sha256File(abs));
      return hashCache.get(abs);
    };
    const checkFile = async (rawPath, role, expectedBytes, expectedSha, slice = null) => {
      const abs = resolveReferencedPath(rawPath, searchDirs);
      if (!abs) {
        missingFiles.push({ path: rawPath, role });
        fail(`file.${role}.exists`, `referenced ${role} file is missing: ${rawPath}`);
        return null;
      }
      const stat = fs.statSync(abs);
      let ok = true;
      const comparedBytes = slice ? slice.length : stat.size;
      if (expectedBytes !== null && expectedBytes !== undefined && comparedBytes !== expectedBytes) {
        fail(`file.${role}.size`, `${role} size ${comparedBytes} != recorded ${expectedBytes} (${rawPath})`);
        ok = false;
      }
      if (slice && (slice.offset < 0 || slice.offset + slice.length > stat.size)) {
        fail(`file.${role}.slice`, `slice ${slice.offset}+${slice.length} exceeds ${role} file size ${stat.size}`);
        ok = false;
      }
      let actualSha = null;
      if (expectedSha) {
        if (slice) {
          if (slice.offset < 0 || slice.offset + slice.length > stat.size) {
            fail(`file.${role}.slice`, `pack slice ${slice.offset}+${slice.length} exceeds ${role} file size ${stat.size}`);
            ok = false;
          } else {
            actualSha = await sha256Slice(abs, slice.offset, slice.length);
          }
        } else {
          actualSha = await hashFile(abs);
        }
        if (actualSha && actualSha !== expectedSha) {
          fail(`file.${role}.sha256`, `${role} digest ${actualSha.slice(0, 16)}… != recorded ${expectedSha.slice(0, 16)}… (${rawPath})`);
          ok = false;
        }
      }
      const key = `${role}:${abs}:${slice ? `${slice.offset}:${slice.length}` : ""}`;
      if (!checkedFiles.some((entry) => entry.key === key)) {
        checkedFiles.push({
          key, path: rawPath, resolvedPath: abs, role, bytes: comparedBytes,
          expectedBytes: expectedBytes ?? null,
          sha256: actualSha,
          expectedSha256: expectedSha ?? null,
          slice: slice ?? null,
          ok,
        });
      }
      if (ok) pass(`file.${role}`, `${role} ${rawPath} verified`);
      return { abs, stat, actualSha };
    };
    const artifact = ledger.artifact;
    if (!artifact || typeof artifact !== "object") {
      fail("artifact.structure", "artifact metadata is missing");
    } else {
      const artifactKind = artifact.kind;
      const distFiles = Array.isArray(dist?.files) ? dist.files : [];
      const seen = new Set();
      for (const file of distFiles) {
        const abs = resolveReferencedPath(file.path, searchDirs);
        const key = `${file.role ?? "file"}:${abs ?? file.path}`;
        if (seen.has(key)) continue;
        seen.add(key);
        await checkFile(file.path, file.role ?? "file", file.bytes, null);
      }
      if (artifactKind !== "bundle" && artifact.path) {
        await checkFile(artifact.path, "artifact", artifact.bytes, artifact.sha256 ?? null);
      }
      if (artifactKind === "bundle" && artifact.path) {
        const abs = resolveReferencedPath(artifact.path, searchDirs);
        if (abs) {
          const stat = fs.statSync(abs);
          if (artifact.bytes !== undefined && artifact.bytes !== stat.size && !fs.statSync(abs).isDirectory()) {
            fail("file.artifact.size", `artifact size ${stat.size} != ${artifact.bytes}`);
          } else {
            pass("file.artifact", `bundle ${artifact.path} present`);
          }
        } else {
          missingFiles.push({ path: artifact.path, role: "artifact" });
          fail("file.artifact.exists", `bundle path is missing: ${artifact.path}`);
        }
      }
      const primaryExecutable = artifactKind === "bundle"
        ? (distFiles.find((entry) => entry.role === "executable")?.path ?? artifact.runtime?.path ?? null)
        : artifact.path;
      const runtimePath = artifact.runtime?.path ?? primaryExecutable;
      if (runtimePath) {
        let prefix = null;
        if (ledger.runtimeBytes !== undefined && artifact.runtime?.source !== "explicit-runtime" &&
            (artifactKind === "appended-binary" || artifactKind === "bundle")) {
          const resolved = resolveReferencedPath(runtimePath, searchDirs);
          if (resolved) prefix = { offset: 0, length: ledger.runtimeBytes };
        }
        await checkFile(runtimePath, "runtime", null, artifact.runtime?.sha256 ?? null, prefix);
      }
      if (artifact.pack?.path) {
        const packPath = artifact.pack.path;
        const archive = artifact.pack;
        if (archive.container === "appended" && typeof archive.offset === "number") {
          const absoluteExec = resolveReferencedPath(packPath, searchDirs);
          if (!absoluteExec) {
            missingFiles.push({ path: packPath, role: "pack" });
            fail("file.pack.exists", `appended pack file is missing: ${packPath}`);
          } else {
            const stat = fs.statSync(absoluteExec);
            if (archive.bytes === undefined || archive.offset + archive.bytes > stat.size) {
              fail("file.pack.slice", `appended pack slice ${archive.offset}+${archive.bytes} exceeds ${stat.size}`);
            } else {
              await checkFile(packPath, "pack", archive.bytes, archive.sha256 ?? null,
                { offset: archive.offset, length: archive.bytes });
            }
          }
        } else {
          await checkFile(packPath, "pack", archive.bytes, archive.sha256 ?? null);
        }
      }
      if (artifact.installer?.path) {
        await checkFile(artifact.installer.path, "installer", artifact.installer.bytes, artifact.installer.sha256 ?? null);
      }
      for (const helper of artifact.helpers ?? []) {
        if (helper?.type === "file") await checkFile(helper.path, "helper", helper.bytes, null);
      }
      const effectiveBuildResources = options.buildResources ?? ledger.buildResources ?? null;
      const supplementalReport = effectiveBuildResources?.report ?? null;
      if (supplementalReport?.path) {
        const reportFile = await checkFile(supplementalReport.path, "build-report", null, supplementalReport.sha256 ?? null);
        if (reportFile) {
          if (supplementalReport.selectedRuntime?.templateSha256 && artifact.runtime?.sha256 &&
              supplementalReport.selectedRuntime.templateSha256 !== artifact.runtime.sha256) {
            fail("build-report.runtimeBinding",
              `build report selected runtime ${supplementalReport.selectedRuntime.templateSha256.slice(0, 16)}… != ledger runtime ${artifact.runtime.sha256.slice(0, 16)}…`);
          } else if (supplementalReport.selectedRuntime?.templateSha256) {
            pass("build-report.runtimeBinding", "selected runtime digest matches ledger runtime");
          }
          if (supplementalReport.packBytes !== null && supplementalReport.packBytes !== undefined && ledger.packBytes !== undefined &&
              supplementalReport.packBytes !== ledger.packBytes) {
            fail("build-report.packBytes", `build report packBytes ${supplementalReport.packBytes} != ledger ${ledger.packBytes}`);
          }
          if (supplementalReport.outputBytes !== null && supplementalReport.outputBytes !== undefined &&
              ledger.wholeExecutableBytes !== null && ledger.wholeExecutableBytes !== undefined &&
              supplementalReport.outputBytes !== ledger.wholeExecutableBytes) {
            fail("build-report.outputBytes", `build report outputBytes ${supplementalReport.outputBytes} != ledger wholeExecutableBytes ${ledger.wholeExecutableBytes}`);
          }
        }
      }
      for (const cache of [...(effectiveBuildResources?.caches ?? []), ...(effectiveBuildResources?.coldCaches ?? [])]) {
        if (!cache?.path) continue;
        const abs = resolveReferencedPath(cache.path, searchDirs);
        if (!abs) {
          missingFiles.push({ path: cache.path, role: cache.role ?? "cache" });
          fail("file.cache.exists", `cache path is missing: ${cache.path}`);
          continue;
        }
        const measured = measureCachePath(abs, { baseDir, role: cache.role ?? "cache" });
        if (measured.bytes !== cache.bytes || measured.digest !== cache.digest) {
          checkedFiles.push({
            path: cache.path, resolvedPath: abs, role: cache.role ?? "cache", cache: true,
            bytes: measured.bytes, expectedBytes: cache.bytes, sha256: measured.digest,
            expectedSha256: cache.digest ?? null, ok: false,
          });
          fail("file.cache.digest", `cache ${cache.path} changed (${measured.bytes} bytes/${measured.digest.slice(0, 12)}… vs ${cache.bytes}/${String(cache.digest ?? "").slice(0, 12)}…)`);
        } else {
          checkedFiles.push({
            path: cache.path, resolvedPath: abs, role: cache.role ?? "cache", cache: true,
            bytes: measured.bytes, expectedBytes: cache.bytes, sha256: measured.digest,
            expectedSha256: cache.digest ?? null, ok: true,
          });
          pass("file.cache", `${cache.role ?? "cache"} ${cache.path} verified`);
        }
      }
    }
  }
  const ok = errors.length === 0;
  return {
    ok,
    status: ok ? "verified" : "failed",
    verifiedAt: new Date().toISOString(),
    baseDir,
    checks,
    errors,
    warnings,
    missingFiles,
    checkedFiles: checkedFiles.map(({ key, ...rest }) => rest),
    verificationKind: "ledger",
  };
}

export function compareBuildEvidence(baselineLedger, candidateLedger, baselineSupplement, candidateSupplement) {
  const baselineBuild = mergeSupplementalBuildResources(baselineLedger, baselineSupplement);
  const candidateBuild = mergeSupplementalBuildResources(candidateLedger, candidateSupplement);
  const baselineModules = deriveModuleAttribution(baselineLedger, baselineBuild);
  const candidateModules = deriveModuleAttribution(candidateLedger, candidateBuild);
  const errors = [];
  const bReport = baselineBuild?.report ?? null;
  const cReport = candidateBuild?.report ?? null;
  if (bReport && cReport) {
    if (bReport.inputSha256 && cReport.inputSha256 && bReport.inputSha256 !== cReport.inputSha256) {
      errors.push(`baseline and candidate build reports have different inputSha256 (${bReport.inputSha256} vs ${cReport.inputSha256})`);
    }
    if (baselineLedger.fixture && candidateLedger.fixture && baselineLedger.fixture !== candidateLedger.fixture) {
      errors.push(`fixture labels differ (${baselineLedger.fixture} vs ${candidateLedger.fixture})`);
    }
  }
  return {
    baseline: summarizeBuildResources(baselineBuild),
    candidate: summarizeBuildResources(candidateBuild),
    delta: buildResourcesDelta(baselineBuild, candidateBuild, baselineModules, candidateModules),
    moduleAttribution: { baseline: baselineModules, candidate: candidateModules },
    errors,
  };
}
