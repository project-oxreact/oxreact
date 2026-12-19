// SPDX-License-Identifier: MIT
// Shared, fail-closed helpers for the platform runtime load collectors
// (loads-linux.mjs, loads-macos.mjs, loads-windows.mjs). A collector records
// every observed process (main and helpers), every file-backed loaded module,
// file digests, and provenance describing how the trace was captured. Missing
// files, incomplete process trees and malformed captures throw; no collector
// ever fabricates or patches a trace after capture.

import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";

export const TRACE_SCHEMA = "oxreact-audit-trace/1";
export const COLLECTOR_VERSION = "2";
export const RAW_CAPTURE_FORMATS = Object.freeze({
  linux: "strace",
  macos: "dyld-log",
  windows: "windows-capture",
});

export const TRACE_COLLECTORS = Object.freeze({
  linux: Object.freeze({
    name: "loads-linux",
    mechanism: "strace",
    helperAccounting: "strace-follow-forks",
  }),
  macos: Object.freeze({
    name: "loads-macos",
    mechanism: "dyld-print-libraries+ps-process-poll",
    helperAccounting: "process-tree-poll",
  }),
  windows: Object.freeze({
    name: "loads-windows",
    mechanism: "powershell-cim-module-poll",
    helperAccounting: "process-tree-poll",
  }),
});

export const HOST_ARCHES = Object.freeze(["x86_64", "aarch64", "x86", "arm", "riscv64", "powerpc64", "s390x", "loongarch64"]);

export function rustArchName(arch = process.arch) {
  const map = new Map([
    ["x64", "x86_64"],
    ["arm64", "aarch64"],
    ["ia32", "x86"],
    ["arm", "arm"],
    ["riscv64", "riscv64"],
    ["ppc64", "powerpc64"],
    ["s390x", "s390x"],
    ["loong64", "loongarch64"],
  ]);
  const value = map.get(String(arch).toLowerCase());
  if (!value) throw new Error(`unsupported host architecture: ${arch}`);
  return value;
}

export function timeoutSeconds(defaultSeconds = 90) {
  const raw = process.env.OXREACT_AUDIT_TIMEOUT;
  if (raw === undefined || raw === "") {
    if (!Number.isFinite(defaultSeconds) || defaultSeconds < 1 || defaultSeconds > 3600) {
      throw new Error("invalid default collector timeout");
    }
    return defaultSeconds;
  }
  const parsed = Number(raw);
  if (!Number.isFinite(parsed) || parsed < 1 || parsed > 3600) {
    throw new Error(`OXREACT_AUDIT_TIMEOUT must be a number of seconds between 1 and 3600 (got ${raw})`);
  }
  return parsed;
}

export function sha256File(filePath, label = "file") {
  let stat;
  try {
    stat = fs.statSync(filePath);
  } catch (error) {
    throw new Error(`missing or unreadable ${label} ${filePath}: ${error.message}`);
  }
  if (!stat.isFile()) throw new Error(`${label} is not a regular file: ${filePath}`);
  const hash = crypto.createHash("sha256");
  const fd = fs.openSync(filePath, "r");
  try {
    const buffer = Buffer.allocUnsafe(1024 * 1024);
    while (true) {
      const read = fs.readSync(fd, buffer, 0, buffer.length, null);
      if (read === 0) break;
      hash.update(buffer.subarray(0, read));
    }
  } finally {
    fs.closeSync(fd);
  }
  return hash.digest("hex");
}

export function canonicalExistingFile(filePath, label = "file") {
  if (typeof filePath !== "string" || !filePath.trim()) throw new Error(`missing ${label} path`);
  const resolved = path.resolve(filePath);
  let real;
  try {
    real = fs.realpathSync(resolved);
  } catch (error) {
    throw new Error(`${label} does not exist: ${filePath} (${error.message})`);
  }
  const stat = fs.statSync(real);
  if (!stat.isFile()) throw new Error(`${label} is not a regular file: ${filePath}`);
  return real;
}

