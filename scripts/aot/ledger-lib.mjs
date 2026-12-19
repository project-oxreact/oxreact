// SPDX-License-Identifier: MIT
// Measurement, comparison and fixture-suite logic for the M0 size ledger.

import fs from "node:fs";
import path from "node:path";

import {
  CATEGORIES,
  LedgerError,
  SCHEMA_VERSION,
  cwdRelative,
  emptyCategoryMap,
  reductionPercent,
  relativeDelta,
  round,
  sha256Buffer,
  sha256File,
} from "./ledger-common.mjs";
import { attributeLldMapFile, parseContainer } from "./ledger-map.mjs";
import {
  buildResourcesDelta,
  compareBuildEvidence,
  containerOs,
  deriveModuleAttribution,
  inferPlatform,
  measureBuildSupplement,
  mergeSupplementalBuildResources,
  normalizeArch,
  parsePlatformId,
  summarizeBuildResources,
} from "./ledger-build.mjs";
import {
  compressBufferToSize,
  compressFileToSize,
  locatePackTrailer,
  parsePack,
  parsePackFromFile,
  parseCompressionList,
  tarRegularFiles,
} from "./ledger-pack.mjs";

const OXPK_MAGIC = Buffer.from([0x4f, 0x58, 0x50, 0x4b, 0x00, 0x01, 0x00, 0x00]);
const OXPK_V2_MAGIC = Buffer.from([0x4f, 0x58, 0x50, 0x4b, 0x00, 0x02, 0x00, 0x00]);

function statOrThrow(filePath, label) {
  try {
    return fs.statSync(filePath);
  } catch (error) {
    throw new LedgerError("MISSING_FILE", `${label} not found: ${filePath} (${error.code ?? error.message})`, { path: filePath });
  }
}

function displayPath(filePath) {
  const relative = cwdRelative(filePath);
  return relative ?? filePath;
}

function artifactDisplayPath(filePath) {
  const relative = cwdRelative(filePath);
  return relative ?? filePath;
}

function readFileOrThrow(filePath, code, label) {
  try {
    return fs.readFileSync(filePath);
  } catch (error) {
    throw new LedgerError(code, `cannot read ${label} ${filePath}: ${error.message}`, { path: filePath });
  }
}

function walkDirectory(root) {
  const entries = [];
  let totalBytes = 0;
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
        entries.push({ path: rel, abs, type: "symlink", bytes: 0 });
      } else if (stat.isDirectory()) {
        entries.push({ path: rel, abs, type: "directory", bytes: 0 });
        visit(abs, rel);
      } else if (stat.isFile()) {
        entries.push({ path: rel, abs, type: "file", bytes: stat.size });
        totalBytes += stat.size;
      } else {
        entries.push({ path: rel, abs, type: "other", bytes: 0 });
      }
    }
  };
  visit(root, "");
  return { totalBytes, entries };
}

function expandHelperPaths(helperPaths, baseDir) {
  const result = [];
  let totalBytes = 0;
  const files = [];
  for (const input of helperPaths) {
    const abs = path.resolve(baseDir, input);
    const stat = statOrThrow(abs, "helper");
    if (stat.isFile()) {
      const tarPath = `helpers/${path.basename(abs)}`;
      result.push({ path: displayPath(abs), bytes: stat.size, type: "file" });
      files.push({ abs, tarPath, bytes: stat.size, role: "helper" });
      totalBytes += stat.size;
    } else if (stat.isDirectory()) {
      const walk = walkDirectory(abs);
      result.push({ path: displayPath(abs), bytes: walk.totalBytes, type: "directory" });
      for (const entry of walk.entries) {
        if (entry.type === "file") {
          files.push({ abs: entry.abs, tarPath: `helpers/${entry.path}`, bytes: entry.bytes, role: "helper" });
        }
      }
      totalBytes += walk.totalBytes;
    } else {
      throw new LedgerError("BAD_ARGUMENT", `helper path is not a regular file or directory: ${abs}`);
    }
  }
  return { entries: result, totalBytes, files };
}

function zeroValue(value) {
  return Number.isFinite(value) ? value : null;
}

async function hashIfFile(filePath) {
  if (!filePath) return null;
  return sha256File(filePath);
}

function detectIsPackBuffer(buffer) {
  return buffer.length >= 8 &&
    (buffer.subarray(0, 8).equals(OXPK_MAGIC) || buffer.subarray(0, 8).equals(OXPK_V2_MAGIC));
}

function packMetadataSummary(pack) {
  return {
    formatVersion: pack.formatVersion,
    magic: pack.magic,
    container: pack.container,
    offset: pack.offset,
    archiveBytes: pack.archiveBytes,
    packBytes: pack.packBytes,
    entryCount: pack.entryCount,
    dataOffset: pack.dataOffset,
    indexBytes: pack.indexBytes,
    stringPoolBytes: pack.stringPoolBytes,
    v2TableBytes: pack.v2TableBytes,
    entriesTotalBytes: pack.entriesTotalBytes,
    metadataBytes: pack.metadataBytes,
    paddingAndGapsBytes: pack.paddingAndGapsBytes,
    crc32: pack.crc32,
    crcValid: true,
    trailer: pack.trailer,
    byMime: Object.fromEntries(Object.entries(pack.byMime).sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))),
    byGroup: Object.fromEntries(Object.entries(pack.byGroup).sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))),
    entries: pack.entries.map((entry) => ({
      path: entry.path,
      mime: entry.mime,
      group: entry.group,
      bytes: entry.bytes,
      offset: entry.offset,
    })),
  };
}

function makeMetricDelta(baseline, candidate) {
  const b = Number.isFinite(baseline) ? baseline : null;
  const c = Number.isFinite(candidate) ? candidate : null;
  return {
    baseline: b,
    candidate: c,
    deltaBytes: b !== null && c !== null ? c - b : null,
    deltaPct: b !== null && c !== null ? round(relativeDelta(b, c)) : null,
    reductionPct: b !== null && c !== null ? round(reductionPercent(b, c)) : null,
  };
}

export function summarizePairedResults(value, source = null) {
  if (value === null || value === undefined) return null;
  if (typeof value !== "object") return { source, kind: "raw", value: String(value) };
  if (Array.isArray(value)) {
    return {
      source,
      kind: "array",
      results: value.map((entry, index) => summarizePairedResults(entry, source ? `${source}[${index}]` : `[${index}]`)),
    };
  }
  if (value.workloads && typeof value.workloads === "object" && !Array.isArray(value.workloads)) {
    const workloads = {};
    for (const [name, workload] of Object.entries(value.workloads)) {
      if (!workload || typeof workload !== "object") {
        workloads[name] = { status: null, paired: null };
        continue;
      }
      const paired = workload.paired ?? workload.pairedComparison ?? workload.comparison ?? null;
      const entry = {};
      if (typeof workload.status === "string") entry.status = workload.status;
      const pick = (key) => {
        if (workload[key] !== undefined) return workload[key];
        if (paired && typeof paired === "object" && paired[key] !== undefined) return paired[key];
        return undefined;
      };
      for (const key of ["pairedDeltaPct", "medianDeltaPct", "ci95Pct", "noiseStatus", "pairs", "n",
        "baselineMedian", "candidateMedian", "baselineValue", "candidateValue", "verdict"]) {
        const found = pick(key);
        if (found !== undefined) entry[key] = found;
      }
      if (paired && typeof paired === "object") entry.paired = paired;
      if (workload.summary && typeof workload.summary === "object" &&
          (workload.summary.median !== undefined || workload.summary.n !== undefined)) {
        const summary = {};
        for (const key of ["n", "median", "mean", "p50", "p95", "min", "max", "sd"]) {
          if (workload.summary[key] !== undefined) summary[key] = workload.summary[key];
        }
        entry.workloadSummary = summary;
      }
      workloads[name] = entry;
    }
    const result = { source, kind: "benchmark-report", workloads };
    if (value.mode !== undefined) result.mode = value.mode;
    if (value.gates?.verdict !== undefined) result.verdict = value.gates.verdict;
    if (value.gates?.promotionAllowed !== undefined) result.promotionAllowed = value.gates.promotionAllowed;
    return result;
  }
  if (value.fixtures !== undefined || value.results !== undefined) {
    let fixtures = value.fixtures ?? value.results;
    if (typeof fixtures !== "object" || fixtures === null || Array.isArray(fixtures)) {
      // Preserve arrays as supplied; callers can inspect every entry.
    }
    return {
      source,
      kind: "fixtures",
      ...(value.label !== undefined ? { label: value.label } : {}),
      fixtures,
    };
  }
  let rest;
  try {
    rest = JSON.parse(JSON.stringify(value));
  } catch {
    rest = String(value);
  }
  return { source, kind: "provided", results: rest };
}

