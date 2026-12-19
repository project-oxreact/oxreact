#!/usr/bin/env node
// SPDX-License-Identifier: MIT
// Complete installed-distribution size measurement for built Oxreact outputs.
// Walks a single-file executable/bundle or macOS .app bundle with safe relative
// paths, separates executable/split-pack/ancillary files, and computes a fast
// deterministic compressed-download proxy (explicitly a proxy, not a real
// archive/installer size).

import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import zlib from "node:zlib";
import { fileURLToPath } from "node:url";

import { round, sha256Buffer } from "./ledger-common.mjs";

export const SCHEMA = "oxreact-aot-distribution-size/1";
export const PROXY_SCHEMA = "oxreact-aot-compressed-download-proxy/1";
export const PROXY_METHOD = "deflate-raw-level-1-per-file";
export const PROXY_NAME = "deterministic-compressed-download-proxy";
export const PLATFORMS = Object.freeze(["linux-x64", "darwin-arm64", "win32-x64"]);
const PLATFORM_SET = new Set(PLATFORMS);
const ANCILLARY_ROLES = Object.freeze([
  "bundle-metadata",
  "code-signature",
  "notices",
  "license",
  "icon",
  "resource",
  "other-ancillary",
]);
const ANCILLARY_KEYS = Object.freeze({
  "bundle-metadata": "bundleMetadataBytes",
  "code-signature": "codeSignatureBytes",
  notices: "noticesBytes",
  license: "licenseBytes",
  icon: "iconBytes",
  resource: "resourceBytes",
  "other-ancillary": "otherBytes",
});
export class DistributionSizeError extends Error {
  constructor(code, message, details = undefined) {
    super(message);
    this.name = "DistributionSizeError";
    this.code = code;
    if (details !== undefined) this.details = details;
  }
}

export function hostPlatformId(platform = process.platform, arch = process.arch) {
  const normalizedArch = arch === "x64" || arch === "x86_64" ? "x64"
    : arch === "arm64" || arch === "aarch64" ? "arm64"
      : arch;
  const id = `${platform}-${normalizedArch}`;
  return PLATFORM_SET.has(id) ? id : null;
}

export function normalizePlatformId(value) {
  if (value === undefined || value === null || value === "") return hostPlatformId();
  if (PLATFORM_SET.has(value)) return value;
  const aliases = {
    linux: "linux-x64",
    darwin: "darwin-arm64",
    macos: "darwin-arm64",
    win32: "win32-x64",
    windows: "win32-x64",
  };
  if (aliases[value]) return aliases[value];
  throw new DistributionSizeError("BAD_ARGUMENT", `unsupported platform ${JSON.stringify(value)} (expected ${PLATFORMS.join(", ")})`);
}

function safeRelativePath(relative) {
  if (typeof relative !== "string" || relative.length === 0 || relative.includes("\0")) return null;
  if (relative.includes("\\") || path.isAbsolute(relative) || relative.startsWith("/")) return null;
  const segments = relative.split("/");
  if (segments.some((segment) => segment.length === 0 || segment === "." || segment === "..")) return null;
  return relative;
}

function readRegularFile(absPath) {
  let fd;
  try {
    // O_NOFOLLOW guards against a symlink swapped in after lstat; it is absent
    // on Windows where lstat + fstat still verifies the opened handle.
    const flags = fs.constants.O_RDONLY | (fs.constants.O_NOFOLLOW ?? 0);
    fd = fs.openSync(absPath, flags);
  } catch (error) {
    throw new DistributionSizeError("UNSAFE_PATH", `cannot safely open distribution file ${path.basename(absPath)}: ${error.code ?? error.message}`);
  }
  try {
    const stat = fs.fstatSync(fd);
    if (!stat.isFile()) throw new DistributionSizeError("UNSAFE_PATH", `distribution entry is not a regular file: ${path.basename(absPath)}`);
    const bytes = fs.readFileSync(fd);
    if (bytes.length !== stat.size) {
      throw new DistributionSizeError("READ_FAILED", `distribution file changed while reading: ${path.basename(absPath)}`);
    }
    return { bytes, stat };
  } finally {
    fs.closeSync(fd);
  }
}

function findBundleRootFromExecutable(filePath) {
  const normalized = filePath.replaceAll("\\", "/");
  const match = /^(.*?\.app)\/Contents\/MacOS\/[^/]+$/.exec(normalized);
  if (!match) return null;
  const root = path.resolve(match[1]);
  try {
    return fs.statSync(root).isDirectory() ? root : null;
  } catch {
    return null;
  }
}