export function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

export function resolveExecutable(candidate, label = "executable") {
  if (typeof candidate !== "string" || !candidate.trim()) throw new Error(`missing ${label}`);
  const resolved = canonicalExistingFile(candidate, label);
  try {
    fs.accessSync(resolved, fs.constants.X_OK);
  } catch {
    throw new Error(`${label} is not executable: ${resolved}`);
  }
  return resolved;
}

export function assertProcessTree(processes, rootPid) {
  if (!Array.isArray(processes) || processes.length === 0) throw new Error("process tree is empty");
  const byPid = new Map();
  for (const proc of processes) {
    if (!proc || !Number.isSafeInteger(proc.pid) || proc.pid <= 0) {
      throw new Error("process tree contains a process without a valid pid");
    }
    if (byPid.has(proc.pid)) throw new Error(`process tree contains duplicate pid ${proc.pid}`);
    if (!Number.isSafeInteger(proc.ppid) || proc.ppid < 0) {
      throw new Error(`process ${proc.pid} has an invalid ppid`);
    }
    if (proc.pid !== rootPid && proc.ppid === proc.pid) {
      throw new Error(`process ${proc.pid} is its own parent`);
    }
    byPid.set(proc.pid, proc);
  }
  if (!byPid.has(rootPid)) throw new Error(`process tree is missing root pid ${rootPid}`);
  const children = new Map();
  for (const proc of processes) {
    if (proc.pid === rootPid) continue;
    if (!byPid.has(proc.ppid)) {
      throw new Error(`process ${proc.pid} names missing parent ppid ${proc.ppid} (incomplete process tree)`);
    }
    if (!children.has(proc.ppid)) children.set(proc.ppid, []);
    children.get(proc.ppid).push(proc.pid);
  }
  const reachable = new Set();
  const queue = [rootPid];
  while (queue.length > 0) {
    const pid = queue.shift();
    if (reachable.has(pid)) throw new Error(`process tree contains a cycle at pid ${pid}`);
    reachable.add(pid);
    for (const child of children.get(pid) ?? []) queue.push(child);
  }
  if (reachable.size !== processes.length) {
    const orphan = processes.find((proc) => !reachable.has(proc.pid));
    throw new Error(`process tree is not connected to root pid ${rootPid} (unreachable pid ${orphan.pid})`);
  }
}

function samePath(a, b) {
  const ca = path.resolve(a);
  const cb = path.resolve(b);
  if (process.platform === "win32") return ca.toLowerCase() === cb.toLowerCase();
  return ca === cb;
}

