#!/usr/bin/env node
// SPDX-License-Identifier: MIT
// Shared helpers for the opt-in AOT release rehearsal (scripts/aot/release*.mjs).
// Everything here is fail-closed: malformed evidence, missing files and crashed
// processes are reported, never converted into a passing result.

import { spawn, spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { performance } from "node:perf_hooks";
import { fileURLToPath } from "node:url";

export const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

export const SCHEMA = Object.freeze({
  fixtures: "oxreact-aot-release-fixtures/1",
  evidence: "oxreact-aot-release-evidence/1",
  smoke: "oxreact-aot-release-smoke/1",
  rollback: "oxreact-aot-release-rollback/1",
  gate: "oxreact-aot-release-gate/1",
  feature: "oxreact-aot-feature-evidence/1",
  signing: "oxreact-aot-release-signing/1",
});

export const EXPECTED_BUILD_COMMANDS = Object.freeze({
  reference: "cargo build --profile dist -p oxreact-host --bin oxreact-runtime",
  compact: "cargo build --profile dist -p oxreact-compact --bin oxreact-compact",
});

export const DEFAULT_PLATFORMS = Object.freeze(["linux-x64", "darwin-arm64", "win32-x64"]);

/** Parse CLI flags without a shell. `spec[key] = {type, multiple?, required?}`. */
export function parseArgs(argv, spec) {
  const values = {};
  for (const [key, entry] of Object.entries(spec)) {
    values[key] = entry.multiple ? [] : entry.type === "boolean" ? false : undefined;
  }
  const byFlag = new Map(Object.keys(spec).map((key) => [`--${key}`, key]));
  for (let i = 0; i < argv.length; i += 1) {
    const raw = argv[i];
    if (!raw.startsWith("--")) {
      throw new Error(`unexpected positional argument ${JSON.stringify(raw)}`);
    }
    const eq = raw.indexOf("=");
    const flag = eq === -1 ? raw : raw.slice(0, eq);
    const key = byFlag.get(flag);
    if (!key) throw new Error(`unknown option ${flag}`);
    const entry = spec[key];
    if (entry.type === "boolean") {
      if (eq !== -1) throw new Error(`${flag} does not take a value`);
      values[key] = true;
      continue;
    }
    let value;
    if (eq !== -1) {
      value = raw.slice(eq + 1);
    } else {
      i += 1;
      if (i >= argv.length || argv[i].startsWith("--")) {
        throw new Error(`missing value for ${flag}`);
      }
      value = argv[i];
    }
    if (entry.type === "number") {
      const parsed = Number(value);
      if (!Number.isFinite(parsed)) throw new Error(`invalid number for ${flag}: ${value}`);
      value = parsed;
    }
    if (entry.multiple) values[key].push(value);
    else values[key] = value;
  }
  for (const [key, entry] of Object.entries(spec)) {
    if (entry.required && (values[key] === undefined || (entry.multiple && values[key].length === 0))) {
      throw new Error(`missing required option --${key}`);
    }
  }
  return values;
}

export function usageLine(name, text) {
  return `usage: node scripts/aot/${name} ${text}`;
}

export function sha256Buffer(buffer) {
  return crypto.createHash("sha256").update(buffer).digest("hex");
}

export function sha256File(filePath) {
  const hash = crypto.createHash("sha256");
  const fd = fs.openSync(filePath, "r");
  try {
    const chunk = Buffer.allocUnsafe(1 << 20);
    while (true) {
      const read = fs.readSync(fd, chunk, 0, chunk.length, null);
      if (read === 0) break;
      hash.update(chunk.subarray(0, read));
    }
  } finally {
    fs.closeSync(fd);
  }
  return hash.digest("hex");
}

export function sha256Text(text) {
  return sha256Buffer(Buffer.from(String(text)));
}

/** Resolve a binary path, adding .exe on Windows when the caller omitted it. */
export function resolveBinaryPath(candidate) {
  const resolved = path.resolve(candidate);
  if (fs.existsSync(resolved)) {
    const stat = fs.statSync(resolved);
    if (!stat.isFile()) throw new Error(`binary is not a regular file: ${resolved}`);
    return resolved;
  }
  if (process.platform === "win32" && !resolved.toLowerCase().endsWith(".exe")) {
    const withExe = `${resolved}.exe`;
    if (fs.existsSync(withExe) && fs.statSync(withExe).isFile()) return withExe;
  }
  throw new Error(`binary not found: ${resolved}`);
}

export function resolveExistingFile(candidate, label = "file") {
  const resolved = path.resolve(candidate);
  if (!fs.existsSync(resolved)) throw new Error(`${label} not found: ${resolved}`);
  const stat = fs.statSync(resolved);
  if (!stat.isFile()) throw new Error(`${label} is not a regular file: ${resolved}`);
  return resolved;
}

export function executableSuffix() {
  return process.platform === "win32" ? ".exe" : "";
}

/** Read enough bytes to identify ELF, PE or Mach-O format and architecture. */
export function inspectExecutable(filePath) {
  let fd;
  try {
    fd = fs.openSync(filePath, "r");
    const head = Buffer.alloc(8192);
    const read = fs.readSync(fd, head, 0, head.length, 0);
    const bytes = head.subarray(0, read);
    if (bytes.length < 4) {
      return { format: "unknown", arch: "unknown", bits: null, endian: null, error: "file too small" };
    }
    if (bytes[0] === 0x7f && bytes[1] === 0x45 && bytes[2] === 0x4c && bytes[3] === 0x46) {
      if (bytes.length < 20) {
        return { format: "elf", arch: "unknown", bits: null, endian: null, error: "truncated ELF header" };
      }
      const bits = bytes[4] === 2 ? 64 : bytes[4] === 1 ? 32 : null;
      const endian = bytes[5] === 1 ? "little" : bytes[5] === 2 ? "big" : null;
      const machine = endian === "big" ? bytes.readUInt16BE(18) : bytes.readUInt16LE(18);
      const arch = { 0x3e: "x86_64", 0xb7: "aarch64", 0x03: "x86" }[machine] ?? `machine-0x${machine.toString(16)}`;
      return { format: "elf", arch, bits, endian };
    }
    if (bytes[0] === 0x4d && bytes[1] === 0x5a) {
      if (bytes.length < 0x40) {
        return { format: "pe", arch: "unknown", bits: null, endian: "little", error: "truncated DOS header" };
      }
      const lfanew = bytes.readUInt32LE(0x3c);
      let pe = lfanew;
      let peBytes = bytes;
      if (pe + 6 > bytes.length) {
        const region = Buffer.alloc(pe + 6);
        const n = fs.readSync(fd, region, 0, region.length, 0);
        if (n < pe + 6) {
          return { format: "pe", arch: "unknown", bits: null, endian: "little", error: "truncated PE header" };
        }
        peBytes = region;
      }
      if (peBytes.subarray(pe, pe + 4).toString("latin1") !== "PE\0\0") {
        return { format: "pe", arch: "unknown", bits: null, endian: "little", error: "missing PE signature" };
      }
      const machine = peBytes.readUInt16LE(pe + 4);
      const arch = { 0x8664: "x86_64", 0xaa64: "aarch64", 0x014c: "x86" }[machine] ?? `machine-0x${machine.toString(16)}`;
      const optionalMagic = pe + 24 <= peBytes.length ? peBytes.readUInt16LE(pe + 24) : null;
      const bits = optionalMagic === 0x20b ? 64 : optionalMagic === 0x10b ? 32 : null;
      return { format: "pe", arch, bits, endian: "little" };
    }
    if (bytes.length >= 8) {
      const magicLE = bytes.readUInt32LE(0);
      if (magicLE === 0xfeedfacf || magicLE === 0xfeedface) {
        const bits = magicLE === 0xfeedfacf ? 64 : 32;
        const cpu = bytes.readUInt32LE(4);
        const arch = { 0x01000007: "x86_64", 0x0100000c: "aarch64", 7: "x86", 12: "arm" }[cpu] ?? `cpu-0x${cpu.toString(16)}`;
        return { format: "macho", arch, bits, endian: "little" };
      }
      const magicBE = bytes.readUInt32BE(0);
      if (magicBE === 0xfeedfacf || magicBE === 0xfeedface) {
        const bits = magicBE === 0xfeedfacf ? 64 : 32;
        const cpu = bytes.readUInt32BE(4);
        const arch = { 0x01000007: "x86_64", 0x0100000c: "aarch64", 7: "x86", 12: "arm" }[cpu] ?? `cpu-0x${cpu.toString(16)}`;
        return { format: "macho", arch, bits, endian: "big" };
      }
      if (magicBE === 0xcafebabe || magicLE === 0xbebafeca) {
        return { format: "macho", arch: "fat", bits: null, endian: null, error: "universal Mach-O is not supported by this inspector" };
      }
    }
    return { format: "unknown", arch: "unknown", bits: null, endian: null, error: "unrecognized executable magic" };
  } catch (error) {
    return { format: "unknown", arch: "unknown", bits: null, endian: null, error: error.message };
  } finally {
    if (fd !== undefined) fs.closeSync(fd);
  }
}

export function hostPlatformId() {
  return `${process.platform}-${process.arch}`;
}

export function hostArchName(arch = process.arch) {
  return { x64: "x86_64", arm64: "aarch64", ia32: "x86" }[arch] ?? arch;
}

export function hostOsName(platform = process.platform) {
  return platform === "darwin" ? "macos" : platform;
}

export function expectedExecutableFormat(platform = process.platform) {
  return { linux: "elf", darwin: "macho", win32: "pe" }[platform] ?? platform;
}

export function hostTargetString() {
  const os = process.platform === "darwin" ? "darwin" : process.platform;
  return `${os}-${hostArchName()}`;
}

export function validateDescriptor(descriptor, { expectedArch = hostArchName(), expectedOs = hostOsName() } = {}) {
  const errors = [];
  if (!descriptor || typeof descriptor !== "object" || Array.isArray(descriptor)) {
    return { ok: false, errors: ["descriptor is not a JSON object"] };
  }
  const required = [
    "schema", "runtime", "engine", "engineBuild", "compilerBuild", "bytecodeFormat",
    "arch", "os", "abi", "endian", "pointerBits", "jsValueBytes", "parser",
  ];
  for (const key of required) {
    if (!(key in descriptor)) errors.push(`missing descriptor field ${key}`);
  }
  if (descriptor.schema !== 1) errors.push(`schema must be 1, got ${JSON.stringify(descriptor.schema)}`);
  if (descriptor.runtime !== "compact") errors.push(`runtime must be "compact", got ${JSON.stringify(descriptor.runtime)}`);
  if (descriptor.engine !== "quickjs-ng") errors.push(`engine must be "quickjs-ng", got ${JSON.stringify(descriptor.engine)}`);
  if (typeof descriptor.engineBuild !== "string" || !descriptor.engineBuild.includes("quickjs-ng")) {
    errors.push("engineBuild must identify the QuickJS-ng build");
  }
  if (typeof descriptor.compilerBuild !== "string" || descriptor.compilerBuild.length === 0) {
    errors.push("compilerBuild must be a non-empty string");
  }
  if (!Number.isInteger(descriptor.bytecodeFormat) || descriptor.bytecodeFormat < 1) {
    errors.push("bytecodeFormat must be a positive integer");
  }
  if (typeof descriptor.parser !== "boolean") errors.push("parser must be boolean");
  if (descriptor.arch !== expectedArch) errors.push(`arch ${descriptor.arch} does not match host ${expectedArch}`);
  if (descriptor.os !== expectedOs) errors.push(`os ${descriptor.os} does not match host ${expectedOs}`);
  if (descriptor.endian !== "little") errors.push(`expected little endian, got ${JSON.stringify(descriptor.endian)}`);
  if (descriptor.pointerBits !== 64) errors.push(`expected 64-bit pointers, got ${JSON.stringify(descriptor.pointerBits)}`);
  if (descriptor.abi !== "msvc" && descriptor.abi !== "gnu" && descriptor.abi !== "musl" && descriptor.abi !== "apple") {
    errors.push(`unknown abi ${JSON.stringify(descriptor.abi)}`);
  }
  return { ok: errors.length === 0, errors };
}

export function killTree(child, signal) {
  if (!child.pid) return;
  if (process.platform === "win32") {
    spawnSync("taskkill", ["/pid", String(child.pid), "/T", "/F"], {
      stdio: "ignore",
      windowsHide: true,
    });
    return;
  }
  try {
    process.kill(-child.pid, signal);
  } catch {
    // ESRCH: already exited.
  }
}

/** Run a command directly, capture output, and kill its process tree on timeout. */
export function runProcess(command, args, {
  cwd,
  env,
  timeoutMs = 60_000,
  maxOutputBytes = 8 * 1024 * 1024,
} = {}) {
  return new Promise((resolve) => {
    const start = performance.now();
    const chunks = { stdout: [], stderr: [] };
    const sizes = { stdout: 0, stderr: 0 };
    const truncated = { stdout: false, stderr: false };
    let child;
    try {
      child = spawn(command, args, {
        cwd,
        env: env ?? process.env,
        stdio: ["ignore", "pipe", "pipe"],
        detached: process.platform !== "win32",
        windowsHide: true,
      });
    } catch (error) {
      resolve({
        ok: false,
        status: null,
        signal: null,
        timedOut: false,
        spawnError: error.message,
        durationMs: performance.now() - start,
        stdout: "",
        stderr: "",
        stdoutTruncated: false,
        stderrTruncated: false,
        command,
        args,
      });
      return;
    }

    const collect = (name) => (chunk) => {
      if (sizes[name] >= maxOutputBytes) {
        truncated[name] = true;
        return;
      }
      const take = Math.min(chunk.length, maxOutputBytes - sizes[name]);
      chunks[name].push(chunk.subarray(0, take));
      sizes[name] += take;
      if (take < chunk.length) truncated[name] = true;
    };
    child.stdout.on("data", collect("stdout"));
    child.stderr.on("data", collect("stderr"));

    let timedOut = false;
    let settled = false;
    let killTimer;
    const finish = (status, signal, spawnError) => {
      if (settled) return;
      settled = true;
      clearTimeout(timer);
      clearTimeout(killTimer);
      const effectiveStatus = timedOut ? 124 : status;
      resolve({
        ok: !spawnError && !timedOut && signal === null && effectiveStatus === 0,
        status: effectiveStatus,
        signal,
        timedOut,
        spawnError: spawnError ?? null,
        durationMs: performance.now() - start,
        stdout: Buffer.concat(chunks.stdout).toString("utf8"),
        stderr: Buffer.concat(chunks.stderr).toString("utf8"),
        stdoutTruncated: truncated.stdout,
        stderrTruncated: truncated.stderr,
        command,
        args,
      });
    };

    const timer = setTimeout(() => {
      timedOut = true;
      killTree(child, "SIGTERM");
      killTimer = setTimeout(() => killTree(child, "SIGKILL"), 2000);
    }, timeoutMs);

    child.on("error", (error) => finish(null, null, error.message));
    child.on("close", (code, signal) => finish(code ?? null, signal ?? null, null));
  });
}

export function excerpt(text, max = 4096) {
  const value = String(text ?? "");
  if (value.length <= max) return value;
  return `${value.slice(0, max)}\n...[truncated ${value.length - max} chars]`;
}

export function commandLine(command, args) {
  const quote = (value) => (/[\s"'\\]/.test(value) ? JSON.stringify(value) : value);
  return [command, ...args].map(quote).join(" ");
}

export function writeJsonAtomic(filePath, value) {
  const resolved = path.resolve(filePath);
  fs.mkdirSync(path.dirname(resolved), { recursive: true });
  const temp = path.join(path.dirname(resolved), `.${path.basename(resolved)}.${process.pid}.${Date.now()}.tmp`);
  try {
    fs.writeFileSync(temp, `${JSON.stringify(value, null, 2)}\n`);
    try {
      fs.renameSync(temp, resolved);
    } catch (error) {
      if (process.platform === "win32" && fs.existsSync(resolved)) {
        fs.rmSync(resolved, { force: true });
        fs.renameSync(temp, resolved);
      } else {
        throw error;
      }
    }
  } catch (error) {
    try {
      fs.rmSync(temp, { force: true });
    } catch {
      // Best effort cleanup.
    }
    throw error;
  }
  return resolved;
}

export function readJsonFile(filePath) {
  const resolved = path.resolve(filePath);
  let raw;
  try {
    raw = fs.readFileSync(resolved, "utf8");
  } catch (error) {
    throw new Error(`cannot read ${resolved}: ${error.message}`);
  }
  try {
    return JSON.parse(raw);
  } catch (error) {
    throw new Error(`${resolved} is not valid JSON: ${error.message}`);
  }
}

/** Create a disposable workspace, optionally under a caller-provided base. */
export function createTempWorkspace(baseDir, prefix) {
  let root;
  if (baseDir) {
    root = path.resolve(baseDir);
    fs.mkdirSync(root, { recursive: true });
  } else {
    root = fs.realpathSync(os.tmpdir());
  }
  const dir = fs.mkdtempSync(path.join(root, prefix));
  let removed = false;
  return {
    dir,
    cleanup() {
      if (removed) return true;
      const relative = path.relative(root, dir);
      if (relative.startsWith("..") || path.isAbsolute(relative) || !path.basename(dir).startsWith(prefix)) {
        throw new Error(`refusing to remove workspace outside ${root}: ${dir}`);
      }
      fs.rmSync(dir, { recursive: true, force: true });
      removed = true;
      return !fs.existsSync(dir);
    },
    get removed() {
      return removed;
    },
  };
}

export function copyTree(source, destination) {
  fs.cpSync(source, destination, {
    recursive: true,
    errorOnExist: true,
    force: false,
    preserveTimestamps: false,
  });
}

export function fileDigest(filePath) {
  return {
    path: path.resolve(filePath),
    size: fs.statSync(filePath).size,
    sha256: sha256File(filePath),
  };
}

/**
 * Bounds-checked minimal `.oxpak` reader for evidence and negative fixtures.
 * Returns entry metadata plus data views without ever reading outside the file.
 */
export function readPack(fileOrBuffer) {
  let bytes;
  let source = "<buffer>";
  if (Buffer.isBuffer(fileOrBuffer)) {
    bytes = fileOrBuffer;
  } else {
    source = path.resolve(fileOrBuffer);
    bytes = fs.readFileSync(source);
  }
  if (bytes.length < 32) throw new Error(`${source}: oxpak file is shorter than its header`);
  const magic = bytes.subarray(0, 8).toString("latin1");
  if (!magic.startsWith("OXPK")) throw new Error(`${source}: not an OXPK archive (${JSON.stringify(magic)})`);
  const entryCount = bytes.readUInt32LE(8);
  const indexOffset = bytes.readUInt32LE(12);
  const stringsOffset = bytes.readUInt32LE(16);
  const stringsLength = bytes.readUInt32LE(20);
  const dataOffset = bytes.readUInt32LE(24);
  if (entryCount > 1_000_000) throw new Error(`${source}: excessive oxpak entry count ${entryCount}`);
  if (indexOffset + entryCount * 32 > bytes.length) throw new Error(`${source}: oxpak index out of bounds`);
  if (stringsOffset + stringsLength > bytes.length) throw new Error(`${source}: oxpak strings out of bounds`);
  if (dataOffset > bytes.length) throw new Error(`${source}: oxpak data offset out of bounds`);
  const strings = bytes.subarray(stringsOffset, stringsOffset + stringsLength);
  const entries = [];
  for (let i = 0; i < entryCount; i += 1) {
    const at = indexOffset + i * 32;
    const pathOffset = bytes.readUInt32LE(at + 8);
    const pathLength = bytes.readUInt16LE(at + 12);
    const mimeId = bytes.readUInt16LE(at + 14);
    const dataOffsetEntry = bytes.readUInt32LE(at + 16);
    const dataLength = bytes.readUInt32LE(at + 20);
    const mimeOffset = bytes.readUInt32LE(at + 24);
    const mimeLength = bytes.readUInt16LE(at + 28);
    if (pathOffset + pathLength > strings.length) throw new Error(`${source}: entry ${i} path out of bounds`);
    if (mimeId === 0xffff && mimeOffset + mimeLength > strings.length) {
      throw new Error(`${source}: entry ${i} mime out of bounds`);
    }
    if (dataOffset + dataOffsetEntry + dataLength > bytes.length) {
      throw new Error(`${source}: entry ${i} data out of bounds`);
    }
    const entryPath = strings.subarray(pathOffset, pathOffset + pathLength).toString("utf8");
    const mime = mimeId === 0xffff
      ? strings.subarray(mimeOffset, mimeOffset + mimeLength).toString("utf8")
      : `builtin:${mimeId}`;
    entries.push({
      path: entryPath,
      mime,
      data: bytes.subarray(dataOffset + dataOffsetEntry, dataOffset + dataOffsetEntry + dataLength),
    });
  }
  return entries;
}

export function packEntry(entries, wanted) {
  return entries.find((entry) => entry.path === wanted) ?? null;
}

export function packManifest(entries) {
  const entry = packEntry(entries, "/__oxreact/manifest.json");
  if (!entry) return null;
  return JSON.parse(entry.data.toString("utf8"));
}

export function packBytecodeManifest(entries) {
  const entry = packEntry(entries, "/__oxreact_aot/manifest.json");
  if (!entry) return null;
  return JSON.parse(entry.data.toString("utf8"));
}

/** Parse a PNG header (signature + IHDR) without decoding pixel data. */
export function inspectPng(filePath) {
  const bytes = fs.readFileSync(filePath);
  const signature = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);
  if (bytes.length < 33 || !bytes.subarray(0, 8).equals(signature)) {
    throw new Error(`${filePath}: not a PNG file`);
  }
  if (bytes.subarray(12, 16).toString("latin1") !== "IHDR") {
    throw new Error(`${filePath}: missing PNG IHDR`);
  }
  return {
    width: bytes.readUInt32BE(16),
    height: bytes.readUInt32BE(20),
    bitDepth: bytes[24],
    colorType: bytes[25],
    size: bytes.length,
    sha256: sha256Buffer(bytes),
  };
}

/** A malformed artifact must be rejected cleanly: nonzero exit, no signal, no panic. */
export function isCleanRejection(result) {
  if (result.ok) return { ok: false, reason: "command unexpectedly succeeded" };
  if (result.timedOut) return { ok: false, reason: "command timed out" };
  if (result.spawnError) return { ok: false, reason: `spawn failed: ${result.spawnError}` };
  if (result.signal !== null) return { ok: false, reason: `terminated by signal ${result.signal}` };
  if (typeof result.status !== "number" || result.status === 0) {
    return { ok: false, reason: `unexpected exit status ${JSON.stringify(result.status)}` };
  }
  if (/\bpanicked\b/i.test(result.stderr) || /\bpanicked\b/i.test(result.stdout)) {
    return { ok: false, reason: "process panicked instead of reporting an error" };
  }
  if (result.stderr.trim().length === 0) {
    return { ok: false, reason: "process failed without an error diagnostic on stderr" };
  }
  return { ok: true, reason: `rejected cleanly with exit code ${result.status}` };
}

/** Reject output/report paths that point at an existing directory. */
export function assertOutputFile(filePath) {
  const resolved = path.resolve(filePath);
  if (fs.existsSync(resolved) && fs.statSync(resolved).isDirectory()) {
    throw new Error(`output path is a directory: ${resolved}`);
  }
  return resolved;
}

/** Best-effort read-only repository revision; never mutates git state. */
export async function readGitRevision(cwd = repoRoot) {
  const result = await runProcess("git", ["rev-parse", "HEAD"], { cwd, timeoutMs: 10_000 });
  if (!result.ok) return null;
  const value = result.stdout.trim();
  return /^[0-9a-f]{40}$/i.test(value) ? value : null;
}

export async function fileOrNull(filePath) {
  if (!filePath) return null;
  const resolved = path.resolve(filePath);
  try {
    const stat = fs.statSync(resolved);
    if (!stat.isFile()) return null;
    return { path: resolved, size: stat.size, sha256: sha256File(resolved) };
  } catch {
    return null;
  }
}

export function makeReportPath(out) {
  if (!out) return null;
  return assertOutputFile(out);
}

export function printJson(value) {
  process.stdout.write(`${JSON.stringify(value, null, 2)}\n`);
}