export async function measureArtifact(options = {}) {
  if (!options.artifactPath) {
    throw new LedgerError("BAD_ARGUMENT", "measure requires an artifact path");
  }
  const baseDir = options.baseDir ?? process.cwd();
  const artifactPath = path.resolve(baseDir, options.artifactPath);
  const artifactStat = statOrThrow(artifactPath, "artifact");
  const compressionMethods = parseCompressionList(options.compression);
  const timeoutMs = options.timeoutMs ?? 180_000;
  if (!Number.isFinite(timeoutMs) || timeoutMs <= 0) {
    throw new LedgerError("BAD_ARGUMENT", "timeout-ms must be a positive number");
  }
  const runtimePath = options.runtimePath ? path.resolve(baseDir, options.runtimePath) : null;
  const packPath = options.packPath ? path.resolve(baseDir, options.packPath) : null;
  const mapPath = options.mapPath ? path.resolve(baseDir, options.mapPath) : null;
  const installerPath = options.installerPath ? path.resolve(baseDir, options.installerPath) : null;
  if (runtimePath) statOrThrow(runtimePath, "runtime");
  if (packPath) statOrThrow(packPath, "pack");
  if (mapPath) statOrThrow(mapPath, "map");
  if (installerPath) statOrThrow(installerPath, "installer");
  let explicitPlatform = null;
  if (options.platform !== undefined && options.platform !== null && options.platform !== "") {
    explicitPlatform = parsePlatformId(options.platform);
    if (!explicitPlatform) {
      throw new LedgerError("BAD_ARGUMENT", `invalid platform id ${JSON.stringify(options.platform)} (expected e.g. linux-x64, darwin-arm64, win32-x64)`);
    }
  }

  const warnings = [];
  const buildSupplement = await measureBuildSupplement({
    buildReportPath: options.buildReportPath ?? options.buildReport ?? options.reportPath,
    cachePaths: options.cachePaths ?? options.cache,
    coldCachePaths: options.coldCachePaths ?? options.coldCache,
    buildMs: options.buildMs,
    compilerPeakMemoryBytes: options.compilerPeakMemoryBytes,
  }, baseDir);
  warnings.push(...buildSupplement.buildResources.warnings);
  const distributionRefs = []; // actual files included in the installed/download distribution
  const addRef = (abs, role, tarPath = null) => {
    const stat = statOrThrow(abs, `${role} file`);
    if (!stat.isFile()) throw new LedgerError("BAD_ARGUMENT", `${role} is not a regular file: ${abs}`);
    const entry = {
      abs,
      path: displayPath(abs),
      role,
      bytes: stat.size,
      tarPath: tarPath ?? path.basename(abs),
    };
    const duplicate = distributionRefs.find((existing) => existing.abs === entry.abs);
    if (duplicate) {
      // Do not count one physical file twice.
      return duplicate;
    }
    distributionRefs.push(entry);
    return entry;
  };

  let artifactKind;
  let artifactBuffer = null;
  let artifactSha256 = null;
  let container = null;
  let containerBuffer = null;
  let containerSource = null;
  let bundleWalk = null;
  let executablePath = null;
  let executableFileBytes = null;
  let pack = null;
  let packTrailer = null;
  let packSourcePath = null;
  let packInBundle = false;
  let bundlePackBytes = 0;
  let runtimeFileBytes = null;
  let runtimeFileSha256 = null;
  let runtimeSource = "none";
  let runtimeBytes = 0;
  let prePackPaddingBytes = 0;
  let trailerBytes = 0;
  let executableDeltaBytes = 0;
  let otherBundleBytes = 0;
  let packBytes = 0;
  let wholeExecutableBytes = null;
  let bundleTotalBytes = null;

  const helpers = expandHelperPaths(options.helpers ?? [], baseDir);
  for (const file of helpers.files) addRef(file.abs, "helper", file.tarPath);

  const parseStandalonePackFile = (absPath, role) => {
    const buffer = readFileOrThrow(absPath, "MALFORMED_PACK", role);
    if (!detectIsPackBuffer(buffer)) {
      throw new LedgerError("MALFORMED_PACK", `${role} is not an OXPK archive: ${absPath}`);
    }
    const parsed = parsePack(buffer, {
      packLen: buffer.length,
      container: "standalone",
      archiveBytes: buffer.length,
      offset: 0,
    });
    return { pack: parsed, buffer, sha256: sha256Buffer(buffer), fileBytes: buffer.length };
  };

  if (artifactStat.isDirectory()) {
    artifactKind = "bundle";
    bundleWalk = walkDirectory(artifactPath);
    bundleTotalBytes = bundleWalk.totalBytes;
    const fileEntries = bundleWalk.entries.filter((entry) => entry.type === "file");
    for (const entry of fileEntries) {
      addRef(entry.abs, "bundle", entry.path);
    }
    // Find the primary executable of a macOS-style bundle.
    const macosDir = path.join(artifactPath, "Contents", "MacOS");
    if (fs.existsSync(macosDir) && fs.statSync(macosDir).isDirectory()) {
      const candidates = fs.readdirSync(macosDir).sort()
        .map((name) => path.join(macosDir, name))
        .filter((p) => {
          try {
            return fs.statSync(p).isFile();
          } catch {
            return false;
          }
        });
      if (candidates.length > 0) executablePath = candidates[0];
    }
    if (!executablePath) {
      // Generic distribution directory: look for a recognizable executable file magic.
      for (const entry of fileEntries) {
        if (entry.bytes < 4) continue;
        let head;
        const fd = fs.openSync(entry.abs, "r");
        try {
          head = Buffer.alloc(Math.min(64, entry.bytes));
          fs.readSync(fd, head, 0, head.length, 0);
        } finally {
          fs.closeSync(fd);
        }
        const isElf = head.length >= 4 && head[0] === 0x7f && head[1] === 0x45 && head[2] === 0x4c && head[3] === 0x46;
        const isPe = head.length >= 2 && head[0] === 0x4d && head[1] === 0x5a;
        const magic = head.length >= 4 ? head.readUInt32LE(0) : 0;
        const isMachO = magic === 0xfeedfacf || magic === 0xfeedface;
        if (isElf || isPe || isMachO) {
          executablePath = entry.abs;
          break;
        }
      }
    }
    if (executablePath) {
      const exeStat = fs.statSync(executablePath);
      executableFileBytes = exeStat.size;
      executablePath = fs.realpathSync(executablePath);
      containerBuffer = readFileOrThrow(executablePath, "READ_FAILED", "bundle executable");
      container = parseContainer(containerBuffer);
      containerSource = executablePath;
      runtimeFileSha256 = sha256Buffer(containerBuffer);
      const foundTrailer = locatePackTrailer(containerBuffer);
      if (foundTrailer) {
        packTrailer = foundTrailer;
        const parsed = parsePackFromFile(containerBuffer, "binary");
        if (!parsed) throw new LedgerError("MALFORMED_TRAILER", "trailer disappeared while parsing bundle executable");
        pack = parsed.pack;
        packTrailer = parsed.trailer;
        packSourcePath = executablePath;
        runtimeBytes = container.kind !== "unknown"
          ? container.imageEnd
          : foundTrailer.packOffset;
        runtimeSource = container.kind !== "unknown" ? "container-image-end" : "pack-offset";
        if (runtimeBytes > foundTrailer.packOffset) {
          throw new LedgerError("MALFORMED_TRAILER", `container image end ${runtimeBytes} exceeds appended pack offset ${foundTrailer.packOffset}`);
        }
        prePackPaddingBytes = foundTrailer.packOffset - runtimeBytes;
        trailerBytes = foundTrailer.trailerBytes;
        runtimeFileBytes = runtimeBytes;
        runtimeFileSha256 = sha256Buffer(containerBuffer.subarray(0, runtimeBytes));
        addRef(executablePath, "executable", path.relative(artifactPath, executablePath).replaceAll(path.sep, "/"));
      } else {
        runtimeBytes = executableFileBytes;
        runtimeSource = "executable-file-size";
        runtimeFileBytes = runtimeBytes;
        executableDeltaBytes = 0;
      }
    }
    // Standalone pack: explicit --pack wins, else Contents/Resources/app.oxpak, else root app.oxpak.
    let standalonePackCandidate = null;
    if (packPath) {
      standalonePackCandidate = packPath;
    } else {
      for (const candidate of [path.join(artifactPath, "Contents", "Resources", "app.oxpak"), path.join(artifactPath, "app.oxpak")]) {
        if (fs.existsSync(candidate) && fs.statSync(candidate).isFile()) {
          standalonePackCandidate = candidate;
          break;
        }
      }
    }
    if (standalonePackCandidate) {
      if (packTrailer) {
        if (pack.source !== undefined) {
          warnings.push("both an appended executable pack and a standalone .oxpak were present; using the appended pack");
        }
      } else {
        const parsed = parseStandalonePackFile(standalonePackCandidate, "pack");
        pack = parsed.pack;
        packSourcePath = standalonePackCandidate;
        const realBundle = fs.realpathSync(artifactPath);
        const realPack = fs.realpathSync(standalonePackCandidate);
        packInBundle = realPack === realBundle || realPack.startsWith(`${realBundle}${path.sep}`);
        if (packInBundle) {
          const rel = path.relative(realBundle, realPack).replaceAll(path.sep, "/");
          // The pack is already in bundleTotal and in distributionRefs (walkDirectory).
          packInBundle = true;
          bundlePackBytes = parsed.fileBytes;
          const existing = distributionRefs.find((entry) => entry.abs === realPack);
          if (!existing) {
            bundlePackBytes = 0;
            packInBundle = false;
          } else {
            existing.role = "pack";
            existing.tarPath = rel;
          }
        } else {
          addRef(standalonePackCandidate, "pack", path.basename(standalonePackCandidate));
        }
        if (executablePath && runtimeBytes === 0) {
          runtimeBytes = executableFileBytes;
          runtimeSource = "executable-file-size";
        }
      }
    }
    if (runtimePath && !packTrailer) {
      // Explicit runtime overrides container attribution for an unpacked executable.
      runtimeFileBytes = fs.statSync(runtimePath).size;
      runtimeFileSha256 = await sha256File(runtimePath);
      runtimeBytes = runtimeFileBytes;
      runtimeSource = "explicit-runtime";
      if (executableFileBytes !== null) {
        executableDeltaBytes = executableFileBytes - runtimeBytes;
        if (executableDeltaBytes < 0) {
          throw new LedgerError("BAD_ARGUMENT", `explicit runtime (${runtimeBytes} bytes) is larger than the bundle executable (${executableFileBytes} bytes)`);
        }
      }
    } else if (runtimePath && packTrailer) {
      const explicitSize = fs.statSync(runtimePath).size;
      if (explicitSize <= packTrailer.packOffset) {
        const runtimeBuffer = readFileOrThrow(runtimePath, "READ_FAILED", "runtime");
        container = parseContainer(runtimeBuffer);
        containerBuffer = runtimeBuffer;
        containerSource = runtimePath;
        runtimeBytes = explicitSize;
        prePackPaddingBytes = packTrailer.packOffset - explicitSize;
        runtimeSource = "explicit-runtime";
        runtimeFileBytes = explicitSize;
        runtimeFileSha256 = sha256Buffer(runtimeBuffer);
      } else {
        warnings.push("explicit runtime is larger than the bundle executable's appended pack offset; using the embedded runtime extent");
      }
    }
    if (executableFileBytes !== null && !packTrailer) {
      if (executableDeltaBytes === undefined || executableDeltaBytes === null || runtimeSource !== "explicit-runtime") {
        executableDeltaBytes = 0;
      }
    }
    packBytes = pack ? pack.packBytes : 0;
    if (pack && !packTrailer && packInBundle) {
      otherBundleBytes = bundleTotalBytes - (executableFileBytes ?? 0) - bundlePackBytes;
    } else if (pack && packTrailer) {
      // Decompose the executable file into runtime + padding + pack + trailer + tail, plus other bundle files.
      const tail = executableFileBytes - (runtimeBytes + prePackPaddingBytes + pack.packBytes + trailerBytes);
      if (tail < 0) {
        throw new LedgerError("MALFORMED_TRAILER", "appended pack extent is larger than the bundle executable file");
      }
      executableDeltaBytes = tail;
      otherBundleBytes = bundleTotalBytes - executableFileBytes;
    } else if (pack && !packInBundle) {
      otherBundleBytes = bundleTotalBytes - (executableFileBytes ?? 0);
    } else {
      otherBundleBytes = bundleTotalBytes - (executableFileBytes ?? 0);
    }
    if (otherBundleBytes < 0) throw new LedgerError("INTERNAL", "bundle component subtraction went negative");
    runtimeFileBytes = runtimeFileBytes ?? runtimeBytes;
    wholeExecutableBytes = executableFileBytes ?? null;
  } else {
    if (!artifactStat.isFile()) {
      throw new LedgerError("BAD_ARGUMENT", `artifact is not a regular file or directory: ${artifactPath}`);
    }
    artifactBuffer = readFileOrThrow(artifactPath, "READ_FAILED", "artifact");
    artifactSha256 = sha256Buffer(artifactBuffer);
    const isPackArtifact = detectIsPackBuffer(artifactBuffer) ||
      (artifactBuffer.length >= 4 && artifactBuffer.subarray(0, 4).toString("latin1") === "OXPK");
    if (!isPackArtifact && artifactPath.toLowerCase().endsWith(".oxpak")) {
      throw new LedgerError("MALFORMED_PACK", `artifact has an .oxpak extension but bad magic: ${artifactDisplayPath(artifactPath)}`);
    }
    let standalonePackParsed = null;
    if (isPackArtifact) {
      const parsed = parsePack(artifactBuffer, {
        packLen: artifactBuffer.length,
        container: "standalone",
        archiveBytes: artifactBuffer.length,
        offset: 0,
      });
      standalonePackParsed = { pack: parsed, sha256: artifactSha256, fileBytes: artifactBuffer.length };
      artifactKind = "pack";
    } else {
      container = parseContainer(artifactBuffer);
      containerBuffer = artifactBuffer;
      containerSource = artifactPath;
      const foundTrailer = locatePackTrailer(artifactBuffer);
      if (foundTrailer) {
        artifactKind = "appended-binary";
        const parsed = parsePackFromFile(artifactBuffer, "binary");
        if (!parsed) throw new LedgerError("MALFORMED_TRAILER", "trailer disappeared while parsing artifact");
        pack = parsed.pack;
        packTrailer = parsed.trailer;
        packSourcePath = artifactPath;
        runtimeBytes = container.kind !== "unknown"
          ? container.imageEnd
          : foundTrailer.packOffset;
        runtimeSource = container.kind !== "unknown" ? "container-image-end" : "pack-offset";
        if (runtimeBytes > foundTrailer.packOffset) {
          throw new LedgerError("MALFORMED_TRAILER", `container image end ${runtimeBytes} exceeds appended pack offset ${foundTrailer.packOffset}`);
        }
        prePackPaddingBytes = foundTrailer.packOffset - runtimeBytes;
        trailerBytes = foundTrailer.trailerBytes;
        runtimeFileBytes = runtimeBytes;
        addRef(artifactPath, "executable");
      } else {
        artifactKind = "binary";
        runtimeBytes = artifactBuffer.length;
        runtimeSource = "artifact-size";
        runtimeFileBytes = runtimeBytes;
        addRef(artifactPath, "executable");
      }
    }
    if (runtimePath) {
      const runtimeStat = statOrThrow(runtimePath, "runtime");
      const runtimeBuffer = readFileOrThrow(runtimePath, "READ_FAILED", "runtime");
      const runtimeContainer = parseContainer(runtimeBuffer);
      const runtimeSha = sha256Buffer(runtimeBuffer);
      if (artifactKind === "pack") {
        container = runtimeContainer;
        containerBuffer = runtimeBuffer;
        containerSource = runtimePath;
        runtimeBytes = runtimeStat.size;
        runtimeSource = "explicit-runtime";
        runtimeFileBytes = runtimeStat.size;
        runtimeFileSha256 = runtimeSha;
        addRef(runtimePath, "runtime");
        addRef(artifactPath, "pack");
      } else if (artifactKind === "appended-binary") {
        // Runtime file is authoritative for map attribution and the un-packed image.
        if (runtimeStat.size > packTrailer.packOffset) {
          throw new LedgerError("BAD_ARGUMENT", `explicit runtime (${runtimeStat.size} bytes) exceeds appended pack offset ${packTrailer.packOffset}`);
        }
        container = runtimeContainer;
        containerBuffer = runtimeBuffer;
        containerSource = runtimePath;
        runtimeBytes = runtimeStat.size;
        runtimeSource = "explicit-runtime";
        runtimeFileBytes = runtimeStat.size;
        runtimeFileSha256 = runtimeSha;
        prePackPaddingBytes = packTrailer.packOffset - runtimeBytes;
        // In components, runtime + prePackPadding still partitions the executable prefix.
        // artifact already added as executable; pack and trailer are inside it.
      } else {
        // A plain binary plus an explicit (usually identical) runtime path.
        const explicitSize = runtimeStat.size;
        container = runtimeContainer;
        containerBuffer = runtimeBuffer;
        containerSource = runtimePath;
        runtimeFileBytes = explicitSize;
        runtimeFileSha256 = runtimeSha;
        if (explicitSize === runtimeBytes) {
          runtimeSource = "explicit-runtime";
        } else {
          runtimeSource = "explicit-runtime-differs";
          if (explicitSize > runtimeBytes) {
            throw new LedgerError("BAD_ARGUMENT", `explicit runtime (${explicitSize} bytes) is larger than the artifact (${runtimeBytes} bytes)`);
          }
          warnings.push(`explicit runtime size ${explicitSize} differs from artifact size ${runtimeBytes}; the difference is recorded as executableDeltaBytes`);
          runtimeBytes = explicitSize;
          runtimeFileBytes = explicitSize;
        }
      }
    }
    if (packPath && !packTrailer) {
      if (artifactKind === "pack") {
        throw new LedgerError("BAD_ARGUMENT", "cannot combine --artifact <pack> with --pack <pack>");
      }
      const parsed = parseStandalonePackFile(packPath, "pack");
      pack = parsed.pack;
      packSourcePath = packPath;
      addRef(packPath, "pack", path.basename(packPath));
    } else if (packPath && packTrailer) {
      warnings.push("external --pack ignored because the artifact already contains an appended pack");
    }
    if (artifactKind === "pack") {
      if (!pack) pack = standalonePackParsed.pack;
      packSourcePath = packSourcePath ?? artifactPath;
      if (!runtimePath) {
        addRef(artifactPath, "pack");
        runtimeBytes = 0;
        runtimeSource = "none";
        runtimeFileBytes = 0;
      }
      const timeout = timeoutMs;
      // runtime + pack are both included in distributionRefs by the branches above.
      void timeout;
    } else if (!runtimePath && !pack) {
      // Plain binary alone; no pack.
    }
    packBytes = pack ? pack.packBytes : 0;
    if (artifactKind !== "pack") {
      wholeExecutableBytes = artifactStat.size;
      if (pack && !packTrailer) {
        // External pack is separate from the executable file.
        executableDeltaBytes = 0;
      } else if (pack && packTrailer) {
        const tail = artifactStat.size - (runtimeBytes + prePackPaddingBytes + pack.packBytes + trailerBytes);
        if (tail < 0) {
          throw new LedgerError("MALFORMED_TRAILER", "appended pack extent is larger than the artifact file");
        }
        // runtime + prePad + pack + trailer + tail == artifact file size
        // when the container image end equals runtimeBytes; if explicit runtime
        // was used, runtime + prePad still equal packOffset.
        executableDeltaBytes = tail;
      } else {
        const delta = artifactStat.size - runtimeBytes;
        if (delta < 0) {
          throw new LedgerError("BAD_ARGUMENT", `runtime size ${runtimeBytes} exceeds artifact size ${artifactStat.size}`);
        }
        executableDeltaBytes = delta;
      }
    } else {
      wholeExecutableBytes = null;
      // If runtimePath was provided, wholeExecutableBytes is runtime? pack is primary;
      // keep null since the artifact itself is not an executable.
    }
    if (artifactKind === "pack" && runtimePath) {
      // wholeExecutableBytes refers to the executable runtime file in this combination.
      wholeExecutableBytes = fs.statSync(runtimePath).size;
      executableDeltaBytes = 0;
    }
  }

  // If map is requested, require a real container.
  let containerForAttribution = container;
  let attributionTotal = runtimeBytes;
  if (mapPath) {
    if (!containerForAttribution || containerForAttribution.kind === "unknown") {
      throw new LedgerError(
        "MAP_REQUIRES_CONTAINER",
        "cannot attribute a linker map without a recognized ELF, PE/COFF or Mach-O executable container; pass --runtime",
      );
    }
    if (!containerSource) {
      throw new LedgerError("MAP_REQUIRES_CONTAINER", "no executable container file is available for map attribution");
    }
    if (containerBuffer && containerBuffer.length < containerForAttribution.imageEnd) {
      throw new LedgerError("BAD_CONTAINER", "container file is shorter than its image extent");
    }
  }

  // Build the installed/download distribution files list and component list.
  // For a bundle, distributionRefs already contains every regular file (and external pack/helpers).
  // For a single file artifact, distributionRefs contains the primary file, optional runtime/pack and helpers.
  const totalDistributionBytes = distributionRefs.reduce((sum, entry) => sum + entry.bytes, 0);
  const components = [];
  const pushComponent = (name, bytes) => {
    if (!Number.isFinite(bytes)) return;
    if (bytes < 0) throw new LedgerError("INTERNAL", `negative distribution component ${name}: ${bytes}`);
    if (bytes === 0) return;
    const existing = components.find((entry) => entry.component === name);
    if (existing) existing.bytes += bytes;
    else components.push({ component: name, bytes });
  };
  if (artifactKind === "bundle") {
    if (pack && packTrailer) {
      pushComponent("runtimeBytes", runtimeBytes);
      pushComponent("prePackPaddingBytes", prePackPaddingBytes);
      pushComponent("packBytes", pack.packBytes);
      pushComponent("trailerBytes", trailerBytes);
      pushComponent("executableTailBytes", executableDeltaBytes);
      pushComponent("otherBundleBytes", otherBundleBytes);
    } else {
      if (executableFileBytes !== null) {
        pushComponent("runtimeBytes", runtimeBytes);
        if (executableFileBytes - runtimeBytes !== 0) {
          pushComponent("executableDeltaBytes", executableFileBytes - runtimeBytes);
        }
      }
      if (pack) {
        pushComponent("packBytes", pack.packBytes);
        if (packInBundle) {
          pushComponent("otherBundleBytes", bundleTotalBytes - (executableFileBytes ?? 0) - bundlePackBytes);
        } else {
          pushComponent("otherBundleBytes", bundleTotalBytes - (executableFileBytes ?? 0));
        }
      } else {
        pushComponent("otherBundleBytes", bundleTotalBytes - (executableFileBytes ?? 0));
      }
    }
    pushComponent("helperBytes", helpers.totalBytes);
  } else if (artifactKind === "pack") {
    if (runtimePath && runtimeBytes > 0) pushComponent("runtimeBytes", runtimeBytes);
    pushComponent("packBytes", pack.packBytes);
    pushComponent("helperBytes", helpers.totalBytes);
  } else {
    // binary or appended-binary primary artifact.
    if (pack && packTrailer) {
      pushComponent("runtimeBytes", runtimeBytes);
      pushComponent("prePackPaddingBytes", prePackPaddingBytes);
      pushComponent("packBytes", pack.packBytes);
      pushComponent("trailerBytes", trailerBytes);
      pushComponent("executableTailBytes", executableDeltaBytes);
    } else {
      pushComponent("runtimeBytes", runtimeBytes);
      if (executableDeltaBytes !== 0) pushComponent("executableDeltaBytes", executableDeltaBytes);
      if (pack) pushComponent("packBytes", pack.packBytes);
    }
    pushComponent("helperBytes", helpers.totalBytes);
  }
  let componentSum = components.reduce((sum, entry) => sum + entry.bytes, 0);
  if (componentSum !== totalDistributionBytes) {
    // Surface mismatches immediately rather than hiding unexplained bytes.
    throw new LedgerError(
      "INTERNAL",
      `distribution components (${componentSum}) do not equal distribution files (${totalDistributionBytes}) for ${artifactPath}`,
      { components, files: distributionRefs },
    );
  }
  const wholeBytes = totalDistributionBytes;
  const installedBundleBytes = wholeBytes;

  // Compression of the actual full distribution (single file directly, otherwise deterministic ustar).
  const compression = {};
  const compressedByMethod = {};
  let compressionTarget;
  const methods = compressionMethods.filter((method) => method !== "none");
  if (methods.length > 0) {
    if (distributionRefs.length === 1) {
      compressionTarget = distributionRefs[0].path;
      for (const method of methods) {
        const bytes = await compressFileToSize(distributionRefs[0].abs, method, { timeoutMs });
        compression[method] = {
          bytes,
          ratio: wholeBytes > 0 ? round(bytes / wholeBytes, 6) : null,
          reductionPct: round(reductionPercent(wholeBytes, bytes)),
          target: compressionTarget,
          method,
          targetKind: "file",
        };
        compressedByMethod[method] = bytes;
      }
    } else {
      compressionTarget = "deterministic-ustar";
      const tarEntries = distributionRefs.map((ref) => {
        const bytes = readFileOrThrow(ref.abs, "READ_FAILED", `${ref.role} file`);
        if (bytes.length !== ref.bytes) {
          throw new LedgerError("READ_FAILED", `file changed while measuring: ${ref.abs}`);
        }
        return { path: ref.tarPath, bytes, mode: ref.role === "executable" || ref.role === "runtime" ? 0o755 : 0o644 };
      });
      const tar = tarRegularFiles(tarEntries);
      for (const method of methods) {
        const bytes = await compressBufferToSize(tar, method, { timeoutMs });
        compression[method] = {
          bytes,
          ratio: wholeBytes > 0 ? round(bytes / wholeBytes, 6) : null,
          reductionPct: round(reductionPercent(wholeBytes, bytes)),
          target: compressionTarget,
          method,
          targetKind: "tar",
        };
        compressedByMethod[method] = bytes;
      }
    }
  }
  const preferredCompressed = compression["xz-9"]?.bytes ?? compression["zstd-19"]?.bytes ??
    Object.values(compression)[0]?.bytes ?? null;

  // Linker map attribution.
  let attribution = null;
  let mapInfo = null;
  let mapSha256 = null;
  if (mapPath) {
    mapSha256 = await sha256File(mapPath);
    // For an explicit runtime file, container corresponds to that file and the
    // attribution domain is its exact byte size. For an appended artifact with
    // no explicit runtime, the domain is the container image end.
    if (options.runtimePath) {
      attributionTotal = containerForAttribution.fileBytes === containerBuffer.length
        ? containerBuffer.length
        : containerForAttribution.fileBytes;
      attributionTotal = containerBuffer.length;
    } else if (artifactKind === "appended-binary" || (artifactKind === "bundle" && packTrailer)) {
      attributionTotal = containerForAttribution.kind !== "unknown"
        ? containerForAttribution.imageEnd
        : runtimeBytes;
    } else if (artifactKind === "pack") {
      attributionTotal = runtimeBytes;
    } else {
      attributionTotal = artifactStat.isDirectory()
        ? (executableFileBytes ?? runtimeBytes)
        : fs.statSync(artifactPath).size;
      // For a plain binary whose container image end is smaller than file size
      // (overlay/signature), keep the full file as the domain so the overlay is
      // explicit unknown bytes.
      attributionTotal = Math.max(attributionTotal, containerForAttribution.imageEnd);
    }
    // The backing container buffer length must cover the attribution domain.
    if (attributionTotal > containerBuffer.length) {
      throw new LedgerError(
        "MAP_CONTAINER_MISMATCH",
        `map attribution domain ${attributionTotal} exceeds container file length ${containerBuffer.length}`,
      );
    }
    attribution = await attributeLldMapFile(mapPath, {
      container: containerForAttribution,
      runtimeBytes: attributionTotal,
      mapPath: displayPath(mapPath),
      mapSha256,
    });
    mapInfo = {
      path: displayPath(mapPath),
      sha256: mapSha256,
      format: "lld",
      containerKind: containerForAttribution.kind,
      totalBytes: attributionTotal,
      categories: attribution.categories,
    };
  }

  let runtimeFile = runtimePath ? path.resolve(runtimePath) : null;
  if (!runtimeFile) {
    if (artifactKind === "pack") runtimeFile = null;
    else if (artifactKind === "bundle") runtimeFile = executablePath ?? null;
    else runtimeFile = artifactPath;
  }
  let runtimeSha = runtimeFileSha256;
  if (!runtimeSha) {
    if (artifactKind === "pack") runtimeSha = null;
    else if (artifactKind === "appended-binary" && artifactBuffer) {
      runtimeSha = sha256Buffer(artifactBuffer.subarray(0, runtimeBytes));
    } else if (artifactKind === "bundle" && packTrailer && containerBuffer) {
      runtimeSha = sha256Buffer(containerBuffer.subarray(0, runtimeBytes));
    } else {
      runtimeSha = artifactSha256;
    }
  }
  const packSha = pack ? (packSourcePath ? (detectIsPackBuffer(artifactBuffer ?? Buffer.alloc(0)) && packSourcePath === artifactPath
    ? artifactSha256
    : await hashIfFile(packSourcePath)) : null) : null;
  // For appended packs hash the exact pack slice instead of the whole executable.
  let computedPackSha = pack ? null : null;
  if (pack) {
    if (packTrailer && (packSourcePath === artifactPath || packSourcePath === executablePath)) {
      const sourceBuffer = packSourcePath === artifactPath ? artifactBuffer : containerBuffer;
      computedPackSha = sha256Buffer(sourceBuffer.subarray(packTrailer.packOffset, packTrailer.packOffset + packTrailer.packLen));
    } else if (packSourcePath) {
      computedPackSha = await hashIfFile(packSourcePath);
    } else {
      computedPackSha = packSha;
    }
  }

  const artifactInfo = {
    path: displayPath(artifactPath),
    kind: artifactKind,
    bytes: artifactStat.isDirectory() ? bundleTotalBytes : artifactStat.size,
    sha256: artifactKind === "bundle" ? null : artifactSha256,
    container: container ? {
      kind: container.kind,
      bits: container.bits ?? null,
      arch: container.arch ?? null,
      fileBytes: container.fileBytes,
      imageEnd: container.imageEnd,
      sections: container.sections.length,
      source: containerSource ? displayPath(containerSource) : null,
    } : null,
    runtime: {
      path: runtimeFile ? displayPath(runtimeFile) : null,
      bytes: runtimeBytes,
      sha256: runtimeSha,
      source: runtimeSource,
    },
    pack: pack ? {
      path: packSourcePath ? displayPath(packSourcePath) : null,
      bytes: pack.packBytes,
      sha256: computedPackSha,
      container: pack.container,
      offset: pack.offset,
      trailerBytes: packTrailer ? packTrailer.trailerBytes : 0,
    } : null,
    helpers: helpers.entries,
    installer: null,
  };
  if (installerPath) {
    const installerStat = statOrThrow(installerPath, "installer");
    artifactInfo.installer = {
      path: displayPath(installerPath),
      bytes: installerStat.size,
      sha256: await sha256File(installerPath),
    };
  }

  const distribution = {
    runtimeBytes,
    packBytes,
    appBytes: packBytes,
    prePackPaddingBytes,
    trailerBytes,
    executableDeltaBytes,
    executableFileBytes,
    otherBundleBytes,
    helperBytes: helpers.totalBytes,
    wholeExecutableBytes,
    installedBundleBytes,
    wholeBytes,
    components,
    files: distributionRefs.map((ref) => ({ path: ref.path, role: ref.role, bytes: ref.bytes })),
  };

  const inferredPlatform = inferPlatform(
    { artifact: artifactInfo },
    buildSupplement.buildResources,
  );
  let platformRecord = null;
  if (explicitPlatform) {
    const mismatches = [];
    if (inferredPlatform.containerOs && inferredPlatform.containerOs !== explicitPlatform.os) {
      mismatches.push(`container is ${inferredPlatform.containerOs}, expected ${explicitPlatform.os}`);
    }
    if (inferredPlatform.reportOs && inferredPlatform.reportOs !== explicitPlatform.os) {
      mismatches.push(`build report descriptor os is ${inferredPlatform.reportOs}, expected ${explicitPlatform.os}`);
    }
    if (inferredPlatform.arch && inferredPlatform.arch !== explicitPlatform.arch) {
      mismatches.push(`artifact/report arch is ${inferredPlatform.arch}, expected ${explicitPlatform.arch}`);
    }
    if (inferredPlatform.bits !== null && inferredPlatform.bits !== explicitPlatform.bits) {
      mismatches.push(`artifact/report bit width is ${inferredPlatform.bits}, expected ${explicitPlatform.bits}`);
    }
    if (mismatches.length > 0) {
      throw new LedgerError("PLATFORM_MISMATCH", `explicit platform ${explicitPlatform.id} contradicts measured artifact: ${mismatches.join("; ")}`);
    }
    platformRecord = {
      id: explicitPlatform.id,
      os: explicitPlatform.os,
      arch: explicitPlatform.arch,
      bits: explicitPlatform.bits,
      source: "explicit",
      verified: Boolean(inferredPlatform.containerOs || inferredPlatform.reportOs),
      inferredId: inferredPlatform.id,
      containerKind: inferredPlatform.containerKind,
    };
  } else if (inferredPlatform.id) {
    const parsedInferred = parsePlatformId(inferredPlatform.id);
    platformRecord = {
      id: inferredPlatform.id,
      os: parsedInferred.os,
      arch: parsedInferred.arch,
      bits: parsedInferred.bits,
      source: "inferred",
      verified: true,
      inferredId: inferredPlatform.id,
      containerKind: inferredPlatform.containerKind,
    };
  } else if (inferredPlatform.containerOs || inferredPlatform.reportOs) {
    platformRecord = {
      id: null,
      os: inferredPlatform.os ?? inferredPlatform.containerOs ?? inferredPlatform.reportOs,
      arch: inferredPlatform.arch,
      bits: inferredPlatform.bits,
      source: "partial",
      verified: false,
      inferredId: inferredPlatform.inferredId,
      containerKind: inferredPlatform.containerKind,
    };
  }
  const buildResources = buildSupplement.buildResources;
  const ledger = {
    schemaVersion: SCHEMA_VERSION,
    kind: "ledger",
    generatedAt: new Date().toISOString(),
    fixture: options.fixture ?? null,
    label: options.label ?? null,
    variant: options.variant ?? null,
    platform: platformRecord,
    artifact: artifactInfo,
    distribution,
    runtimeBytes,
    appBytes: packBytes,
    packBytes,
    wholeExecutableBytes,
    installedBundleBytes,
    wholeBytes,
    helperBytes: helpers.totalBytes,
    xz9Bytes: compressedByMethod["xz-9"] ?? null,
    zstd19Bytes: compressedByMethod["zstd-19"] ?? null,
    // Numeric preferred compressed size for benchmark ingestion (xz-9, then
    // zstd-19, then the first measured method); all methods are in both maps.
    compressedBytes: preferredCompressed,
    compressedByMethod,
    compression,
    pack: pack ? packMetadataSummary(pack) : null,
    map: mapInfo,
    attribution,
    buildResources,
    moduleAttribution: null,
    warnings,
  };
  ledger.moduleAttribution = deriveModuleAttribution(ledger, buildResources);
  return ledger;
}