function resolveOutputTarget(inputPath, options = {}) {
  if (typeof inputPath !== "string" || inputPath.length === 0) {
    throw new DistributionSizeError("BAD_ARGUMENT", "distribution output path is required");
  }
  let abs = path.resolve(inputPath);
  if (!fs.existsSync(abs)) {
    const withApp = `${abs}.app`;
    const withExe = `${abs}.exe`;
    if (fs.existsSync(withApp) && fs.statSync(withApp).isDirectory()) abs = withApp;
    else if (fs.existsSync(withExe) && fs.statSync(withExe).isFile()) abs = withExe;
    else throw new DistributionSizeError("MISSING_FILE", `built distribution output not found: ${inputPath}`);
  }
  let stat;
  try {
    stat = fs.lstatSync(abs);
  } catch (error) {
    throw new DistributionSizeError("MISSING_FILE", `cannot inspect built distribution output: ${error.code ?? error.message}`);
  }
  if (stat.isSymbolicLink()) {
    throw new DistributionSizeError("UNSAFE_PATH", "distribution output itself must not be a symbolic link");
  }
  if (stat.isFile()) {
    const bundleRoot = findBundleRootFromExecutable(abs);
    if (bundleRoot) {
      return resolveBundleTarget(bundleRoot, options, abs);
    }
    if (options.expectedExecutable && path.resolve(options.expectedExecutable) !== abs) {
      throw new DistributionSizeError("MISMATCH", "expected executable path does not match the single-file distribution output");
    }
    return {
      kind: "single-file",
      root: abs,
      file: abs,
      executable: abs,
      pack: null,
    };
  }
  if (stat.isDirectory()) {
    return resolveBundleTarget(abs, options, options.expectedExecutable ?? null);
  }
  throw new DistributionSizeError("UNSUPPORTED_OUTPUT", "distribution output must be a regular file or macOS .app bundle directory");
}

function resolveBundleTarget(root, options = {}, requestedExecutable = null) {
  const contents = path.join(root, "Contents");
  const macos = path.join(contents, "MacOS");
  let macStat;
  try {
    macStat = fs.lstatSync(macos);
  } catch {
    throw new DistributionSizeError("INVALID_BUNDLE", "macOS app bundle is missing Contents/MacOS");
  }
  if (!macStat.isDirectory() || macStat.isSymbolicLink()) {
    throw new DistributionSizeError("UNSAFE_PATH", "macOS bundle Contents/MacOS must be a real directory");
  }
  const names = fs.readdirSync(macos).filter((name) => {
    try {
      return fs.lstatSync(path.join(macos, name)).isFile();
    } catch {
      return false;
    }
  }).sort();
  // Filter out directories that happen to be listed; a real bundle has one executable.
  const executables = names.filter((name) => fs.lstatSync(path.join(macos, name)).isFile());
  if (executables.length !== 1) {
    throw new DistributionSizeError("INVALID_BUNDLE", `macOS app bundle must contain exactly one regular executable in Contents/MacOS (found ${executables.length})`);
  }
  const executable = path.join(macos, executables[0]);
  if (requestedExecutable) {
    const requested = path.resolve(requestedExecutable);
    if (requested !== executable) {
      throw new DistributionSizeError("MISMATCH", `expected bundle executable ${path.basename(requested)} does not match ${path.basename(executable)}`);
    }
  }
  const plist = path.join(contents, "Info.plist");
  try {
    if (!fs.lstatSync(plist).isFile()) throw new Error("not a file");
  } catch {
    throw new DistributionSizeError("INVALID_BUNDLE", "macOS app bundle is missing Contents/Info.plist");
  }
  const pack = path.join(contents, "Resources", "app.oxpak");
  let packStat;
  try {
    packStat = fs.lstatSync(pack);
  } catch {
    throw new DistributionSizeError("INVALID_BUNDLE", "macOS app bundle is missing Contents/Resources/app.oxpak");
  }
  if (!packStat.isFile() || packStat.isSymbolicLink()) {
    throw new DistributionSizeError("UNSAFE_PATH", "macOS bundle split pack must be a regular file");
  }
  if (options.expectedPack) {
    const expected = path.resolve(options.expectedPack);
    if (expected !== pack) {
      throw new DistributionSizeError("MISMATCH", "expected split pack path does not match Contents/Resources/app.oxpak");
    }
  }
  return {
    kind: "macos-app-bundle",
    root,
    executable,
    pack,
  };
}

