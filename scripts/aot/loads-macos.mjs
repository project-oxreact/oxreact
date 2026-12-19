// SPDX-License-Identifier: MIT
// Real macOS runtime load collector.
//
// Loaded images come from dyld's own DYLD_PRINT_LIBRARIES logging (propagated
// to helper processes through the inherited environment). The process tree is
// sampled with /bin/ps; every observed descendant is resolved to an executable
// and accounted for in the normalized trace, including short-lived helpers
// that dyld reports before a process sample sees them (those fail closed as
// unverifiable rather than being dropped). If a helper cannot be resolved or
// outlives the bounded run, the collector fails and writes no trace.
import { inspectSystemImage } from "./dyld-cache.mjs";
import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

import {
  canonicalExistingFile,
  finalizeTrace,
  sha256File,
  sleep,
  timeoutSeconds,
  writeTraceExclusive,
} from "./loads-common.mjs";

export function parseDyldLine(line) {
  const trimmed = String(line).replace(/\r$/, "").trim();
  if (!trimmed) return null;
  const indexed = trimmed.match(/^dyld\[(\d+)\]:\s*(.*)$/);
  if (indexed) {
    const pid = Number(indexed[1]);
    if (!Number.isSafeInteger(pid) || pid <= 0) return null;
    let rest = indexed[2].trim();
    rest = rest.replace(/^loaded:\s*/i, "");
    rest = rest.replace(/^<[^>]*>\s*/, "");
    if (!rest.startsWith("/")) return null;
    return { pid, path: rest };
  }
  const legacy = trimmed.match(/^dyld:\s*loaded:\s*(.*)$/i);
  if (legacy) {
    const rest = legacy[1].trim();
    if (!rest.startsWith("/")) return null;
    return { pid: null, path: rest };
  }
  return null;
}

export function parseDyldOutput(text, defaultPid = null) {
  const libraries = new Map();
  const add = (pid, filePath) => {
    if (!Number.isSafeInteger(pid) || pid <= 0) throw new Error("dyld output has no process id");
    if (!libraries.has(pid)) libraries.set(pid, new Set());
    libraries.get(pid).add(filePath);
  };
  for (const line of String(text).split(/\r?\n/)) {
    const parsed = parseDyldLine(line);
    if (!parsed) continue;
    const pid = parsed.pid ?? defaultPid;
    if (!pid) throw new Error("dyld library line has no process id (set defaultPid only for single-process logs)");
    add(pid, parsed.path);
  }
  return libraries;
}

export function buildMacTraceFromCapture(capture) {
  if (!capture || typeof capture !== "object") throw new Error("macOS capture is missing");
  if (!Number.isSafeInteger(capture.rootPid) || capture.rootPid <= 0) throw new Error("macOS capture lacks rootPid");
  if (!Number.isSafeInteger(capture.exitCode)) throw new Error("macOS capture lacks root exit code");
  if (capture.exitCode !== 0) throw new Error(`macOS capture root exited with code ${capture.exitCode}`);
  if (capture.timedOut) throw new Error("macOS capture timed out");
  if (!Array.isArray(capture.processes) || capture.processes.length === 0) throw new Error("macOS capture lacks processes");
  const libraryMap = new Map();
  const rawLibraries = capture.librariesByPid ?? {};
  for (const [key, paths] of Object.entries(rawLibraries)) {
    const pid = Number(key);
    if (!Number.isSafeInteger(pid) || pid <= 0) throw new Error(`invalid pid in dyld library map: ${key}`);
    if (!Array.isArray(paths)) throw new Error(`invalid dyld library list for pid ${key}`);
    libraryMap.set(pid, paths);
  }
  const knownPids = new Set(capture.processes.map((proc) => proc.pid));
  for (const pid of libraryMap.keys()) {
    if (!knownPids.has(pid)) {
      throw new Error(`dyld reported process ${pid} that process polling never observed (unverifiable helper capture)`);
    }
  }
  const cache = new Map();
  const describe = (filePath) => {
    const uuid = capture.uuids?.get(filePath);
    if (!uuid || fs.existsSync(filePath)) return { path: filePath, kind: "library" };
    if (!cache.has(filePath)) {
      const { sha256 } = inspectSystemImage(filePath, uuid);
      cache.set(filePath, { path: filePath, kind: "dyld-cache", uuid, sha256 });
    }
    return cache.get(filePath);
  };
  const processes = capture.processes.map((proc) => ({
    pid: proc.pid,
    ppid: proc.ppid,
    exe: proc.exe,
    state: "exited",
    exitCode: proc.pid === capture.rootPid ? capture.exitCode : (proc.exitCode ?? null),
    loadedComplete: true,
    loaded: (libraryMap.get(proc.pid) ?? []).map(describe),
  }));
  return finalizeTrace({
    platform: "macos",
    rootPid: capture.rootPid,
    processes,
    command: capture.command,
    exitCode: capture.exitCode,
    target: capture.target ?? null,
    capturedAt: capture.capturedAt ?? new Date().toISOString(),
    extraCollector: capture.extraCollector ?? {},
    rawCapture: capture.rawCapture ?? null,
    accounting: capture.accounting ?? null,
  });
}