function componentMapOfLedger(ledger) {
  const map = {};
  for (const entry of ledger?.distribution?.components ?? []) {
    if (entry && typeof entry.component === "string" && Number.isFinite(entry.bytes)) {
      map[entry.component] = (map[entry.component] ?? 0) + entry.bytes;
    }
  }
  return map;
}

function packEntryMap(pack) {
  const map = new Map();
  for (const entry of pack?.entries ?? []) {
    if (entry && typeof entry.path === "string") map.set(entry.path, entry);
  }
  return map;
}

function computeDistributionDelta(baseline, candidate) {
  const base = componentMapOfLedger(baseline);
  const cand = componentMapOfLedger(candidate);
  const names = [...new Set([...Object.keys(base), ...Object.keys(cand)])].sort();
  const components = {};
  for (const name of names) {
    const b = base[name] ?? 0;
    const c = cand[name] ?? 0;
    components[name] = {
      baseline: b,
      candidate: c,
      deltaBytes: c - b,
      deltaPct: round(relativeDelta(b, c)),
      reductionPct: round(reductionPercent(b, c)),
    };
  }
  return components;
}

function computeMovedAssets(baseline, candidate, runtimeDeltaBytes, wholeDeltaBytes) {
  const distributionComponents = computeDistributionDelta(baseline, candidate);
  const nonRuntimeDeltaBytes = wholeDeltaBytes - runtimeDeltaBytes;
  const baseGroups = baseline.pack?.byGroup ?? {};
  const candGroups = candidate.pack?.byGroup ?? {};
  const packGroupDeltas = {};
  for (const group of [...new Set([...Object.keys(baseGroups), ...Object.keys(candGroups)])].sort()) {
    const b = baseGroups[group] ?? 0;
    const c = candGroups[group] ?? 0;
    if (b === c) continue;
    packGroupDeltas[group] = {
      baseline: b,
      candidate: c,
      deltaBytes: c - b,
      deltaPct: round(relativeDelta(b, c)),
      reductionPct: round(reductionPercent(b, c)),
    };
  }
  const baseEntries = packEntryMap(baseline.pack);
  const candEntries = packEntryMap(candidate.pack);
  const added = [];
  const removed = [];
  const changed = [];
  let addedBytes = 0;
  let removedBytes = 0;
  let grownBytes = 0;
  let shrunkBytes = 0;
  for (const [entryPath, entry] of candEntries) {
    const prior = baseEntries.get(entryPath);
    if (!prior) {
      added.push({ path: entryPath, group: entry.group ?? null, bytes: entry.bytes });
      addedBytes += entry.bytes;
    } else if (prior.bytes !== entry.bytes) {
      const deltaBytes = entry.bytes - prior.bytes;
      changed.push({
        path: entryPath,
        group: entry.group ?? prior.group ?? null,
        baselineBytes: prior.bytes,
        candidateBytes: entry.bytes,
        deltaBytes,
      });
      if (deltaBytes > 0) grownBytes += deltaBytes;
      else shrunkBytes += -deltaBytes;
    }
  }
  for (const [entryPath, entry] of baseEntries) {
    if (!candEntries.has(entryPath)) {
      removed.push({ path: entryPath, group: entry.group ?? null, bytes: entry.bytes });
      removedBytes += entry.bytes;
    }
  }
  const assetGroups = ["fonts", "images", "document", "wasm", "assets", "codecs", "sourcemaps"];
  const movedAssetGroups = {};
  for (const [group, delta] of Object.entries(packGroupDeltas)) {
    if (delta.deltaBytes > 0 && assetGroups.includes(group)) movedAssetGroups[group] = delta;
  }
  const baselineCompressed = baseline.compressedBytes ?? null;
  const candidateCompressed = candidate.compressedBytes ?? null;
  return {
    runtimeDeltaBytes,
    packDeltaBytes: candidate.packBytes - baseline.packBytes,
    nonRuntimeDeltaBytes,
    movedAssetBytes: nonRuntimeDeltaBytes > 0 ? nonRuntimeDeltaBytes : 0,
    movedAssetsDetected: nonRuntimeDeltaBytes > 0,
    runtimeShrank: runtimeDeltaBytes < 0,
    wholeDeltaBytes,
    wholeShrank: wholeDeltaBytes < 0,
    runtimeSavedBytes: runtimeDeltaBytes < 0 ? -runtimeDeltaBytes : 0,
    addedBytes,
    removedBytes,
    grownBytes,
    shrunkBytes,
    distributionComponents,
    packGroupDeltas,
    packAssetGroupsGrownBytes: movedAssetGroups,
    movedAssetGroups,
    packEntries: {
      added,
      removed,
      changed,
      addedBytes,
      removedBytes,
      grownBytes,
      shrunkBytes,
      addedCount: added.length,
      removedCount: removed.length,
      changedCount: changed.length,
    },
    compressed: {
      baseline: baselineCompressed,
      candidate: candidateCompressed,
      deltaBytes: baselineCompressed !== null && candidateCompressed !== null
        ? candidateCompressed - baselineCompressed : null,
      reductionPct: baselineCompressed !== null && candidateCompressed !== null
        ? round(reductionPercent(baselineCompressed, candidateCompressed)) : null,
    },
  };
}

