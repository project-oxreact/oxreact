// SPDX-License-Identifier: MIT
// Environment pinning, file/directory SHA-256 fingerprinting, ELF stripped
// detection, and cross-run environment comparison for M0 and A-F benchmarks.

import { execFileSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { findLavapipeIcd } from "../lavapipe.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
export const REPO_ROOT = path.resolve(__dirname, "../..");

const RUNTIME_HOOK_PREFIX = Buffer.from("Oxreact.RuntimeHookPolicy/0001=", "ascii");
const RUNTIME_HOOK_CAPABILITY = Buffer.from("OXPKv2OK", "ascii");
const RUNTIME_HOOK_RECORD_LEN = RUNTIME_HOOK_PREFIX.length + 1 + RUNTIME_HOOK_CAPABILITY.length; // 40 bytes

/** Host platform identifier matching release-lib.mjs (e.g. linux-x64, darwin-arm64, win32-x64). */
export function hostPlatformId(platform = process.platform, arch = process.arch) {
  return `${platform}-${arch}`;
}

/**
 * Streaming SHA-256 of the first `prefixBytes` of `filePath`, also computing a
 * template-normalized SHA-256 where ONLY the 1-byte RuntimeHooks policy slot
 * inside `Oxreact.RuntimeHookPolicy/0001=<T|0|1>OXPKv2OK` is normalized back
 * to `'T'` (Template). Also checks that any pre-pack alignment gap bytes in
 * `[prefixBytes, packOffset)` are all zero.
 */
export function inspectRuntimePrefix(filePath, prefixBytes, { packOffset = null } = {}) {
  if (!filePath || !fs.existsSync(filePath)) return null;
  const stat = fs.statSync(filePath);
  if (!stat.isFile()) return null;
  const targetLen = typeof prefixBytes === "number" ? prefixBytes : stat.size;
  if (targetLen <= 0 || targetLen > stat.size) {
    return {
      ok: false,
      error: `prefix length ${targetLen} out of bounds for file size ${stat.size}`,
      rawPrefixSha256: null,
      templateNormalizedSha256: null,
      runtimeHooksPolicy: null,
      policyRecordCount: 0,
      paddingAllZero: null,
    };
  }

  const rawHash = crypto.createHash("sha256");
  const normHash = crypto.createHash("sha256");
  const fd = fs.openSync(filePath, "r");
  const chunkSize = 1024 * 1024;
  const readBuf = Buffer.allocUnsafe(chunkSize);
  let carry = Buffer.alloc(0);
  let remaining = targetLen;
  let policy = null;
  let policyRecordCount = 0;

  const normalizeSlice = (buf, flushLen) => {
    // Only normalize occurrences whose 40-byte record starts within [0, flushLen).
    // Copy before mutating so rawHash sees untouched bytes.
    let copy = null;
    let searchFrom = 0;
    while (searchFrom < flushLen) {
      const idx = buf.indexOf(RUNTIME_HOOK_PREFIX, searchFrom);
      if (idx === -1 || idx >= flushLen) break;
      if (idx + RUNTIME_HOOK_RECORD_LEN <= buf.length) {
        const capStart = idx + RUNTIME_HOOK_PREFIX.length + 1;
        if (buf.subarray(capStart, capStart + RUNTIME_HOOK_CAPABILITY.length).equals(RUNTIME_HOOK_CAPABILITY)) {
          const policyByte = buf[idx + RUNTIME_HOOK_PREFIX.length];
          policyRecordCount += 1;
          if (policyByte === 0x54) policy = "template"; // 'T'
          else if (policyByte === 0x31) policy = "enabled"; // '1'
          else if (policyByte === 0x30) policy = "disabled"; // '0'
          else policy = "unknown";
          if (policyByte !== 0x54) {
            if (!copy) copy = Buffer.from(buf);
            copy[idx + RUNTIME_HOOK_PREFIX.length] = 0x54; // normalize to 'T'
          }
        }
      }
      searchFrom = idx + 1;
    }
    return (copy ?? buf).subarray(0, flushLen);
  };

  try {
    let filePos = 0;
    while (remaining > 0) {
      const toRead = Math.min(chunkSize, remaining);
      const n = fs.readSync(fd, readBuf, 0, toRead, filePos);
      if (n <= 0) break;
      filePos += n;
      remaining -= n;
      const piece = n === readBuf.length ? readBuf : readBuf.subarray(0, n);
      rawHash.update(piece);

      const combined = carry.length > 0 ? Buffer.concat([carry, piece]) : piece;
      const keep = remaining > 0 ? Math.min(RUNTIME_HOOK_RECORD_LEN - 1, combined.length) : 0;
      const flushLen = combined.length - keep;
      if (flushLen > 0) {
        normHash.update(normalizeSlice(combined, flushLen));
      }
      carry = keep > 0 ? Buffer.from(combined.subarray(flushLen)) : Buffer.alloc(0);
    }
    if (carry.length > 0) {
      normHash.update(normalizeSlice(carry, carry.length));
    }

    let paddingAllZero = null;
    if (typeof packOffset === "number" && packOffset >= targetLen && packOffset <= stat.size) {
      const gapLen = packOffset - targetLen;
      if (gapLen === 0) {
        paddingAllZero = true;
      } else if (gapLen <= 65536) {
        const gap = Buffer.allocUnsafe(gapLen);
        fs.readSync(fd, gap, 0, gapLen, targetLen);
        paddingAllZero = gap.every((b) => b === 0);
      } else {
        paddingAllZero = false;
      }
    }

    return {
      ok: true,
      prefixBytes: targetLen,
      rawPrefixSha256: rawHash.digest("hex"),
      templateNormalizedSha256: normHash.digest("hex"),
      runtimeHooksPolicy: policy,
      policyRecordCount,
      paddingAllZero,
    };
  } finally {
    fs.closeSync(fd);
  }
}

/** Streaming SHA-256 hex digest of a file, or null if unreadable. */
export function sha256File(filePath) {
  if (!filePath || !fs.existsSync(filePath)) return null;
  const stat = fs.statSync(filePath);
  if (!stat.isFile()) return null;
  const hash = crypto.createHash("sha256");
  const fd = fs.openSync(filePath, "r");
  const buffer = Buffer.allocUnsafe(1024 * 1024);
  try {
    let bytesRead = 0;
    while ((bytesRead = fs.readSync(fd, buffer, 0, buffer.length, null)) > 0) {
      hash.update(bytesRead === buffer.length ? buffer : buffer.subarray(0, bytesRead));
    }
  } finally {
    fs.closeSync(fd);
  }
  return hash.digest("hex");
}

/** Deterministic SHA-256 manifest digest of all files inside a directory. */
export function sha256DirectoryManifest(dirPath, { filter = null } = {}) {
  if (!dirPath || !fs.existsSync(dirPath)) {
    return { exists: false, path: dirPath ?? null, fileCount: 0, totalBytes: 0, sha256: null };
  }
  const stat = fs.statSync(dirPath);
  if (!stat.isDirectory()) {
    return { exists: false, path: dirPath, fileCount: 0, totalBytes: 0, sha256: null };
  }
  const files = [];
  const walk = (current, relPrefix) => {
    const entries = fs.readdirSync(current, { withFileTypes: true }).sort((a, b) =>
      a.name < b.name ? -1 : a.name > b.name ? 1 : 0,
    );
    for (const entry of entries) {
      const full = path.join(current, entry.name);
      const rel = relPrefix ? `${relPrefix}/${entry.name}` : entry.name;
      if (entry.isDirectory()) {
        walk(full, rel);
      } else if (entry.isFile()) {
        if (!filter || filter(rel, full)) {
          files.push({ rel, full });
        }
      }
    }
  };
  walk(dirPath, "");

  const manifestHash = crypto.createHash("sha256");
  let totalBytes = 0;
  for (const file of files) {
    const size = fs.statSync(file.full).size;
    totalBytes += size;
    const digest = sha256File(file.full);
    manifestHash.update(`${file.rel}\0${size}\0${digest}\n`);
  }
  return {
    exists: true,
    path: dirPath,
    fileCount: files.length,
    totalBytes,
    sha256: manifestHash.digest("hex"),
  };
}

/** Runs a read-only command with a hard timeout, returning trimmed stdout or null. */
function runReadOnly(command, args, { cwd = REPO_ROOT, timeoutMs = 5000 } = {}) {
  try {
    return execFileSync(command, args, {
      cwd,
      encoding: "utf8",
      timeout: timeoutMs,
      maxBuffer: 8 * 1024 * 1024,
      stdio: ["ignore", "pipe", "ignore"],
    }).trim();
  } catch {
    return null;
  }
}

/** Current Linux cgroup cpu.weight (10000 in measurement systemd scope), or null. */
export function readCpuWeight() {
  if (process.platform !== "linux") return null;
  try {
    const cgroup = fs.readFileSync("/proc/self/cgroup", "utf8").trim().split("::")[1];
    if (!cgroup) return null;
    const raw = fs.readFileSync(path.join("/sys/fs/cgroup", cgroup, "cpu.weight"), "utf8").trim();
    const weight = Number(raw);
    return Number.isFinite(weight) ? weight : null;
  } catch {
    return null;
  }
}

/** Reads Linux CPU scaling governor for cpu0, or null. */
export function readCpuGovernor() {
  if (process.platform !== "linux") return null;
  try {
    return fs.readFileSync("/sys/devices/system/cpu/cpu0/cpufreq/scaling_governor", "utf8").trim() || null;
  } catch {
    return null;
  }
}

/**
 * Inspects whether a native executable is stripped.
 * For ELF64/ELF32, parses section headers directly (checking for SHT_SYMTAB = 2)
 * without external dependencies. Falls back to `file` output when non-ELF.
 */
export function detectStrippedBinary(filePath) {
  if (!filePath || !fs.existsSync(filePath)) return null;
  let fd;
  try {
    const stat = fs.statSync(filePath);
    if (!stat.isFile() || stat.size < 64) return null;
    fd = fs.openSync(filePath, "r");
    const hdr = Buffer.alloc(64);
    fs.readSync(fd, hdr, 0, 64, 0);

    // ELF magic: 0x7f 'E' 'L' 'F'
    if (hdr[0] === 0x7f && hdr[1] === 0x45 && hdr[2] === 0x4c && hdr[3] === 0x46) {
      const elfClass = hdr[4]; // 1 = 32-bit, 2 = 64-bit
      const endian = hdr[5]; // 1 = LE, 2 = BE
      if (endian !== 1) return null;
      const shoff = elfClass === 2 ? Number(hdr.readBigUInt64LE(40)) : hdr.readUInt32LE(32);
      const shentsize = elfClass === 2 ? hdr.readUInt16LE(58) : hdr.readUInt16LE(46);
      const shnum = elfClass === 2 ? hdr.readUInt16LE(60) : hdr.readUInt16LE(48);
      if (shoff === 0 || shnum === 0 || shentsize < 40) {
        // No section headers => stripped binary.
        return true;
      }
      const tableSize = shentsize * shnum;
      if (shoff + tableSize > stat.size || tableSize > 16 * 1024 * 1024) return null;
      const sections = Buffer.allocUnsafe(tableSize);
      fs.readSync(fd, sections, 0, tableSize, shoff);
      for (let i = 0; i < shnum; i += 1) {
        const shType = sections.readUInt32LE(i * shentsize + 4);
        // SHT_SYMTAB (2) indicates unstripped symbol table.
        if (shType === 2) return false;
      }
      return true;
    }
  } catch {
    return null;
  } finally {
    if (fd !== undefined) fs.closeSync(fd);
  }

  const fileDesc = runReadOnly("file", ["-b", filePath], { timeoutMs: 3000 });
  if (!fileDesc) return null;
  if (/\bnot stripped\b/i.test(fileDesc)) return false;
  if (/\bstripped\b/i.test(fileDesc)) return true;
  return null;
}

/** Collects sorted fontconfig fingerprint when `fc-list` is installed. */
export function collectFontFingerprint(timeoutMs = 5000) {
  const output = runReadOnly("fc-list", ["--format=%{file}|%{family}|%{style}\n"], { timeoutMs });
  if (!output) {
    return { available: false, count: null, sha256: null };
  }
  const lines = output
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean)
    .sort();
  const digest = crypto.createHash("sha256").update(`${lines.join("\n")}\n`).digest("hex");
  return {
    available: true,
    count: lines.length,
    sha256: digest,
  };
}