function psSnapshot() {
  const result = spawnSync("/bin/ps", ["-axo", "pid=,ppid=,comm="], {
    encoding: "utf8",
    timeout: 10000,
    maxBuffer: 8 * 1024 * 1024,
    env: { ...process.env, LC_ALL: "C" },
  });
  if (result.error || result.status !== 0) {
    throw new Error(`macOS process snapshot failed: ${result.error?.message ?? result.stderr?.trim() ?? `status ${result.status}`}`);
  }
  const processes = new Map();
  for (const line of result.stdout.split(/\r?\n/)) {
    if (!line.trim()) continue;
    const match = line.match(/^\s*(\d+)\s+(\d+)\s+(.+)$/);
    if (!match) throw new Error(`unrecognized ps output line: ${line.slice(0, 120)}`);
    const pid = Number(match[1]);
    const ppid = Number(match[2]);
    processes.set(pid, { pid, ppid, comm: match[3].trim() });
  }
  return processes;
}

function resolveMacExecutable(pid, comm) {
  const candidates = [];
  if (comm && path.isAbsolute(comm)) candidates.push(comm);
  const lsof = fs.existsSync("/usr/sbin/lsof") ? "/usr/sbin/lsof" : "lsof";
  const result = spawnSync(lsof, ["-p", String(pid), "-Fn", "-a", "-d", "txt"], {
    encoding: "utf8",
    timeout: 5000,
    maxBuffer: 2 * 1024 * 1024,
  });
  if (!result.error && result.status === 0) {
    for (const line of result.stdout.split(/\r?\n/)) {
      if (line.startsWith("n") && line.length > 1) {
        const candidate = line.slice(1);
        if (path.isAbsolute(candidate)) candidates.push(candidate);
      }
    }
  }
  for (const candidate of candidates) {
    try {
      return canonicalExistingFile(candidate, `process ${pid} executable`);
    } catch {
      // Try the next candidate; fail closed when none exist.
    }
  }
  throw new Error(`cannot resolve executable for process ${pid} (ps comm=${JSON.stringify(comm ?? "")})`);
}

