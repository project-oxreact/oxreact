// SPDX-License-Identifier: MIT
// Verification of the raw capture sidecar emitted by collector version 2.
// The normalized trace must be bound by digest to the collector's raw output
// and the raw output must agree with the trace's process/module accounting.
// Data-only: no audited binary is executed.
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";

import { AuditInputError } from "./audit-parse.mjs";

const MAX_RAW_BYTES = 128 * 1024 * 1024;

function sha256File(filePath) {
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

function normalizePathForCompare(filePath, platform) {
  let value = String(filePath);
  if (platform === "windows") {
    value = value.replace(/\\/g, "/").toLowerCase();
    return path.posix.normalize(value);
  }
  try {
    value = fs.realpathSync(value);
  } catch {
    // Missing paths are compared as normalized absolute paths; the caller
    // still fails later when the file itself is inspected.
  }
  return path.posix.normalize(value);
}

function fail(message) {
  throw new AuditInputError(message, "raw-capture-invalid");
}

function verifyStraceContent(trace, text) {
  const lines = text.split(/\r?\n/).filter((line) => line.length > 0);
  if (lines.length === 0) fail("raw strace capture is empty");
  const pids = new Set();
  let rootExec = null;
  let rootExited = false;
  for (const [index, line] of lines.entries()) {
    const match = line.match(/^(\d+)\s+(.*)$/);
    if (!match) fail(`raw strace line ${index + 1} does not start with a pid`);
    const pid = Number(match[1]);
    pids.add(pid);
    const call = match[2];
    if (pid === trace.rootPid && call.startsWith("execve(")) {
      const target = call.match(/^execve\("((?:[^"\\]|\\.)*)"/)?.[1];
      if (target) rootExec = target.replace(/\\(["\\])/g, "$1");
    }
    if (pid === trace.rootPid && call.trim() === "+++ exited with 0 +++") rootExited = true;
  }
  for (const proc of trace.processes) {
    if (!pids.has(proc.pid)) fail(`raw strace capture has no events for traced process pid ${proc.pid}`);
  }
  if (!rootExec) fail("raw strace capture lacks the root execve event");
  const expectedExe = normalizePathForCompare(trace.processes.find((proc) => proc.pid === trace.rootPid).exe, "linux");
  if (normalizePathForCompare(rootExec, "linux") !== expectedExe) {
    fail(`raw strace root execve ${rootExec} does not match trace executable ${expectedExe}`);
  }
  if (!rootExited) fail("raw strace capture lacks a zero exit record for the root process");
  return {
    lines: lines.length,
    pids: pids.size,
    rootExe: expectedExe,
  };
}

function verifyDyldContent(trace, text) {
  const lines = text.split(/\r?\n/).filter((line) => line.length > 0);
  if (lines.length === 0) fail("raw dyld log is empty");
  const pids = new Set();
  const pathsByPid = new Map();
  for (const [index, line] of lines.entries()) {
    let match = line.match(/^dyld\[(\d+)\]:\s*(.*)$/);
    let pid;
    let rest;
    if (match) {
      pid = Number(match[1]);
      rest = match[2];
    } else if (/^dyld:\s*loaded:/i.test(line)) {
      fail(`raw dyld line ${index + 1} has no process id`);
    } else {
      continue;
    }
    if (!Number.isSafeInteger(pid) || pid <= 0) fail(`raw dyld line ${index + 1} has an invalid pid`);
    rest = rest.replace(/^loaded:\s*/i, "").replace(/^<[^>]*>\s*/, "").trim();
    if (!rest.startsWith("/")) continue;
    pids.add(pid);
    if (!pathsByPid.has(pid)) pathsByPid.set(pid, new Set());
    pathsByPid.get(pid).add(normalizePathForCompare(rest, "macos"));
  }
  const tracePids = new Set(trace.processes.map((proc) => proc.pid));
  for (const pid of pids) {
    if (!tracePids.has(pid)) fail(`raw dyld log reported pid ${pid} that is missing from the trace`);
  }
  for (const proc of trace.processes) {
    const paths = pathsByPid.get(proc.pid) ?? new Set();
    if (paths.size === 0) fail(`raw dyld log has no loaded images for traced process pid ${proc.pid}`);
    if (paths.size < proc.loaded.length) {
      fail(`raw dyld log has fewer images (${paths.size}) than trace process ${proc.pid} (${proc.loaded.length})`);
    }
  }
  return {
    lines: lines.length,
    pids: pids.size,
    dyldImages: [...pathsByPid.values()].reduce((sum, set) => sum + set.size, 0),
  };
}

function verifyWindowsCaptureContent(trace, text) {
  let capture;
  try {
    capture = JSON.parse(text);
  } catch (error) {
    fail(`raw Windows capture is not valid JSON: ${error.message}`);
  }
  if (!capture || typeof capture !== "object" || Array.isArray(capture)) fail("raw Windows capture is not an object");
  if (capture.error) fail(`raw Windows capture reports error: ${capture.error}`);
  if (capture.timedOut !== false) fail("raw Windows capture is marked timed out");
  if (capture.rootExitCode !== 0) fail(`raw Windows capture root exit code is ${capture.rootExitCode}`);
  if (capture.rootPid !== trace.rootPid) fail("raw Windows capture rootPid does not match trace rootPid");
  if (!Array.isArray(capture.processes) || capture.processes.length !== trace.processes.length) {
    fail("raw Windows capture process count does not match trace process count");
  }
  if (!capture.modules || typeof capture.modules !== "object" || Array.isArray(capture.modules)) {
    fail("raw Windows capture lacks a module map");
  }
  const rawProcesses = new Map(capture.processes.map((proc) => [proc?.pid, proc]));
  if (rawProcesses.size !== capture.processes.length) fail("raw Windows capture contains duplicate process pids");
  const tracePids = new Set(trace.processes.map((proc) => proc.pid));
  for (const proc of capture.processes) {
    if (!tracePids.has(proc?.pid)) fail("raw Windows capture process pids do not match trace pids");
  }
  for (const key of Object.keys(capture.modules)) {
    if (!tracePids.has(Number(key)) || !Object.hasOwn(capture.modules, key)) {
      fail(`raw Windows capture module map contains unknown pid ${key}`);
    }
  }
  let rawModuleEntries = 0;
  for (const proc of trace.processes) {
    const raw = rawProcesses.get(proc.pid);
    if (!raw) fail(`raw Windows capture is missing process ${proc.pid}`);
    if (raw.ppid !== proc.ppid) fail(`raw Windows capture parent of pid ${proc.pid} does not match trace`);
    if (normalizePathForCompare(raw.exe, "windows") !== normalizePathForCompare(proc.exe, "windows")) {
      fail(`raw Windows capture executable of pid ${proc.pid} does not match trace`);
    }
    if (proc.pid === trace.rootPid && raw.exitCode !== 0) {
      fail("raw Windows capture root exitCode is not zero");
    }
    const key = String(proc.pid);
    if (!Object.hasOwn(capture.modules, key) || !Array.isArray(capture.modules[key])) {
      fail(`raw Windows capture lacks the module list for pid ${proc.pid}`);
    }
    const rawModules = new Set(capture.modules[key].map((filePath) => normalizePathForCompare(filePath, "windows")));
    rawModuleEntries += capture.modules[key].length;
    const exeNormalized = normalizePathForCompare(proc.exe, "windows");
    rawModules.delete(exeNormalized);
    const traceModules = new Set(proc.loaded.map((entry) => normalizePathForCompare(entry.path, "windows")));
    if (rawModules.size !== traceModules.size) {
      fail(`raw Windows capture module count for pid ${proc.pid} (${rawModules.size}) does not match trace (${traceModules.size})`);
    }
    for (const modulePath of rawModules) {
      if (!traceModules.has(modulePath)) {
        fail(`raw Windows capture module for pid ${proc.pid} is missing from trace: ${modulePath}`);
      }
    }
  }
  return {
    processes: capture.processes.length,
    modules: rawModuleEntries,
    snapshots: Number.isSafeInteger(capture.snapshots) ? capture.snapshots : null,
  };
}

export function validateRawCaptureContent(trace, rawPath, format, text = null) {
  if (trace.platform === "windows" && format !== "windows-capture") {
    fail(`raw capture format ${format} does not match windows trace`);
  }
  if (trace.platform === "linux" && format !== "strace") fail(`raw capture format ${format} does not match linux trace`);
  if (trace.platform === "macos" && format !== "dyld-log") fail(`raw capture format ${format} does not match macos trace`);
  if (!text) {
    if (trace.platform === "windows" || trace.platform === "macos" || trace.platform === "linux") {
      text = fs.readFileSync(rawPath, "utf8");
    }
  }
  if (trace.platform === "linux") return verifyStraceContent(trace, text);
  if (trace.platform === "macos") return verifyDyldContent(trace, text);
  return verifyWindowsCaptureContent(trace, text);
}

export function verifyRawCapture(trace, tracePath) {
  const collector = trace.collector;
  if (!collector) throw new AuditInputError("runtime trace lacks collector provenance", "unverifiable-trace");
  if (collector.version !== "2" || !collector.rawCapture) {
    return {
      provided: false,
      verified: null,
      legacy: true,
      collectorVersion: collector.version ?? null,
      reason: "collector version 1 did not emit a hash-bound raw capture",
    };
  }
  const raw = collector.rawCapture;
  const traceDir = path.dirname(path.resolve(tracePath));
  const rawPath = path.resolve(traceDir, raw.file);
  if (path.dirname(rawPath) !== traceDir) {
    throw new AuditInputError("raw capture binding escapes the trace directory", "raw-capture-invalid");
  }
  let stat;
  try {
    stat = fs.statSync(rawPath);
  } catch (error) {
    throw new AuditInputError(
      `missing raw capture ${rawPath}: ${error.message}`,
      error?.code === "ENOENT" ? "missing-file" : "raw-capture-invalid",
    );
  }
  if (!stat.isFile()) throw new AuditInputError(`raw capture is not a regular file: ${rawPath}`, "raw-capture-invalid");
  if (stat.size !== raw.bytes) {
    throw new AuditInputError(
      `raw capture size ${stat.size} does not match trace binding ${raw.bytes}`,
      "raw-capture-invalid",
    );
  }
  if (stat.size > MAX_RAW_BYTES) throw new AuditInputError("raw capture is unreasonably large", "raw-capture-invalid");
  const digest = sha256File(rawPath);
  if (digest !== raw.sha256.toLowerCase()) {
    throw new AuditInputError(
      `raw capture digest ${digest} does not match trace binding ${raw.sha256}`,
      "raw-capture-invalid",
    );
  }
  const content = validateRawCaptureContent(trace, rawPath, raw.format);
  return {
    provided: true,
    verified: true,
    legacy: false,
    collectorVersion: collector.version,
    format: raw.format,
    file: raw.file,
    bytes: raw.bytes,
    sha256: raw.sha256.toLowerCase(),
    content,
  };
}

export function verifyLegacyRawSidecar(trace, rawPath, format) {
  if (!fs.existsSync(rawPath)) {
    return { provided: false, verified: null, legacy: true, consistent: null, reason: "raw sidecar not present" };
  }
  const stat = fs.statSync(rawPath);
  if (!stat.isFile()) throw new AuditInputError(`legacy raw sidecar is not a file: ${rawPath}`, "raw-capture-invalid");
  if (stat.size > MAX_RAW_BYTES) throw new AuditInputError("legacy raw sidecar is unreasonably large", "raw-capture-invalid");
  const content = validateRawCaptureContent(trace, rawPath, format);
  return {
    provided: true,
    verified: null,
    legacy: true,
    consistent: true,
    format,
    file: path.basename(rawPath),
    bytes: stat.size,
    sha256: sha256File(rawPath),
    content,
  };
}