/** Collects a complete M0 environment pin snapshot for reproducibility and auditing. */
export function collectEnvironmentPin({
  repoRoot = REPO_ROOT,
  appDistDir = path.join(REPO_ROOT, "vendor/excalidraw/excalidraw-app/build"),
  scenesDir = path.join(REPO_ROOT, "tests/excalidraw/fixtures"),
  adapter = "hardware",
  headless = false,
  lavapipe = false,
  viewport = { width: 1280, height: 800 },
  panHz = 180,
  typingHz = 60,
  skipSlowProbes = false,
} = {}) {
  const gitHead = runReadOnly("git", ["rev-parse", "HEAD"], { cwd: repoRoot });
  const gitBranch = runReadOnly("git", ["rev-parse", "--abbrev-ref", "HEAD"], { cwd: repoRoot });
  const gitDirtyLines = runReadOnly("git", ["status", "--porcelain"], { cwd: repoRoot });
  const gitDirtyCount = gitDirtyLines === null
    ? null
    : gitDirtyLines === ""
      ? 0
      : gitDirtyLines.split(/\r?\n/).length;

  const excalidrawDir = path.join(repoRoot, "vendor/excalidraw");
  const excHead = fs.existsSync(excalidrawDir)
    ? runReadOnly("git", ["-C", excalidrawDir, "rev-parse", "HEAD"], { cwd: repoRoot })
    : null;
  const excStatus = fs.existsSync(excalidrawDir)
    ? runReadOnly("git", ["-C", excalidrawDir, "status", "--porcelain"], { cwd: repoRoot })
    : null;

  const lockfilePaths = [
    ["Cargo.lock", path.join(repoRoot, "Cargo.lock")],
    ["package-lock.json", path.join(repoRoot, "package-lock.json")],
    ["rust-toolchain.toml", path.join(repoRoot, "rust-toolchain.toml")],
    ["vendor/excalidraw/yarn.lock", path.join(repoRoot, "vendor/excalidraw/yarn.lock")],
  ];
  const lockfiles = {};
  for (const [label, fullPath] of lockfilePaths) {
    const exists = fs.existsSync(fullPath);
    lockfiles[label] = {
      exists,
      bytes: exists ? fs.statSync(fullPath).size : null,
      sha256: exists ? sha256File(fullPath) : null,
    };
  }

  let rustToolchain = null;
  const toolchainFile = path.join(repoRoot, "rust-toolchain.toml");
  if (fs.existsSync(toolchainFile)) {
    const text = fs.readFileSync(toolchainFile, "utf8");
    const match = text.match(/channel\s*=\s*"([^"]+)"/);
    rustToolchain = match ? match[1] : text.trim();
  }

  const cpus = os.cpus();
  const lavapipeIcd = findLavapipeIcd();
  const hyprVersion = !skipSlowProbes && process.platform === "linux"
    ? runReadOnly("Hyprland", ["--version"], { cwd: repoRoot, timeoutMs: 3000 })?.split(/\r?\n/)[0] ?? null
    : null;
  const vulkanSummary = !skipSlowProbes
    ? runReadOnly("vulkaninfo", ["--summary"], { cwd: repoRoot, timeoutMs: 5000 })
    : null;

  const distIndexHtml = appDistDir ? path.join(appDistDir, "index.html") : null;
  const distManifest = skipSlowProbes
    ? {
        exists: Boolean(appDistDir && fs.existsSync(appDistDir)),
        path: appDistDir ?? null,
        fileCount: null,
        totalBytes: null,
        sha256: null,
      }
    : sha256DirectoryManifest(appDistDir);
  const scenesManifest = sha256DirectoryManifest(scenesDir, {
    filter: (rel) => rel.endsWith(".excalidraw"),
  });

  return {
    capturedAt: new Date().toISOString(),
    git: {
      head: gitHead,
      branch: gitBranch,
      dirtyFileCount: gitDirtyCount,
    },
    excalidraw: {
      head: excHead,
      clean: excStatus === null ? null : excStatus === "",
    },
    lockfiles,
    toolchains: {
      rustc: runReadOnly("rustc", ["--version"], { cwd: repoRoot }),
      cargo: runReadOnly("cargo", ["--version"], { cwd: repoRoot }),
      rustToolchainChannel: rustToolchain,
      node: process.version,
    },
    host: {
      platform: process.platform,
      arch: process.arch,
      platformId: hostPlatformId(),
      release: os.release(),
      osVersion: typeof os.version === "function" ? os.version() : null,
      cpuModel: cpus[0]?.model ?? null,
      cpuCores: cpus.length,
      totalMemoryBytes: os.totalmem(),
      cpuGovernor: readCpuGovernor(),
      cpuWeight: readCpuWeight(),
      loadAverage: os.loadavg().slice(0, 3).map((v) => Number(v.toFixed(2))),
    },
    display: {
      waylandDisplay: process.env.WAYLAND_DISPLAY ?? null,
      x11Display: process.env.DISPLAY ?? null,
      compositor: hyprVersion,
      viewport,
      panHz,
      typingHz,
      adapter: lavapipe ? "software" : adapter,
      headless: Boolean(headless || lavapipe),
      lavapipe: Boolean(lavapipe),
      lavapipeIcd,
      inheritedVkIcd: process.env.VK_ICD_FILENAMES ?? process.env.VK_DRIVER_FILES ?? null,
      nvidiaDriver: !skipSlowProbes && process.platform === "linux"
        ? runReadOnly("nvidia-smi", ["--query-gpu=name,driver_version", "--format=csv,noheader"], { cwd: repoRoot, timeoutMs: 3000 })
        : null,
      vulkanSummary: vulkanSummary ? vulkanSummary.slice(0, 4000) : null,
    },
    fonts: skipSlowProbes ? { available: null, count: null, sha256: null } : collectFontFingerprint(),
    appInputs: {
      indexHtmlSha256: distIndexHtml && fs.existsSync(distIndexHtml) ? sha256File(distIndexHtml) : null,
      dist: distManifest,
      scenes: scenesManifest,
    },
  };
}