function classifyBundleRole(relative, abs, target) {
  if (abs === target.executable) return "executable";
  if (abs === target.pack) return "split-pack";
  if (relative === "Contents/Info.plist" || relative === "Contents/PkgInfo") return "bundle-metadata";
  if (relative.startsWith("Contents/_CodeSignature/")) return "code-signature";
  if (/(^|\/)THIRD_PARTY_NOTICES\.txt$/i.test(relative)) return "notices";
  if (/(^|\/)LICENSE(\.|$)/i.test(relative)) return "license";
  if (/\.icns$/i.test(relative)) return "icon";
  if (relative.startsWith("Contents/Resources/")) return "resource";
  return "other-ancillary";
}

function walkBundle(root, target) {
  const rootReal = fs.realpathSync(root);
  const entries = [];
  let directoryCount = 0;
  const visit = (dir, relativeDir) => {
    const names = fs.readdirSync(dir).sort();
    for (const name of names) {
      const abs = path.join(dir, name);
      const relativeRaw = relativeDir ? `${relativeDir}/${name}` : name;
      const relative = safeRelativePath(relativeRaw);
      if (!relative) throw new DistributionSizeError("UNSAFE_PATH", `unsafe distribution path ${JSON.stringify(relativeRaw)}`);
      const lexical = path.resolve(root, ...relative.split("/"));
      const relCheck = path.relative(root, lexical);
      if (relCheck !== relative.split("/").join(path.sep) || relCheck.startsWith("..") || path.isAbsolute(relCheck)) {
        throw new DistributionSizeError("UNSAFE_PATH", `distribution path escapes its root: ${relative}`);
      }
      const stat = fs.lstatSync(abs);
      if (stat.isSymbolicLink()) {
        throw new DistributionSizeError("UNSAFE_PATH", `symbolic links are not allowed in measured distribution: ${relative}`);
      }
      if (stat.isDirectory()) {
        directoryCount += 1;
        visit(abs, relative);
      } else if (stat.isFile()) {
        const real = fs.realpathSync(abs);
        const realRel = path.relative(rootReal, real);
        if (realRel.startsWith("..") || path.isAbsolute(realRel)) {
          throw new DistributionSizeError("UNSAFE_PATH", `distribution file resolves outside its root: ${relative}`);
        }
        entries.push({
          path: relative,
          abs,
          role: classifyBundleRole(relative, abs, target),
          stat,
        });
      } else {
        throw new DistributionSizeError("UNSUPPORTED_ENTRY", `unsupported non-file distribution entry: ${relative}`);
      }
    }
  };
  visit(root, "");
  entries.sort((a, b) => (a.path < b.path ? -1 : a.path > b.path ? 1 : 0));
  return { entries, directoryCount };
}

function emptyAncillary() {
  return Object.fromEntries(Object.values(ANCILLARY_KEYS).map((key) => [key, 0]));
}

function compressedProxyHeader(role, relativePath, bytes) {
  return Buffer.from(`${PROXY_SCHEMA}\0${role}\0${relativePath}\0${bytes}\0`, "utf8");
}

/**
 * Measures one actual built distribution. Accepts a single-file executable or
 * a macOS .app bundle directory, including the requested output path (with or
 * without .app/.exe suffix) and an executable path inside a bundle. Safe
 * relative paths are the only paths recorded in the result.
 */