export function compareLedgers(baseline, candidate, options = {}) {
  if (!baseline || baseline.kind !== "ledger" || baseline.schemaVersion !== SCHEMA_VERSION) {
    throw new LedgerError("MALFORMED_LEDGER", "baseline is not a schemaVersion 1 size ledger");
  }
  if (!candidate || candidate.kind !== "ledger" || candidate.schemaVersion !== SCHEMA_VERSION) {
    throw new LedgerError("MALFORMED_LEDGER", "candidate is not a schemaVersion 1 size ledger");
  }
  const metrics = {};
  for (const key of ["runtimeBytes", "packBytes", "wholeExecutableBytes", "installedBundleBytes", "wholeBytes"]) {
    metrics[key] = makeMetricDelta(baseline[key], candidate[key]);
  }
  const compression = {};
  const methods = new Set([
    ...Object.keys(baseline.compressedByMethod ?? {}),
    ...Object.keys(candidate.compressedByMethod ?? {}),
  ]);
  for (const method of [...methods].sort()) {
    compression[method] = makeMetricDelta(
      baseline.compressedByMethod?.[method],
      candidate.compressedByMethod?.[method],
    );
  }
  const categories = {};
  if (baseline.attribution && candidate.attribution) {
    for (const category of CATEGORIES) {
      const b = baseline.attribution.categories?.[category];
      const c = candidate.attribution.categories?.[category];
      if (b === undefined && c === undefined) continue;
      categories[category] = makeMetricDelta(b ?? 0, c ?? 0);
    }
  }
  const runtimeReduction = reductionPercent(baseline.runtimeBytes, candidate.runtimeBytes);
  const wholeReduction = reductionPercent(baseline.wholeBytes, candidate.wholeBytes);
  const wholeDeltaBytes = candidate.wholeBytes - baseline.wholeBytes;
  const runtimeDeltaBytes = candidate.runtimeBytes - baseline.runtimeBytes;
  const movedBytesDetected = Boolean(
    (runtimeReduction !== null && runtimeReduction > 0 && wholeDeltaBytes >= 0) ||
    (wholeDeltaBytes < 0 && runtimeReduction !== null && runtimeReduction < 0)
  );
  const paired = summarizePairedResults(options.pairedResults ?? null, options.pairedSource ?? null);
  const movedAssets = computeMovedAssets(baseline, candidate, runtimeDeltaBytes, wholeDeltaBytes);
  const buildEvidence = compareBuildEvidence(
    baseline,
    candidate,
    options.baselineSupplement ?? null,
    options.candidateSupplement ?? null,
  );
  const buildResources = {
    baseline: buildEvidence.baseline,
    candidate: buildEvidence.candidate,
    delta: buildEvidence.delta.metrics,
    moduleDelta: buildEvidence.delta.moduleAttribution,
    errors: buildEvidence.errors,
  };
  return {
    schemaVersion: SCHEMA_VERSION,
    kind: "ledger-delta",
    generatedAt: new Date().toISOString(),
    baseline: {
      label: baseline.label,
      variant: baseline.variant,
      fixture: baseline.fixture,
      platform: baseline.platform ?? null,
      artifact: baseline.artifact,
      runtimeBytes: baseline.runtimeBytes,
      packBytes: baseline.packBytes,
      wholeExecutableBytes: baseline.wholeExecutableBytes,
      installedBundleBytes: baseline.installedBundleBytes,
      wholeBytes: baseline.wholeBytes,
      helperBytes: baseline.helperBytes ?? baseline.distribution?.helperBytes ?? 0,
      compressedBytes: baseline.compressedBytes ?? null,
      compressedByMethod: baseline.compressedByMethod ?? {},
    },
    candidate: {
      label: candidate.label,
      variant: candidate.variant,
      fixture: candidate.fixture,
      platform: candidate.platform ?? null,
      artifact: candidate.artifact,
      runtimeBytes: candidate.runtimeBytes,
      packBytes: candidate.packBytes,
      wholeExecutableBytes: candidate.wholeExecutableBytes,
      installedBundleBytes: candidate.installedBundleBytes,
      wholeBytes: candidate.wholeBytes,
      helperBytes: candidate.helperBytes ?? candidate.distribution?.helperBytes ?? 0,
      compressedBytes: candidate.compressedBytes ?? null,
      compressedByMethod: candidate.compressedByMethod ?? {},
    },
    delta: {
      metrics,
      compression,
      categories,
      distribution: movedAssets.distributionComponents,
      movedAssets,
      runtimeDeltaBytes,
      runtimeReductionPct: round(runtimeReduction),
      wholeDeltaBytes,
      wholeReductionPct: round(wholeReduction),
      wholeSmaller: wholeDeltaBytes < 0,
      movedBytesDetected,
      met50PctRuntimeObjective: runtimeReduction === null ? null : runtimeReduction >= 50,
      // Relative size objective from oxreact-aot.md: 100*(baseline-candidate)/baseline.
      relativeSizeObjective: {
        runtimeReductionPct: round(runtimeReduction),
        wholeReductionPct: round(wholeReduction),
      },
    },
    buildResources,
    pairedFixtureResults: paired,
    warnings: [
      ...(baseline.warnings ?? []).map((warning) => `baseline: ${typeof warning === "string" ? warning : warning.message}`),
      ...(candidate.warnings ?? []).map((warning) => `candidate: ${typeof warning === "string" ? warning : warning.message}`),
    ],
  };
}