export async function collect(output, executable, args, options = {}) {
  if (process.platform !== "darwin") throw new Error("loads-macos.mjs is only supported on macOS");
  if (!output || !executable) throw new Error("usage on macOS: loads-macos.mjs OUT.json BINARY [ARGS...]");
  const exe = canonicalExistingFile(executable, "audited executable");
  const before = sha256File(exe, "audited executable");
  const outputPath = path.resolve(output);
  const rawPath = `${outputPath}.dyld.log`;
  fs.mkdirSync(path.dirname(outputPath), { recursive: true });
  for (const file of [outputPath, rawPath]) if (fs.existsSync(file)) throw new Error(`refusing to overwrite ${file}`);
  const limit = timeoutSeconds(options.timeoutSeconds ?? 90);
  const command = [exe, ...args];
  const librariesByPid = new Map();
  const uuids = new Map();
  const unknownDyldPids = new Set();
  const processInfo = new Map();
  const rawDyldLines = [];
  let snapshots = 0;
  let stderrBuffer = "";

  const recordDyld = (line) => {
    const parsed = parseDyldLine(line);
    if (!parsed) return;
    rawDyldLines.push(String(line).replace(/\r$/, ""));
    const uuid = line.match(/<([a-fA-F0-9-]+)>/)?.[1];
    if (uuid) {
      const previous = uuids.get(parsed.path);
      if (previous && uuid !== previous) throw new Error("conflicting dyld UUIDs for " + parsed.path);
      uuids.set(parsed.path, uuid);
    }
    const pid = parsed.pid ?? null;
    if (pid === null) throw new Error("dyld library output has no process id");
    if (!librariesByPid.has(pid)) librariesByPid.set(pid, new Set());
    librariesByPid.get(pid).add(parsed.path);
    if (!processInfo.has(pid) && pid !== null) unknownDyldPids.add(pid);
  };

  const child = spawn(exe, args, {
    detached: true,
    stdio: ["ignore", "pipe", "pipe"],
    env: { ...process.env, DYLD_PRINT_LIBRARIES: "1" },
  });
  let spawnError = null;
  let exitInfo = null;
  let closedInfo = null;
  child.on("error", (error) => { spawnError = error; });
  child.on("exit", (code, signal) => { exitInfo = { code, signal }; });
  const closed = new Promise((resolve) => {
    child.on("close", (code, signal) => {
      closedInfo = { code, signal };
      resolve(closedInfo);
    });
  });
  child.stdout.on("data", (chunk) => { process.stdout.write(chunk); });
  child.stderr.on("data", (chunk) => {

    stderrBuffer += chunk.toString("utf8");
    const lines = stderrBuffer.split(/\r?\n/);
    stderrBuffer = lines.pop() ?? "";
    for (const line of lines) {
      if (parseDyldLine(line)) recordDyld(line);
      else process.stderr.write(line + "\n");
    }
  });

  processInfo.set(child.pid, {
    pid: child.pid,
    ppid: 0,
    exe,
    alive: true,
    exitCode: null,
  });

  const reconcile = (snapshot) => {
    let changed = true;
    while (changed) {
      changed = false;
      const knownPids = new Set(processInfo.keys());
      for (const entry of snapshot.values()) {
        if (processInfo.has(entry.pid)) continue;
        if (!knownPids.has(entry.ppid)) continue;
        const parent = processInfo.get(entry.ppid);
        if (!parent) throw new Error(`process ${entry.pid} names unknown parent ${entry.ppid}`);
        const helperExe = resolveMacExecutable(entry.pid, entry.comm);
        processInfo.set(entry.pid, {
          pid: entry.pid,
          ppid: entry.ppid,
          exe: helperExe,
          alive: true,
          exitCode: null,
        });
        unknownDyldPids.delete(entry.pid);
        changed = true;
      }
    }
    for (const proc of processInfo.values()) {
      if (proc.pid === child.pid) continue;
      proc.alive = snapshot.has(proc.pid);
    }
  };

  let timedOut = false;
  const started = Date.now();
  const deadline = started + limit * 1000;
  const killGroup = () => {
    try { process.kill(-child.pid, "SIGKILL"); } catch { try { child.kill("SIGKILL"); } catch {} }
  };
  try {
    while (!exitInfo && !spawnError) {
      const snapshot = psSnapshot();
      snapshots += 1;
      reconcile(snapshot);
      if (Date.now() >= deadline) {
        timedOut = true;
        break;
      }
      await sleep(5);
    }
    if (spawnError) throw spawnError;
    if (timedOut) throw new Error(`audit run timed out after ${limit}s (kill disabled or slow shutdown)`);
    // After the main process exits, keep sampling until observed helpers are
    // gone and two consecutive snapshots are stable. This catches late fork
    // children and prevents claiming completeness while helpers run.
    let stable = 0;
    while (stable < 2) {
      if (Date.now() >= deadline) {
        timedOut = true;
        break;
      }
      const snapshot = psSnapshot();
      snapshots += 1;
      reconcile(snapshot);
      const aliveHelpers = [...processInfo.values()].filter((proc) => proc.pid !== child.pid && proc.alive);
      if (aliveHelpers.length === 0 && !snapshot.has(child.pid)) stable += 1;
      else stable = 0;
      await sleep(5);
    }
    if (timedOut) throw new Error(`audit run timed out after ${limit}s while helper processes were still alive`);
    await Promise.race([closed, sleep(1000)]);
  } catch (error) {
    // On any failure or timeout, stop the whole process group so no helper is
    // left running behind the collector.
    if (!closedInfo) killGroup();
    throw error;
  }
  if (stderrBuffer.length > 0) {
    for (const line of stderrBuffer.split(/\r?\n/)) recordDyld(line);
    stderrBuffer = "";
  }
  if (!exitInfo || exitInfo.signal || exitInfo.code !== 0) {
    const detail = exitInfo?.signal ? `signal ${exitInfo.signal}` : `code ${exitInfo?.code ?? "unknown"}`;
    throw new Error(`audit run failed: root process exited with ${detail}`);
  }
  if (unknownDyldPids.size > 0) {
    throw new Error(`dyld reported process ids that process polling never observed: ${[...unknownDyldPids].sort().join(", ")}`);
  }
  if (before !== sha256File(exe, "audited executable")) throw new Error("audited executable changed while running");
  const processes = [...processInfo.values()]
    .map((proc) => ({
      pid: proc.pid,
      ppid: proc.ppid,
      exe: proc.exe,
      exitCode: proc.pid === child.pid ? exitInfo.code : null,
    }));
  fs.writeFileSync(rawPath, rawDyldLines.length > 0 ? `${rawDyldLines.join("\n")}\n` : "", { flag: "wx" });
  const rawCapture = {
    format: "dyld-log",
    file: path.basename(rawPath),
    sha256: sha256File(rawPath, "dyld capture"),
    bytes: fs.statSync(rawPath).size,
  };
  const trace = buildMacTraceFromCapture({
    rootPid: child.pid,
    processes,
    uuids,
    librariesByPid: Object.fromEntries([...librariesByPid.entries()].map(([pid, paths]) => [String(pid), [...paths].sort()])),
    command,
    exitCode: exitInfo.code,
    target: options.target ?? process.env.OXREACT_AUDIT_TARGET ?? null,
    extraCollector: { dyldTracing: "DYLD_PRINT_LIBRARIES=1", pollIntervalMs: 5 },
    rawCapture,
    accounting: {
      pollIntervalMs: 5,
      snapshots,
      dyldLines: rawDyldLines.length,
      dyldPids: librariesByPid.size,
      stableSnapshots: 2,
      processDiscovery: "ps+lsof",
    },
  });
  writeTraceExclusive(outputPath, trace);
  return trace;
}

const isDirectRun =
  process.argv[1] &&
  import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href;

if (isDirectRun) {
  try {
    await collect(process.argv[2], process.argv[3], process.argv.slice(4));
  } catch (error) {
    console.error(`loads-macos: ${error.message}`);
    process.exitCode = 1;
  }
}