export function measureDistributionSize(outputPath, options = {}) {
  if (!options || typeof options !== "object" || Array.isArray(options)) {
    throw new DistributionSizeError("BAD_ARGUMENT", "measurement options must be an object");
  }
  const platform = normalizePlatformId(options.platform);
  if (!platform) {
    throw new DistributionSizeError("BAD_ARGUMENT", "cannot determine a supported platform; pass platform explicitly");
  }
  const target = resolveOutputTarget(outputPath, options);

  const files = [];
  let totalInstalledBytes = 0;
  let directoryCount = 0;
  let executable = null;
  let splitPack = null;
  let proxyBytes = 0;
  const ancillary = emptyAncillary();
  const components = {};
  const pushComponent = (name, bytes) => {
    if (!Number.isSafeInteger(bytes) || bytes < 0) throw new DistributionSizeError("INTERNAL", `invalid component bytes for ${name}`);
    if (bytes === 0) return;
    components[name] = (components[name] ?? 0) + bytes;
  };

  if (target.kind === "single-file") {
    const { bytes } = readRegularFile(target.file);
    if (bytes.length === 0) throw new DistributionSizeError("MALFORMED_OUTPUT", "distribution executable is empty");
    const digest = sha256Buffer(bytes);
    const entry = { path: "executable", role: "executable", bytes: bytes.length, sha256: digest };
    files.push(entry);
    executable = { bytes: bytes.length, sha256: digest, path: "executable" };
    totalInstalledBytes = bytes.length;
    pushComponent("executable", bytes.length);
    const payload = Buffer.concat([compressedProxyHeader(entry.role, entry.path, entry.bytes), bytes]);
    const compressed = zlib.deflateRawSync(payload, { level: 1 });
    proxyBytes += compressed.length;
  } else {
    const walk = walkBundle(target.root, target);
    directoryCount = walk.directoryCount;
    for (const entry of walk.entries) {
      const { bytes } = readRegularFile(entry.abs);
      const digest = sha256Buffer(bytes);
      const publicEntry = { path: entry.path, role: entry.role, bytes: bytes.length, sha256: digest };
      files.push(publicEntry);
      totalInstalledBytes += bytes.length;
      if (entry.role === "executable") {
        executable = { bytes: bytes.length, sha256: digest, path: entry.path };
        pushComponent("executable", bytes.length);
      } else if (entry.role === "split-pack") {
        splitPack = { bytes: bytes.length, sha256: digest, path: entry.path };
        pushComponent("split-pack", bytes.length);
      } else {
        const key = ANCILLARY_KEYS[entry.role];
        if (!key) throw new DistributionSizeError("INTERNAL", `unknown ancillary role ${entry.role}`);
        ancillary[key] += bytes.length;
        pushComponent(entry.role, bytes.length);
      }
      const payload = Buffer.concat([compressedProxyHeader(entry.role, entry.path, publicEntry.bytes), bytes]);
      proxyBytes += zlib.deflateRawSync(payload, { level: 1 }).length;
    }
    if (!executable || executable.bytes === 0) throw new DistributionSizeError("INVALID_BUNDLE", "macOS app bundle executable is missing or empty");
    if (!splitPack || splitPack.bytes === 0) throw new DistributionSizeError("INVALID_BUNDLE", "macOS app bundle split pack is missing or empty");
  }

  if (target.kind === "single-file" && (executable === null || splitPack !== null)) {
    throw new DistributionSizeError("INTERNAL", "single-file distribution accounting mismatch");
  }
  const ancillaryBytes = Object.values(ancillary).reduce((sum, value) => sum + value, 0);
  const fileSum = files.reduce((sum, entry) => sum + entry.bytes, 0);
  if (fileSum !== totalInstalledBytes) {
    throw new DistributionSizeError("INTERNAL", `distribution file sum ${fileSum} does not equal total ${totalInstalledBytes}`);
  }
  const componentSum = Object.values(components).reduce((sum, value) => sum + value, 0);
  if (componentSum !== totalInstalledBytes) {
    throw new DistributionSizeError("INTERNAL", `distribution component sum ${componentSum} does not equal total ${totalInstalledBytes}`);
  }
  if (executable.bytes + (splitPack?.bytes ?? 0) + ancillaryBytes !== totalInstalledBytes) {
    throw new DistributionSizeError("INTERNAL", "distribution role totals do not reconcile");
  }
  const ancillaryFiles = target.kind === "macos-app-bundle"
    ? files.filter((entry) => !["executable", "split-pack"].includes(entry.role))
    : [];
  const compressedDownloadProxy = {
    schema: PROXY_SCHEMA,
    name: PROXY_NAME,
    proxy: true,
    estimator: true,
    deterministic: true,
    method: PROXY_METHOD,
    level: 1,
    inputBytes: totalInstalledBytes,
    inputFiles: files.length,
    bytes: proxyBytes,
    ratio: totalInstalledBytes > 0 ? round(proxyBytes / totalInstalledBytes, 6) : null,
    framing: "sorted safe relative path with role/path/size header per file, Node built-in zlib deflateRawSync(level=1)",
    note: "Deterministic compressed-size proxy over the complete installed distribution; not an installer, archive, or measured download size.",
  };
  return {
    schema: SCHEMA,
    kind: target.kind === "macos-app-bundle" ? "macos-app-bundle" : "single-file",
    platform,
    packaging: target.kind === "macos-app-bundle" ? "macos-app-bundle-split-pack" : "single-file-appended",
    totalInstalledBytes,
    fileCount: files.length,
    directoryCount,
    executableBytes: executable.bytes,
    executableSha256: executable.sha256,
    splitPackBytes: splitPack?.bytes ?? 0,
    splitPackSha256: splitPack?.sha256 ?? null,
    ancillaryBytes,
    ancillaryFileCount: ancillaryFiles.length,
    ancillary,
    components: Object.fromEntries(Object.entries(components).sort((a, b) => a[0].localeCompare(b[0]))),
    files,
    ancillaryFiles,
    compressedDownloadProxy,
    compressedDownloadProxyBytes: proxyBytes,
  };
}

// Convenience alias for callers that prefer the measureDistribution name.
export const measureDistribution = measureDistributionSize;