function resolveSupplementalSpec(spec, baseDir) {
  if (!spec || typeof spec !== "object") return null;
  const resolve = (p) => p ? path.resolve(baseDir, p) : null;
  const pathList = (value) => {
    if (value === undefined || value === null) return undefined;
    const list = Array.isArray(value) ? value : String(value).split(",");
    const resolved = list.map((entry) => entry.trim()).filter(Boolean).map(resolve);
    return resolved.length ? resolved : undefined;
  };
  return {
    buildReportPath: resolve(spec.buildReport ?? spec.buildReportPath),
    cachePaths: pathList(spec.cache ?? spec.caches ?? spec.cachePaths),
    coldCachePaths: pathList(spec.coldCache ?? spec.coldCaches ?? spec.coldCachePaths),
    mapPath: resolve(spec.map ?? spec.mapPath ?? null),
    buildMs: spec.buildMs,
    compilerPeakMemoryBytes: spec.compilerPeakMemoryBytes,
  };
}

const ledgerMapCache = new Map();

function resolveLedgerFilePath(rawPath, searchDirs) {
  if (!rawPath || typeof rawPath !== "string") return null;
  if (path.isAbsolute(rawPath)) return fs.existsSync(rawPath) ? rawPath : null;
  for (const dir of searchDirs) {
    if (!dir) continue;
    const candidate = path.resolve(dir, rawPath);
    if (fs.existsSync(candidate)) return candidate;
  }
  return null;
}

