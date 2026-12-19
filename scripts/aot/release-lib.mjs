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

export const UPDATE_SIGNING_CONTEXT = "oxreact-updater-v1";
export const ML_DSA_65_PUBLIC_KEY_PREFIX = "ml-dsa-65:";
export const ML_DSA_65_SIGNATURE_PREFIX = "ml-dsa-65:";
export const ML_DSA_65_SEED_PREFIX = "ml-dsa-65-seed:";
export const ML_DSA_65_PUBLIC_KEY_LEN = 1952;
export const ML_DSA_65_SIGNATURE_LEN = 3309;
// Standard SubjectPublicKeyInfo prefix for FIPS 204 ML-DSA-65 public keys.
// Node exports the raw 1952-byte key after this 22-byte DER header.
const ML_DSA_65_SPKI_PREFIX = Buffer.from("308207b2300b0609608648016503040312038207a100", "hex");

export const REQUIRED_SIGNING_CASES = Object.freeze([
  "signing:ephemeral-signed-release",
  "signing:tamper-artifact-rejected",
  "signing:tamper-manifest-rejected",
  "signing:tamper-signature-rejected",
  "signing:wrong-key-rejected",
  "signing:wrong-app-rejected",
  "signing:wrong-version-rejected",
  "signing:wrong-target-rejected",
  "signing:signed-install-update-rollback",
  "signing:ephemeral-key-removed",
]);

function decodePrefixedBase64(value, prefix, label, expectedLength) {
  if (typeof value !== "string") throw new Error(`${label} is not a string`);
  const trimmed = value.trim();
  if (!trimmed.startsWith(prefix)) throw new Error(`${label} must start with ${JSON.stringify(prefix)}`);
  const raw = Buffer.from(trimmed.slice(prefix.length), "base64");
  if (raw.length !== expectedLength) {
    throw new Error(`${label} must decode to ${expectedLength} bytes, got ${raw.length}`);
  }
  // Reject non-canonical base64 by re-encoding.
  if (raw.toString("base64") !== trimmed.slice(prefix.length).replace(/\s+/g, "")) {
    throw new Error(`${label} is not canonical base64`);
  }
  return raw;
}

export function parseMlDsa65PublicKey(encoded) {
  const raw = decodePrefixedBase64(encoded, ML_DSA_65_PUBLIC_KEY_PREFIX, "ML-DSA-65 public key", ML_DSA_65_PUBLIC_KEY_LEN);
  let key;
  try {
    key = crypto.createPublicKey({
      key: Buffer.concat([ML_DSA_65_SPKI_PREFIX, raw]),
      format: "der",
      type: "spki",
    });
  } catch (error) {
    throw new Error(`invalid ML-DSA-65 public key: ${error.message}`);
  }
  return { raw, key, encoded: `${ML_DSA_65_PUBLIC_KEY_PREFIX}${raw.toString("base64")}` };
}

export function parseMlDsa65Signature(encoded) {
  const raw = decodePrefixedBase64(encoded, ML_DSA_65_SIGNATURE_PREFIX, "ML-DSA-65 signature", ML_DSA_65_SIGNATURE_LEN);
  return { raw, encoded: `${ML_DSA_65_SIGNATURE_PREFIX}${raw.toString("base64")}` };
}

export function canonicalUpdatePayload({ app, target, version, size, sha256 }) {
  if (typeof app !== "string" || app.length === 0) throw new Error("signed update app must be non-empty");
  if (typeof target !== "string" || !/^(?:linux|darwin|windows)-(?:x86_64|aarch64|x86)$/.test(target)) {
    throw new Error(`signed update target is invalid: ${JSON.stringify(target)}`);
  }
  if (typeof version !== "string" || !/^\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?$/.test(version)) {
    throw new Error(`signed update version is not SemVer: ${JSON.stringify(version)}`);
  }
  if (!Number.isInteger(size) || size < 0) throw new Error(`signed update size is invalid: ${JSON.stringify(size)}`);
  if (typeof sha256 !== "string" || !/^[0-9a-f]{64}$/.test(sha256)) {
    throw new Error(`signed update sha256 is invalid: ${JSON.stringify(sha256)}`);
  }
  return Buffer.from(
    `${UPDATE_SIGNING_CONTEXT}\napp=${app}\ntarget=${target}\nversion=${version}\nsize=${size}\nsha256=${sha256}\n`,
    "utf8",
  );
}