export function formatProcessForTrace(proc) {
  if (!proc || !Number.isSafeInteger(proc.pid) || proc.pid <= 0) throw new Error("process lacks a valid pid");
  if (!Number.isSafeInteger(proc.ppid) || proc.ppid < 0) throw new Error(`process ${proc.pid} lacks a valid ppid`);
  if (typeof proc.exe !== "string" || !proc.exe.trim()) throw new Error(`process ${proc.pid} lacks an executable path`);
  if (proc.state !== "exited") throw new Error(`process ${proc.pid} is not in a final exited state`);
  if (!Object.hasOwn(proc, "exitCode")) throw new Error(`process ${proc.pid} lacks an exitCode field`);
  if (proc.exitCode !== null && !Number.isSafeInteger(proc.exitCode)) {
    throw new Error(`process ${proc.pid} has an invalid exitCode`);
  }
  if (!Array.isArray(proc.loaded)) throw new Error(`process ${proc.pid} lacks a loaded module list`);
  const exe = canonicalExistingFile(proc.exe, `process ${proc.pid} executable`);
  const exeDigest = sha256File(exe, `process ${proc.pid} executable`);
  const seen = new Map();
  for (const entry of proc.loaded) {
    if (!entry || typeof entry.path !== "string" || !entry.path.trim()) {
      throw new Error(`process ${proc.pid} contains a loaded entry without a path`);
    }
    if (entry.kind === "dyld-cache") {
      if (!entry.uuid || !/^[0-9a-f]{64}$/.test(entry.sha256)) throw new Error("incomplete shared-cache evidence");
      seen.set(entry.path, entry);
      continue;
    }
    if (entry.kind !== undefined && !["library", "executable", "module", "data"].includes(entry.kind)) {
      throw new Error(`process ${proc.pid} loaded entry ${entry.path} has unsupported kind ${String(entry.kind)}`);
    }
    const kind = entry.kind ?? "library";
    if (kind === "data") {
      const resolved = path.resolve(entry.path);
      const stat = fs.statSync(resolved);
      if (!stat.isFile()) throw new Error(`loaded data path is not a regular file: ${entry.path}`);
      if (!seen.has(resolved)) {
        seen.set(resolved, { path: resolved, kind: "data", sha256: entry.sha256 ?? null });
      }
      continue;
    }
    const resolved = canonicalExistingFile(entry.path, `loaded module ${entry.path}`);
    if (samePath(resolved, exe)) continue;
    const digest = sha256File(resolved, `loaded module ${resolved}`);
    if (entry.sha256 && String(entry.sha256).toLowerCase() !== digest) {
      throw new Error(`loaded module digest changed while capturing: ${resolved}`);
    }
    if (!seen.has(resolved)) seen.set(resolved, { path: resolved, kind: kind === "library" ? "library" : kind, sha256: digest });
  }
  const loaded = [...seen.values()].sort((a, b) => a.path.localeCompare(b.path));
  return {
    pid: proc.pid,
    ppid: proc.ppid,
    exe,
    sha256: exeDigest,
    state: "exited",
    exitCode: proc.exitCode,
    loadedComplete: true,
    loaded,
  };
}

export function validateRawCapture(rawCapture, platform) {
  const expectedFormat = RAW_CAPTURE_FORMATS[platform];
  if (!expectedFormat) throw new Error(`unsupported collector platform for raw capture: ${platform}`);
  if (!rawCapture || typeof rawCapture !== "object" || Array.isArray(rawCapture)) {
    throw new Error("collector raw capture binding is missing");
  }
  if (rawCapture.format !== expectedFormat) {
    throw new Error(`raw capture format must be ${expectedFormat} for ${platform}`);
  }
  if (
    typeof rawCapture.file !== "string" || !rawCapture.file ||
    rawCapture.file === "." || rawCapture.file === ".." ||
    /[\\/\0]/.test(rawCapture.file)
  ) {
    throw new Error("raw capture file must be a plain file name in the trace directory");
  }
  if (typeof rawCapture.sha256 !== "string" || !/^[0-9a-f]{64}$/i.test(rawCapture.sha256)) {
    throw new Error("raw capture binding lacks a SHA-256 digest");
  }
  if (!Number.isSafeInteger(rawCapture.bytes) || rawCapture.bytes <= 0) {
    throw new Error("raw capture binding lacks a positive byte count");
  }
  return {
    format: rawCapture.format,
    file: rawCapture.file,
    sha256: rawCapture.sha256.toLowerCase(),
    bytes: rawCapture.bytes,
  };
}

function validateAccounting(accounting, counts) {
  if (!accounting || typeof accounting !== "object" || Array.isArray(accounting)) {
    throw new Error("collector accounting is missing");
  }
  for (const key of ["processes", "helpers", "modules"]) {
    if (accounting[key] === undefined) continue;
    if (!Number.isSafeInteger(accounting[key]) || accounting[key] < 0) {
      throw new Error(`collector accounting.${key} must be a non-negative integer`);
    }
    if (accounting[key] !== counts[key]) {
      throw new Error(`collector accounting.${key}=${accounting[key]} does not match trace ${key}=${counts[key]}`);
    }
  }
  for (const [key, value] of Object.entries(accounting)) {
    if (value !== null && !["string", "number", "boolean"].includes(typeof value)) {
      throw new Error(`collector accounting.${key} must be a scalar`);
    }
  }
  return { ...accounting, ...counts };
}