export function validateDistributionMeasurement(value, options = {}) {
  const errors = [];
  const check = (condition, message) => {
    if (!condition) errors.push(message);
  };
  const obj = value !== null && typeof value === "object" && !Array.isArray(value);
  if (!obj) return { ok: false, errors: ["distributionSize: must be an object"] };
  check(value.schema === SCHEMA, `distributionSize: schema ${JSON.stringify(value.schema)} is not ${SCHEMA}`);
  check(value.kind === "single-file" || value.kind === "macos-app-bundle",
    `distributionSize: kind ${JSON.stringify(value.kind)} is not single-file or macos-app-bundle`);
  if (options.platform) {
    check(value.platform === options.platform,
      `distributionSize: platform ${JSON.stringify(value.platform)} does not match ${options.platform}`);
  } else {
    check(PLATFORM_SET.has(value.platform), `distributionSize: platform ${JSON.stringify(value.platform)} is invalid`);
  }
  const positive = (v) => Number.isSafeInteger(v) && v > 0;
  const nonNegative = (v) => Number.isSafeInteger(v) && v >= 0;
  const absolutelyFinite = (v) => typeof v === "number" && Number.isFinite(v);
  check(positive(value.totalInstalledBytes), "distributionSize: totalInstalledBytes is invalid");
  check(positive(value.executableBytes), "distributionSize: executableBytes is invalid");
  check(nonNegative(value.splitPackBytes), "distributionSize: splitPackBytes is invalid");
  check(nonNegative(value.ancillaryBytes), "distributionSize: ancillaryBytes is invalid");
  check(positive(value.fileCount), "distributionSize: fileCount is invalid");
  check(nonNegative(value.directoryCount), "distributionSize: directoryCount is invalid");
  check(nonNegative(value.ancillaryFileCount), "distributionSize: ancillaryFileCount is invalid");
  check(typeof value.executableSha256 === "string" && /^[0-9a-f]{64}$/.test(value.executableSha256),
    "distributionSize: executableSha256 is invalid");
  check(value.splitPackSha256 === null || (typeof value.splitPackSha256 === "string" && /^[0-9a-f]{64}$/.test(value.splitPackSha256)),
    "distributionSize: splitPackSha256 is invalid");
  check(Array.isArray(value.files), "distributionSize: files must be an array");
  check(Array.isArray(value.ancillaryFiles), "distributionSize: ancillaryFiles must be an array");
  check(value.ancillary && typeof value.ancillary === "object" && !Array.isArray(value.ancillary),
    "distributionSize: ancillary breakdown is missing");
  check(value.components && typeof value.components === "object" && !Array.isArray(value.components),
    "distributionSize: components are missing");
  check(value.compressedDownloadProxy && typeof value.compressedDownloadProxy === "object" &&
    !Array.isArray(value.compressedDownloadProxy), "distributionSize: compressedDownloadProxy is missing");
  if (!Array.isArray(value.files)) return { ok: false, errors };

  const seenPaths = new Set();
  let fileSum = 0;
  const roleAllowed = new Set(["executable", "split-pack", ...ANCILLARY_ROLES]);
  for (let i = 0; i < value.files.length; i += 1) {
    const entry = value.files[i];
    if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
      errors.push(`distributionSize: files[${i}] must be an object`);
      continue;
    }
    check(safeRelativePath(entry.path) === entry.path, `distributionSize: files[${i}].path is not a safe relative path`);
    check(roleAllowed.has(entry.role), `distributionSize: files[${i}].role ${JSON.stringify(entry.role)} is invalid`);
    check(nonNegative(entry.bytes), `distributionSize: files[${i}].bytes is invalid`);
    check(typeof entry.sha256 === "string" && /^[0-9a-f]{64}$/.test(entry.sha256),
      `distributionSize: files[${i}].sha256 is invalid`);
    if (seenPaths.has(entry.path)) errors.push(`distributionSize: duplicate file path ${entry.path}`);
    seenPaths.add(entry.path);
    if (nonNegative(entry.bytes)) fileSum += entry.bytes;
  }
  check(fileSum === value.totalInstalledBytes,
    `distributionSize: file sum ${fileSum} does not equal totalInstalledBytes ${value.totalInstalledBytes}`);
  check(value.fileCount === value.files.length,
    `distributionSize: fileCount ${value.fileCount} does not equal files length ${value.files.length}`);

  let componentSum = 0;
  for (const [name, bytes] of Object.entries(value.components)) {
    check(typeof name === "string" && name.length > 0, "distributionSize: component name is invalid");
    check(positive(bytes), `distributionSize: component ${name} bytes is invalid`);
    if (positive(bytes)) componentSum += bytes;
  }
  check(componentSum === value.totalInstalledBytes,
    `distributionSize: component sum ${componentSum} does not equal totalInstalledBytes ${value.totalInstalledBytes}`);

  const ancillaryKeys = Object.values(ANCILLARY_KEYS);
  let ancillarySum = 0;
  if (value.ancillary && typeof value.ancillary === "object") {
    const expectedAncillaryKeys = new Set(ancillaryKeys);
    for (const key of Object.keys(value.ancillary)) {
      check(expectedAncillaryKeys.has(key), `distributionSize: unexpected ancillary key ${key}`);
    }
    for (const key of ancillaryKeys) {
      const bytes = value.ancillary[key];
      check(nonNegative(bytes), `distributionSize: ancillary.${key} is invalid`);
      if (nonNegative(bytes)) ancillarySum += bytes;
    }
  }
  if (Array.isArray(value.files)) {
    const roleTotals = {};
    for (const entry of value.files) {
      if (entry && typeof entry === "object" && roleAllowed.has(entry.role) && nonNegative(entry.bytes)) {
        roleTotals[entry.role] = (roleTotals[entry.role] ?? 0) + entry.bytes;
      }
    }
    const expectedComponents = {};
    for (const [role, bytes] of Object.entries(roleTotals)) {
      if (bytes > 0) expectedComponents[role] = bytes;
    }
    check(Object.keys(value.components ?? {}).length === Object.keys(expectedComponents).length &&
      Object.entries(expectedComponents).every(([role, bytes]) => value.components?.[role] === bytes),
      "distributionSize: components do not match file role totals");
    for (const role of ANCILLARY_ROLES) {
      const key = ANCILLARY_KEYS[role];
      check(value.ancillary?.[key] === (roleTotals[role] ?? 0),
        `distributionSize: ancillary.${key} does not match file role totals`);
    }
    check(value.executableBytes === (roleTotals.executable ?? 0),
      "distributionSize: executableBytes does not match executable file entries");
    check(value.splitPackBytes === (roleTotals["split-pack"] ?? 0),
      "distributionSize: splitPackBytes does not match split-pack file entries");
    let ancillaryFileSum = 0;
    if (Array.isArray(value.ancillaryFiles)) {
      const ancillaryPaths = new Set();
      const filesByPath = new Map(value.files.filter((entry) => entry && typeof entry === "object").map((entry) => [entry.path, entry]));
      for (let i = 0; i < value.ancillaryFiles.length; i += 1) {
        const entry = value.ancillaryFiles[i];
        if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
          errors.push(`distributionSize: ancillaryFiles[${i}] must be an object`);
          continue;
        }
        check(safeRelativePath(entry.path) === entry.path, `distributionSize: ancillaryFiles[${i}].path is not a safe relative path`);
        check(ANCILLARY_ROLES.includes(entry.role), `distributionSize: ancillaryFiles[${i}].role is invalid`);
        check(nonNegative(entry.bytes), `distributionSize: ancillaryFiles[${i}].bytes is invalid`);
        check(typeof entry.sha256 === "string" && /^[0-9a-f]{64}$/.test(entry.sha256),
          `distributionSize: ancillaryFiles[${i}].sha256 is invalid`);
        if (ancillaryPaths.has(entry.path)) errors.push(`distributionSize: duplicate ancillary file path ${entry.path}`);
        ancillaryPaths.add(entry.path);
        const full = filesByPath.get(entry.path);
        check(Boolean(full) && full.role === entry.role && full.bytes === entry.bytes && full.sha256 === entry.sha256,
          `distributionSize: ancillaryFiles[${i}] does not match files entry`);
        if (nonNegative(entry.bytes)) ancillaryFileSum += entry.bytes;
      }
      check(ancillaryFileSum === value.ancillaryBytes,
        `distributionSize: ancillaryFiles sum ${ancillaryFileSum} does not equal ancillaryBytes ${value.ancillaryBytes}`);
      check(value.ancillaryFileCount === value.ancillaryFiles.length,
        `distributionSize: ancillaryFileCount ${value.ancillaryFileCount} does not equal ancillaryFiles length ${value.ancillaryFiles.length}`);
    }
  }
  check(ancillarySum === value.ancillaryBytes,
    `distributionSize: ancillary breakdown ${ancillarySum} does not equal ancillaryBytes ${value.ancillaryBytes}`);
  check(value.executableBytes + value.splitPackBytes + value.ancillaryBytes === value.totalInstalledBytes,
    "distributionSize: executable + split pack + ancillary does not equal totalInstalledBytes");

  if (value.kind === "single-file") {
    check(value.splitPackBytes === 0, "distributionSize: single-file splitPackBytes must be 0");
    check(value.splitPackSha256 === null, "distributionSize: single-file splitPackSha256 must be null");
    check(value.ancillaryBytes === 0, "distributionSize: single-file ancillaryBytes must be 0");
    check(value.ancillaryFileCount === 0, "distributionSize: single-file ancillaryFileCount must be 0");
    check(value.executableBytes === value.totalInstalledBytes, "distributionSize: single-file total must equal executable");
    check(value.packaging === "single-file-appended", "distributionSize: single-file packaging label is invalid");
    check(value.files.length === 1 && value.files[0]?.role === "executable" && value.files[0]?.path === "executable",
      "distributionSize: single-file inventory must contain only the executable");
    check(Array.isArray(value.ancillaryFiles) && value.ancillaryFiles.length === 0,
      "distributionSize: single-file ancillaryFiles must be empty");
  } else if (value.kind === "macos-app-bundle") {
    check(value.splitPackBytes > 0, "distributionSize: macOS bundle splitPackBytes must be positive");
    check(typeof value.splitPackSha256 === "string" && /^[0-9a-f]{64}$/.test(value.splitPackSha256),
      "distributionSize: macOS bundle splitPackSha256 is invalid");
    check(value.packaging === "macos-app-bundle-split-pack", "distributionSize: macOS packaging label is invalid");
    check(value.files.some((entry) => entry?.role === "executable"), "distributionSize: macOS bundle has no executable entry");
    check(value.files.some((entry) => entry?.role === "split-pack" && entry?.path === "Contents/Resources/app.oxpak"),
      "distributionSize: macOS bundle has no Contents/Resources/app.oxpak split pack");
    const fileExecutable = value.files.find((entry) => entry?.role === "executable");
    if (fileExecutable) {
      check(fileExecutable.bytes === value.executableBytes && fileExecutable.sha256 === value.executableSha256,
        "distributionSize: executable entry does not match executable totals");
    }
    const packEntry = value.files.find((entry) => entry?.role === "split-pack");
    if (packEntry) {
      check(packEntry.bytes === value.splitPackBytes && packEntry.sha256 === value.splitPackSha256,
        "distributionSize: split-pack entry does not match split pack totals");
    }
    check(Array.isArray(value.ancillaryFiles) &&
      value.ancillaryFiles.length === value.files.filter((entry) => !["executable", "split-pack"].includes(entry?.role)).length,
      "distributionSize: ancillaryFiles count does not match files");
  }

  const proxy = value.compressedDownloadProxy;
  if (proxy && typeof proxy === "object" && !Array.isArray(proxy)) {
    check(proxy.schema === PROXY_SCHEMA, "distributionSize: compressedDownloadProxy schema is invalid");
    check(proxy.name === PROXY_NAME, "distributionSize: compressedDownloadProxy name is invalid");
    check(proxy.proxy === true && proxy.estimator === true, "distributionSize: compressedDownloadProxy must identify itself as a proxy");
    check(proxy.deterministic === true, "distributionSize: compressedDownloadProxy deterministic flag is not true");
    check(proxy.method === PROXY_METHOD, "distributionSize: compressedDownloadProxy method is invalid");
    check(proxy.level === 1, "distributionSize: compressedDownloadProxy level is invalid");
    check(positive(proxy.bytes), "distributionSize: compressedDownloadProxy bytes is invalid");
    check(proxy.bytes === value.compressedDownloadProxyBytes,
      "distributionSize: compressedDownloadProxy bytes do not match compressedDownloadProxyBytes");
    check(positive(value.compressedDownloadProxyBytes), "distributionSize: compressedDownloadProxyBytes is invalid");
    check(proxy.inputBytes === value.totalInstalledBytes,
      "distributionSize: compressedDownloadProxy inputBytes does not match totalInstalledBytes");
    check(proxy.inputFiles === value.files.length,
      "distributionSize: compressedDownloadProxy inputFiles does not match fileCount");
    check(typeof proxy.ratio === "number" && Number.isFinite(proxy.ratio), "distributionSize: compressedDownloadProxy ratio is invalid");
    if (positive(value.totalInstalledBytes) && absolutelyFinite(proxy.ratio)) {
      check(Math.abs(proxy.ratio - round(proxy.bytes / value.totalInstalledBytes, 6)) <= 1e-6,
        "distributionSize: compressedDownloadProxy ratio does not match bytes/totalInstalledBytes");
    }
  }

  if (options.row && typeof options.row === "object") {
    const row = options.row;
    if (value.kind === "macos-app-bundle") {
      check(value.executableBytes === row.wholeExecutableBytes,
        `distributionSize: executableBytes ${value.executableBytes} does not match row wholeExecutableBytes ${row.wholeExecutableBytes}`);
      check(value.splitPackBytes === row.packBytes,
        `distributionSize: splitPackBytes ${value.splitPackBytes} does not match row packBytes ${row.packBytes}`);
      check(value.splitPackSha256 === row.packSha256,
        "distributionSize: splitPackSha256 does not match row packSha256");
      check(value.executableSha256 === row.executableSha256,
        "distributionSize: executableSha256 does not match row executableSha256");
      check(row.bundlePack && value.files.some((entry) => entry?.path === "Contents/Resources/app.oxpak" && entry.role === "split-pack"),
        "distributionSize: macOS split pack path is missing");
      check(value.ancillaryBytes > 0 && value.totalInstalledBytes > row.wholeExecutableBytes + row.packBytes,
        "distributionSize: macOS bundle measurement does not include ancillary bundle files");
    } else {
      check(value.executableBytes === row.wholeExecutableBytes && value.totalInstalledBytes === row.wholeExecutableBytes,
        "distributionSize: single-file executable/total does not match row wholeExecutableBytes");
      check(value.executableSha256 === row.executableSha256,
        "distributionSize: executableSha256 does not match row executableSha256");
      check(row.bundlePack === null, "distributionSize: single-file row must not have bundlePack");
    }
  }
  return { ok: errors.length === 0, errors };
}