/** Verify an ML-DSA-65 signature over the oxreact-updater-v1 canonical payload. */
export function verifyMlDsa65Payload({ publicKey, payload, signature }) {
  const parsedKey = typeof publicKey === "string" ? parseMlDsa65PublicKey(publicKey) : publicKey;
  const parsedSignature = typeof signature === "string" ? parseMlDsa65Signature(signature) : signature;
  const message = Buffer.isBuffer(payload) ? payload : canonicalUpdatePayload(payload);
  let ok = false;
  try {
    ok = crypto.verify(
      null,
      message,
      { key: parsedKey.key, context: Buffer.from(UPDATE_SIGNING_CONTEXT, "utf8") },
      parsedSignature.raw,
    );
  } catch (error) {
    throw new Error(`ML-DSA-65 signature verification could not run: ${error.message}`);
  }
  return ok;
}

/**
 * Verify a signed update fragment/manifest entry and the artifact bytes it
 * covers. Throws on any signature, size, digest, identity or URL mismatch.
 */
export function verifySignedArtifact({
  publicKey,
  artifactFile,
  artifactBytes = null,
  app,
  version,
  target,
  sha256,
  size,
  signature,
  url = null,
}) {
  const bytes = artifactBytes ?? fs.readFileSync(resolveExistingFile(artifactFile, "signed artifact"));
  const actualSize = bytes.length;
  const actualSha = sha256Buffer(bytes);
  if (!Number.isInteger(size) || size !== actualSize) {
    throw new Error(`signed artifact size mismatch: expected ${JSON.stringify(size)}, actual ${actualSize}`);
  }
  if (typeof sha256 !== "string" || sha256 !== actualSha) {
    throw new Error(`signed artifact sha256 mismatch: expected ${JSON.stringify(sha256)}, actual ${actualSha}`);
  }
  if (url !== null) {
    let parsed;
    try {
      parsed = new URL(url);
    } catch {
      throw new Error(`signed update URL is invalid: ${JSON.stringify(url)}`);
    }
    if (parsed.protocol !== "https:") throw new Error(`signed update URL must use https: ${url}`);
    if (!parsed.hostname) throw new Error(`signed update URL has no host: ${url}`);
    if (parsed.username || parsed.password) throw new Error(`signed update URL must not embed credentials: ${url}`);
  }
  const parsedKey = typeof publicKey === "string" ? parseMlDsa65PublicKey(publicKey) : publicKey;
  const payload = canonicalUpdatePayload({ app, target, version, size: actualSize, sha256: actualSha });
  if (!verifyMlDsa65Payload({ publicKey: parsedKey, payload, signature })) {
    throw new Error("ML-DSA-65 signature does not match the signed artifact payload");
  }
  return { size: actualSize, sha256: actualSha, payload };
}

/** Verify a signed fragment object (`oxreact update sign` output). */
export function verifySignedFragment({ publicKey, fragment, artifactFile, artifactBytes = null, app, version, target }) {
  if (!fragment || typeof fragment !== "object" || Array.isArray(fragment)) {
    throw new Error("signed fragment is not a JSON object");
  }
  if (fragment.app !== app) throw new Error(`signed fragment app mismatch: ${JSON.stringify(fragment.app)}, expected ${JSON.stringify(app)}`);
  if (fragment.version !== version) throw new Error(`signed fragment version mismatch: ${JSON.stringify(fragment.version)}, expected ${JSON.stringify(version)}`);
  if (fragment.target !== target) throw new Error(`signed fragment target mismatch: ${JSON.stringify(fragment.target)}, expected ${JSON.stringify(target)}`);
  return verifySignedArtifact({
    publicKey,
    artifactFile,
    artifactBytes,
    app,
    version,
    target,
    sha256: fragment.sha256,
    size: fragment.size,
    signature: fragment.signature,
  });
}