export function finalizeTrace({
  platform,
  rootPid,
  processes,
  command,
  exitCode,
  target = null,
  capturedAt = new Date().toISOString(),
  extraCollector = {},
  rawCapture = null,
  accounting = null,
}) {
  const info = TRACE_COLLECTORS[platform];
  if (!info) throw new Error(`unsupported collector platform: ${platform}`);
  // argv[0] identifies the file. A subsequent empty string is a real
  // argument and dropping it would change the invocation under audit.
  if (!Array.isArray(command) || !command[0] || command.some((item) => typeof item !== "string" || item.includes("\0"))) {
    throw new Error("collector command must start with an executable and contain only NUL-free strings");
  }
  if (!Number.isSafeInteger(exitCode)) throw new Error("collector exitCode must be an integer");
  if (target !== null && (typeof target !== "string" || !target.trim())) throw new Error("trace target must be null or a string");
  assertProcessTree(processes, rootPid);
  const root = processes.find((proc) => proc.pid === rootPid);
  if (!root) throw new Error("root process is missing");
  if (root.state !== "exited") throw new Error("root process did not exit");
  if (root.exitCode !== null && root.exitCode !== undefined && root.exitCode !== exitCode) {
    throw new Error("root process exit code does not match collector exit code");
  }
  const normalizedProcesses = processes.map((proc) => formatProcessForTrace({ ...proc, exitCode: proc.exitCode ?? null }));
  const rootIndex = normalizedProcesses.findIndex((proc) => proc.pid === rootPid);
  const ordered = [normalizedProcesses[rootIndex], ...normalizedProcesses.filter((proc) => proc.pid !== rootPid)];
  const counts = {
    processes: ordered.length,
    helpers: ordered.length - 1,
    modules: ordered.reduce((sum, proc) => sum + proc.loaded.length, 0),
  };
  const version = rawCapture ? COLLECTOR_VERSION : "1";
  let normalizedRawCapture = null;
  let normalizedAccounting = null;
  if (rawCapture) {
    normalizedRawCapture = validateRawCapture(rawCapture, platform);
    normalizedAccounting = validateAccounting(accounting, counts);
  } else if (accounting) {
    normalizedAccounting = validateAccounting(accounting, counts);
  }
  return {
    schema: TRACE_SCHEMA,
    complete: true,
    platform,
    target,
    rootPid,
    collector: {
      name: info.name,
      version,
      mechanism: info.mechanism,
      helperAccounting: info.helperAccounting,
      hostPlatform: platform,
      hostArch: rustArchName(),
      capturedAt,
      command,
      exitCode,
      timedOut: false,
      ...(normalizedAccounting ? { accounting: normalizedAccounting } : {}),
      ...(normalizedRawCapture ? { rawCapture: normalizedRawCapture } : {}),
      ...extraCollector,
    },
    processes: ordered,
  };
}

export function writeTraceExclusive(output, trace) {
  if (typeof output !== "string" || !output.trim()) throw new Error("missing trace output path");
  const resolved = path.resolve(output);
  fs.mkdirSync(path.dirname(resolved), { recursive: true });
  if (fs.existsSync(resolved)) throw new Error(`refusing to overwrite ${resolved}`);
  fs.writeFileSync(resolved, `${JSON.stringify(trace, null, 2)}\n`, { flag: "wx" });
  return resolved;
}

export function readJsonOutput(filePath) {
  try {
    return JSON.parse(fs.readFileSync(filePath, "utf8"));
  } catch (error) {
    throw new Error(`cannot read collector capture ${filePath}: ${error.message}`);
  }
}