async function attachLedgerMapAttribution(ledger, mapPath, baseDir) {
  if (ledger.attribution || !mapPath) return;
  const mapAbs = path.resolve(baseDir, mapPath);
  if (!fs.existsSync(mapAbs)) {
    throw new LedgerError("MISSING_FILE", `map not found: ${mapPath}`, { path: mapAbs });
  }
  const searchDirs = [baseDir, process.cwd()];
  const runtimeRaw = ledger.artifact?.runtime?.path ?? null;
  const runtimeAbs = resolveLedgerFilePath(runtimeRaw, searchDirs) ??
    resolveLedgerFilePath(ledger.artifact?.path, searchDirs);
  if (!runtimeAbs) {
    throw new LedgerError("MISSING_FILE", `cannot locate runtime executable for map attribution: ${runtimeRaw ?? ledger.artifact?.path ?? "unknown"}`);
  }
  const totalBytes = ledger.runtimeBytes;
  if (!Number.isSafeInteger(totalBytes) || totalBytes <= 0) {
    throw new LedgerError("MALFORMED_LEDGER", "ledger runtimeBytes is missing for map attribution");
  }
  const cacheKey = `${mapAbs}\u0000${runtimeAbs}\u0000${totalBytes}`;
  let promise = ledgerMapCache.get(cacheKey);
  if (!promise) {
    promise = (async () => {
      const runtimeBuffer = fs.readFileSync(runtimeAbs);
      const container = parseContainer(runtimeBuffer);
      if (container.kind === "unknown") {
        throw new LedgerError("MAP_REQUIRES_CONTAINER", `${runtimeAbs} is not a recognized ELF, PE/COFF or Mach-O executable`);
      }
      if (totalBytes > runtimeBuffer.length) {
        throw new LedgerError("MAP_CONTAINER_MISMATCH", `map attribution domain ${totalBytes} exceeds runtime file length ${runtimeBuffer.length}`);
      }
      const mapSha256 = await sha256File(mapAbs);
      const attribution = await attributeLldMapFile(mapAbs, {
        container,
        runtimeBytes: totalBytes,
        mapPath: displayPath(mapAbs),
        mapSha256,
      });
      return { attribution, mapSha256, containerKind: container.kind, mapPath: displayPath(mapAbs) };
    })();
    ledgerMapCache.set(cacheKey, promise);
  }
  const cached = await promise;
  ledger.attribution = cached.attribution;
  ledger.map = {
    path: cached.mapPath,
    sha256: cached.mapSha256,
    format: "lld",
    containerKind: cached.containerKind,
    totalBytes,
    categories: cached.attribution.categories,
  };
}