/** Verify a `latest.json` manifest entry and the artifact it signs. */
export function verifySignedManifest({
  publicKey,
  manifest,
  artifactFile,
  artifactBytes = null,
  app,
  version,
  target,
  expectedUrl = null,
}) {
  if (!manifest || typeof manifest !== "object" || Array.isArray(manifest)) {
    throw new Error("signed update manifest is not a JSON object");
  }
  if (manifest.version !== version) {
    throw new Error(`signed update manifest version mismatch: ${JSON.stringify(manifest.version)}, expected ${JSON.stringify(version)}`);
  }
  const platforms = manifest.platforms;
  if (!platforms || typeof platforms !== "object" || Array.isArray(platforms)) {
    throw new Error("signed update manifest has no platforms object");
  }
  const entry = platforms[target];
  if (!entry || typeof entry !== "object" || Array.isArray(entry)) {
    throw new Error(`signed update manifest has no entry for target ${JSON.stringify(target)}`);
  }
  if (expectedUrl !== null && entry.url !== expectedUrl) {
    throw new Error(`signed update manifest URL mismatch: ${JSON.stringify(entry.url)}, expected ${JSON.stringify(expectedUrl)}`);
  }
  return {
    ...verifySignedArtifact({
      publicKey,
      artifactFile,
      artifactBytes,
      app,
      version,
      target,
      sha256: entry.sha256,
      size: entry.size,
      signature: entry.signature,
      url: entry.url,
    }),
    url: entry.url,
  };
}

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
  if (platform === "darwin") return "macos";
  if (platform === "win32") return "windows";
  return platform;
}

export function expectedExecutableFormat(platform = process.platform) {
  return { linux: "elf", darwin: "macho", win32: "pe" }[platform] ?? platform;
}

export function hostTargetString() {
  const os = process.platform === "darwin" ? "darwin" : process.platform === "win32" ? "windows" : process.platform;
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
 * Digest a file or a macOS `.app` bundle directory. Bundle digests cover every
 * contained regular file path, byte size and SHA-256 in sorted order.
 */
export function artifactDigest(fileOrDirPath, label = "artifact") {
  const resolved = path.resolve(fileOrDirPath);
  if (!fs.existsSync(resolved)) throw new Error(`${label} not found: ${resolved}`);
  const stat = fs.statSync(resolved);
  if (stat.isFile()) {
    return { path: resolved, kind: "file", size: stat.size, sha256: sha256File(resolved), entries: 1 };
  }
  if (!stat.isDirectory()) throw new Error(`${label} is not a regular file or bundle directory: ${resolved}`);
  const files = [];
  let total = 0;
  const visit = (dir) => {
    for (const name of fs.readdirSync(dir).sort()) {
      const full = path.join(dir, name);
      const entry = fs.lstatSync(full);
      const relative = path.relative(resolved, full).split(path.sep).join("/");
      if (entry.isDirectory()) {
        visit(full);
      } else if (entry.isFile()) {
        const size = entry.size;
        total += size;
        files.push({ path: relative, size, sha256: sha256File(full) });
      } else {
        throw new Error(`${label} contains unsupported entry: ${relative}`);
      }
    }
  };
  visit(resolved);
  if (files.length === 0) throw new Error(`${label} bundle directory is empty: ${resolved}`);
  return {
    path: resolved,
    kind: "bundle",
    size: total,
    sha256: sha256Text(JSON.stringify(files)),
    entries: files.length,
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