function parseArgs(argv) {
  const opts = {
    output: null,
    platform: null,
    expectedExecutable: null,
    expectedPack: null,
    out: null,
    help: false,
  };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--help" || arg === "-h") {
      opts.help = true;
      continue;
    }
    if (!arg.startsWith("--")) {
      if (opts.output === null) {
        opts.output = arg;
        continue;
      }
      throw new DistributionSizeError("BAD_ARGUMENT", `unexpected argument ${JSON.stringify(arg)}`);
    }
    const eq = arg.indexOf("=");
    const name = eq === -1 ? arg.slice(2) : arg.slice(2, eq);
    const value = () => {
      if (eq !== -1) return arg.slice(eq + 1);
      i += 1;
      if (i >= argv.length) throw new DistributionSizeError("BAD_ARGUMENT", `--${name} requires a value`);
      return argv[i];
    };
    switch (name) {
      case "output": opts.output = value(); break;
      case "platform": opts.platform = value(); break;
      case "expected-executable": opts.expectedExecutable = value(); break;
      case "expected-pack": opts.expectedPack = value(); break;
      case "out": opts.out = path.resolve(value()); break;
      default: throw new DistributionSizeError("BAD_ARGUMENT", `unknown option --${name}`);
    }
  }
  return opts;
}

const USAGE = `Usage: node scripts/aot/distribution-size.mjs [options] <output>

Measure the complete installed distribution of one built Linux/Windows
single-file executable or macOS .app bundle, including ancillary bundle files.

Options:
  --output PATH              Built output (file or .app bundle; may be positional)
  --platform ID              linux-x64, darwin-arm64, or win32-x64
  --expected-executable PATH Verify the bundle executable path
  --expected-pack PATH       Verify the macOS split pack path
  --out PATH                 Also write the measurement JSON to PATH
  --help                     Show this help

The compressed size field is a deterministic compressed-download PROXY, not a
real installer/download archive measurement. Prints JSON on stdout.
`;

export function main(argv = process.argv.slice(2)) {
  const opts = parseArgs(argv);
  if (opts.help) {
    process.stdout.write(USAGE);
    return 0;
  }
  if (!opts.output) throw new DistributionSizeError("BAD_ARGUMENT", "output path is required");
  const measurement = measureDistributionSize(opts.output, {
    platform: opts.platform,
    expectedExecutable: opts.expectedExecutable,
    expectedPack: opts.expectedPack,
  });
  const json = `${JSON.stringify(measurement, null, 2)}\n`;
  if (opts.out) {
    fs.mkdirSync(path.dirname(opts.out), { recursive: true });
    fs.writeFileSync(opts.out, json);
  }
  process.stdout.write(json);
  return 0;
}

const invokedDirectly = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (invokedDirectly) {
  try {
    process.exitCode = main();
  } catch (error) {
    if (error instanceof DistributionSizeError) {
      process.stderr.write(`distribution-size: ${error.code}: ${error.message}\n`);
    } else {
      process.stderr.write(`distribution-size: UNSUPPORTED: ${error?.stack ?? error}\n`);
    }
    process.exitCode = 1;
  }
}