export async function enrichLoadedLedger(ledger, spec, baseDir, options = {}) {
  const supplemental = resolveSupplementalSpec(spec, baseDir);
  const hasSupplement = supplemental && (
    supplemental.buildReportPath || supplemental.cachePaths || supplemental.coldCachePaths ||
    supplemental.buildMs !== undefined || supplemental.compilerPeakMemoryBytes !== undefined ||
    supplemental.mapPath
  );
  const result = { ledger, supplemental: null };
  if (supplemental?.mapPath && !ledger.attribution) {
    await attachLedgerMapAttribution(ledger, supplemental.mapPath, baseDir);
  }
  if (hasSupplement && (supplemental.buildReportPath || supplemental.cachePaths || supplemental.coldCachePaths ||
      supplemental.buildMs !== undefined || supplemental.compilerPeakMemoryBytes !== undefined)) {
    result.supplemental = await measureBuildSupplement(supplemental, baseDir);
    const merged = mergeSupplementalBuildResources(ledger, result.supplemental);
    ledger.buildResources = merged;
    ledger.moduleAttribution = deriveModuleAttribution(ledger, merged);
    ledger.warnings = [
      ...(ledger.warnings ?? []),
      ...(result.supplemental.buildResources.warnings ?? []),
    ];
  } else if (ledger.buildResources && !ledger.moduleAttribution) {
    ledger.moduleAttribution = deriveModuleAttribution(ledger, ledger.buildResources);
  }
  const platformId = options.platform ?? spec?.platform ?? null;
  if (platformId) {
    const parsed = parsePlatformId(platformId);
    if (!parsed) throw new LedgerError("BAD_ARGUMENT", `invalid platform id ${JSON.stringify(platformId)}`);
    const inferred = inferPlatform(ledger, ledger.buildResources ?? null);
    const mismatches = [];
    if (ledger.platform?.id && ledger.platform.id !== platformId) mismatches.push(`ledger records ${ledger.platform.id}`);
    if (inferred.containerOs && inferred.containerOs !== parsed.os) mismatches.push(`container is ${inferred.containerOs}`);
    if (inferred.reportOs && inferred.reportOs !== parsed.os) mismatches.push(`build report os is ${inferred.reportOs}`);
    if (inferred.arch && inferred.arch !== parsed.arch) mismatches.push(`artifact/report arch is ${inferred.arch}`);
    if (inferred.bits !== null && inferred.bits !== parsed.bits) mismatches.push(`bit width is ${inferred.bits}`);
    if (mismatches.length > 0) {
      throw new LedgerError("PLATFORM_MISMATCH", `platform ${platformId} contradicts ledger: ${mismatches.join("; ")}`);
    }
    ledger.platform = {
      id: parsed.id,
      os: parsed.os,
      arch: parsed.arch,
      bits: parsed.bits,
      source: "manifest",
      verified: Boolean(ledger.platform?.verified || inferred.containerOs || inferred.reportOs),
      inferredId: inferred.id,
      containerKind: inferred.containerKind,
    };
  } else if (!ledger.platform) {
    const inferred = inferPlatform(ledger, ledger.buildResources ?? null);
    if (inferred.id) {
      const parsed = parsePlatformId(inferred.id);
      ledger.platform = {
        id: parsed.id,
        os: parsed.os,
        arch: parsed.arch,
        bits: parsed.bits,
        source: "inferred",
        verified: true,
        inferredId: inferred.id,
        containerKind: inferred.containerKind,
      };
    }
  }
  return result;
}