function getPath(obj, dotPath) {
  let cur = obj;
  for (const part of dotPath.split(".")) {
    if (cur === null || cur === undefined) return undefined;
    cur = cur[part];
  }
  return cur;
}

const PIN_CHECKS = Object.freeze([
  ["host.platform", "error"],
  ["host.arch", "error"],
  ["host.cpuModel", "error"],
  ["host.cpuWeight", "error"],
  ["display.compositor", "error"],
  ["display.vulkanSummary", "error"],
  ["display.nvidiaDriver", "error"],
  ["display.adapter", "error"],
  ["display.headless", "error"],
  ["display.lavapipe", "error"],
  ["display.panHz", "error"],
  ["display.typingHz", "error"],
  ["display.viewport.width", "error"],
  ["display.viewport.height", "error"],
  ["appInputs.indexHtmlSha256", "error"],
  ["appInputs.dist.sha256", "error"],
  ["appInputs.scenes.sha256", "error"],
  ["excalidraw.head", "error"],
  ["excalidraw.clean", "error"],
  ["toolchains.rustc", "warning"],
  ["toolchains.node", "warning"],
  ["git.head", "warning"],
  ["fonts.sha256", "warning"],
  ["host.cpuGovernor", "warning"],
]);

/** Compares two environment pins, flagging hardware/display/input/toolchain drift. */
export function compareEnvironmentPins(first, second) {
  const differences = [];
  for (const [field, severity] of PIN_CHECKS) {
    const a = getPath(first, field);
    const b = getPath(second, field);
    if (a === undefined && b === undefined) continue;
    if (a === null && b === null) continue;
    if (a !== b) {
      differences.push({ field, first: a ?? null, second: b ?? null, severity });
    }
  }
  // Lockfile names contain dots and cannot be resolved as dotted paths.
  const locks = new Set([...Object.keys(first?.lockfiles ?? {}), ...Object.keys(second?.lockfiles ?? {})]);
  for (const name of locks) {
    const a = first?.lockfiles?.[name]?.sha256;
    const b = second?.lockfiles?.[name]?.sha256;
    if (a !== b) differences.push({ field: `lockfiles.${name}.sha256`, first: a, second: b, severity: "error" });
  }
  const hasErrors = differences.some((d) => d.severity === "error");
  return {
    matched: !hasErrors,
    exactMatch: differences.length === 0,
    differences,
  };
}