export function resolveFixtureSpec(spec, baseDir, fixtureName, side, defaultPlatform = null) {
  if (spec === null || spec === undefined) {
    throw new LedgerError("MALFORMED_MANIFEST", `fixture ${fixtureName} is missing ${side}`);
  }
  if (typeof spec === "string") return { kind: "ledgerPath", path: path.resolve(baseDir, spec), spec: { ledger: spec } };
  if (typeof spec !== "object" || Array.isArray(spec)) {
    throw new LedgerError("MALFORMED_MANIFEST", `fixture ${fixtureName} ${side} must be an object or ledger path`);
  }
  if (spec.ledgerPath || spec.ledger) {
    return { kind: "ledgerPath", path: path.resolve(baseDir, spec.ledgerPath ?? spec.ledger), spec };
  }
  if (!spec.artifact) {
    throw new LedgerError("MALFORMED_MANIFEST", `fixture ${fixtureName} ${side} is missing an artifact path`);
  }
  const resolve = (p) => p ? path.resolve(baseDir, p) : null;
  const supplemental = resolveSupplementalSpec(spec, baseDir);
  return {
    kind: "artifact",
    options: {
      artifactPath: resolve(spec.artifact),
      runtimePath: resolve(spec.runtime),
      packPath: resolve(spec.pack),
      mapPath: resolve(spec.map),
      installerPath: resolve(spec.installer),
      helpers: (spec.helpers ?? []).map((helper) => path.resolve(baseDir, helper)),
      label: spec.label ?? `${fixtureName}:${side}`,
      variant: spec.variant ?? null,
      fixture: fixtureName,
      platform: spec.platform ?? defaultPlatform ?? null,
      buildReportPath: supplemental?.buildReportPath ?? null,
      cachePaths: supplemental?.cachePaths ?? null,
      coldCachePaths: supplemental?.coldCachePaths ?? null,
      buildMs: spec.buildMs,
      compilerPeakMemoryBytes: spec.compilerPeakMemoryBytes,
      compression: spec.compression,
      timeoutMs: spec.timeoutMs,
      baseDir,
    },
  };
}

function loadLedgerFile(filePath, what) {
  const text = readFileOrThrow(filePath, "MISSING_FILE", what);
  let parsed;
  try {
    parsed = JSON.parse(text.toString("utf8"));
  } catch (error) {
    throw new LedgerError("MALFORMED_LEDGER", `${what} is not valid JSON: ${filePath}: ${error.message}`);
  }
  if (!parsed || parsed.kind !== "ledger" || parsed.schemaVersion !== SCHEMA_VERSION) {
    throw new LedgerError("MALFORMED_LEDGER", `${what} is not a schemaVersion 1 size ledger: ${filePath}`);
  }
  return parsed;
}

export async function measureSuite(manifestPath, options = {}) {
  const absManifest = path.resolve(options.baseDir ?? process.cwd(), manifestPath);
  const manifestText = readFileOrThrow(absManifest, "MISSING_FILE", "fixture manifest");
  let manifest;
  try {
    manifest = JSON.parse(manifestText.toString("utf8"));
  } catch (error) {
    throw new LedgerError("MALFORMED_MANIFEST", `fixture manifest is not valid JSON: ${error.message}`);
  }
  if (!manifest || typeof manifest !== "object" || Array.isArray(manifest)) {
    throw new LedgerError("MALFORMED_MANIFEST", "fixture manifest must be a JSON object");
  }
  const manifestDir = path.dirname(absManifest);
  let fixtureEntries;
  if (Array.isArray(manifest.fixtures)) {
    fixtureEntries = manifest.fixtures.map((entry, index) => {
      if (!entry || typeof entry !== "object" || typeof entry.name !== "string" || !entry.name) {
        throw new LedgerError("MALFORMED_MANIFEST", `fixture entry ${index} is missing a string name`);
      }
      return [entry.name, entry];
    });
  } else if (manifest.fixtures && typeof manifest.fixtures === "object") {
    fixtureEntries = Object.entries(manifest.fixtures).map(([name, entry]) => {
      if (!entry || typeof entry !== "object") {
        throw new LedgerError("MALFORMED_MANIFEST", `fixture ${name} must be an object`);
      }
      return [name, { ...entry, name }];
    });
  } else {
    throw new LedgerError("MALFORMED_MANIFEST", "fixture manifest must contain fixtures (array or object)");
  }
  const compression = options.compression ?? manifest.compression;
  const timeoutMs = options.timeoutMs ?? manifest.timeoutMs ?? 180_000;
  const defaultPlatform = options.platform ?? manifest.platform ?? null;
  const fixtures = [];
  for (const [name, spec] of fixtureEntries) {
    const baselineSpec = resolveFixtureSpec(spec.baseline ?? spec.baselineLedger, manifestDir, name, "baseline", defaultPlatform);
    const candidateSpec = resolveFixtureSpec(spec.candidate ?? spec.candidateLedger, manifestDir, name, "candidate", defaultPlatform);
    const loadSide = async (resolved, side) => {
      if (resolved.kind === "ledgerPath") {
        const ledger = loadLedgerFile(resolved.path, `${name} ${side} ledger`);
        if (!ledger.fixture) ledger.fixture = name;
        await enrichLoadedLedger(ledger, resolved.spec ?? {}, manifestDir, {
          platform: defaultPlatform,
        });
        return ledger;
      }
      return measureArtifact({
        ...resolved.options,
        compression: resolved.options.compression ?? compression ?? options.compression,
        timeoutMs: resolved.options.timeoutMs ?? timeoutMs,
      });
    };
    const baseline = await loadSide(baselineSpec, "baseline");
    const candidate = await loadSide(candidateSpec, "candidate");
    let pairedValue = null;
    let pairedSource = null;
    let pairedInput;
    if (spec.pairedResults !== undefined) pairedInput = spec.pairedResults;
    else if (spec.pairedResultsPath) pairedInput = { path: path.resolve(manifestDir, spec.pairedResultsPath) };
    if (pairedInput !== undefined && pairedInput !== null) {
      if (typeof pairedInput === "string") {
        const p = path.resolve(manifestDir, pairedInput);
        pairedSource = displayPath(p);
        pairedValue = JSON.parse(readFileOrThrow(p, "MISSING_FILE", "paired results").toString("utf8"));
      } else if (typeof pairedInput === "object" && pairedInput.path) {
        const p = path.resolve(manifestDir, pairedInput.path);
        pairedSource = displayPath(p);
        pairedValue = JSON.parse(readFileOrThrow(p, "MISSING_FILE", "paired results").toString("utf8"));
      } else {
        pairedValue = pairedInput;
      }
    }
    const delta = compareLedgers(baseline, candidate, {
      pairedResults: pairedValue,
      pairedSource,
    });
    if (spec.pairedFixtureResults !== undefined) delta.pairedFixtureResults = spec.pairedFixtureResults;
    // Preserve any additional declared fixture metadata as provenance, never invented measurements.
    const metadata = {};
    for (const key of ["kind", "description", "notes", "expected"]) {
      if (spec[key] !== undefined) metadata[key] = spec[key];
    }
    fixtures.push({
      name,
      metadata,
      baseline,
      candidate,
      delta,
    });
  }
  let suitePaired = null;
  if (manifest.pairedResults !== undefined) {
    if (typeof manifest.pairedResults === "string") {
      const p = path.resolve(manifestDir, manifest.pairedResults);
      suitePaired = summarizePairedResults(
        JSON.parse(readFileOrThrow(p, "MISSING_FILE", "paired results").toString("utf8")),
        displayPath(p),
      );
    } else if (manifest.pairedResults && manifest.pairedResults.path) {
      const p = path.resolve(manifestDir, manifest.pairedResults.path);
      suitePaired = summarizePairedResults(
        JSON.parse(readFileOrThrow(p, "MISSING_FILE", "paired results").toString("utf8")),
        displayPath(p),
      );
    } else {
      suitePaired = summarizePairedResults(manifest.pairedResults, "manifest.pairedResults");
    }
  }
  return {
    schemaVersion: SCHEMA_VERSION,
    kind: "ledger-suite",
    generatedAt: new Date().toISOString(),
    label: manifest.label ?? null,
    manifest: displayPath(absManifest),
    fixtures: fixtures.map((fixture) => ({
      name: fixture.name,
      metadata: fixture.metadata,
      delta: fixture.delta,
      baseline: fixture.baseline,
      candidate: fixture.candidate,
    })),
    pairedFixtureResults: suitePaired,
    warnings: [],
  };
}

export function parseLedgerCliJson(text, what = "ledger JSON") {
  let parsed;
  try {
    parsed = JSON.parse(text);
  } catch (error) {
    throw new LedgerError("MALFORMED_LEDGER", `${what} is not valid JSON: ${error.message}`);
  }
  return parsed;
}
