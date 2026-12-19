// SPDX-License-Identifier: MIT
// Run a trusted local Linux test build under strace. This collector covers the
// main process, its threads and any helper processes. Child processes are
// accounted explicitly in the trace; nothing is silently ignored. The default
// parseLoads policy still rejects unexpected helpers for callers that only
// accept a single process; the collector uses capture mode so the auditor can
// inspect every helper executable and loaded library.
import { execFileSync, spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";

import {
  finalizeTrace,
  sha256File,
  timeoutSeconds,
  writeTraceExclusive,
} from "./loads-common.mjs";

function digest(file) {
  return sha256File(file, "trace file");
}

function calls(text) {
  const pending = new Map();
  const result = [];
  for (const line of String(text).trim().split(/\r?\n/)) {
    if (!line.trim()) continue;
    const match = line.match(/^(\d+)\s+(.+)$/);
    if (!match) throw new Error("unrecognized trace record");
    const pid = Number(match[1]);
    let call = match[2];
    if (call.startsWith("--- ")) continue;
    if (call.endsWith("<unfinished ...>")) {
      if (pending.has(pid)) throw new Error("overlapping unfinished calls");
      pending.set(pid, call.slice(0, -"<unfinished ...>".length).trimEnd());
      continue;
    }
    if (call.startsWith("<... ")) {
      const resumed = call.match(/^<\.\.\. (\w+) resumed>(.*)$/);
      if (!resumed || !pending.get(pid)?.startsWith(resumed[1] + "(")) throw new Error("missing syscall start");
      call = pending.get(pid) + resumed[2];
      pending.delete(pid);
    }
    result.push({ pid, call });
  }
  if (pending.size) throw new Error("incomplete syscall");
  return result;
}

function stracePathFrom(call) {
  const match = call.match(/^execve\("((?:[^"\\]|\\.)*)"/);
  if (!match) return null;
  return match[1].replace(/\\(["\\])/g, "$1");
}

function stracePathFromAt(call) {
  const match = call.match(/^execveat\([^,]+,\s*"((?:[^"\\]|\\.)*)"/);
  if (!match) return null;
  return match[1].replace(/\\(["\\])/g, "$1");
}

export function parseLoads(text, exe, interpreter, options = {}) {
  const helperPolicy = options.helperPolicy ?? "reject";
  if (helperPolicy !== "reject" && helperPolicy !== "capture") {
    throw new Error(`unsupported helper policy ${helperPolicy}`);
  }
  const records = calls(text);
  if (records.length === 0) throw new Error("empty load trace");
  const rootPid = records[0].pid;
  const procByPid = new Map();
  const procByTid = new Map();
  const threadIds = new Set();
  let executed = false;
  let rootExitCode = null;

  const currentProc = (tid) => {
    const proc = procByTid.get(tid);
    if (!proc) throw new Error(`event for unknown process/thread pid ${tid}`);
    return proc;
  };

  for (const { pid, call } of records) {
    const exited = call.match(/^\+\+\+ exited with (-?\d+) \+\+\+$/);
    if (exited) {
      const code = Number(exited[1]);
      const proc = procByTid.get(pid);
      if (!proc) throw new Error(`exit event for unknown pid ${pid}`);
      if (pid === proc.pid) {
        if (proc.threads.size > 0) throw new Error(`process ${pid} exited before its threads (incomplete lifetime)`);
        proc.exited = true;
        proc.exitCode = code;
        if (pid === rootPid) rootExitCode = code;
        procByTid.delete(pid);
      } else {
        if (!proc.threads.has(pid)) throw new Error(`exit event for unknown thread ${pid}`);
        proc.threads.delete(pid);
        procByTid.delete(pid);
      }
      continue;
    }
    if (/^\+\+\+ /.test(call)) throw new Error(`unsupported process termination event: ${call.slice(0, 120)}`);
    if (/ = -1 /.test(call)) continue;

    if (/^execve\(/.test(call)) {
      const target = stracePathFrom(call);
      if (!target || !/ = 0$/.test(call)) throw new Error("malformed execve record");
      if (pid === rootPid) {
        if (executed || !call.startsWith(`execve("${exe}",`)) {
          throw new Error("unexpected executable in process tree");
        }
        const root = {
          pid: rootPid,
          ppid: 0,
          exe,
          mappings: new Set(interpreter ? [fs.realpathSync(interpreter)] : []),
          threads: new Set(),
          exited: false,
          exitCode: null,
        };
        procByPid.set(rootPid, root);
        procByTid.set(rootPid, root);
        executed = true;
        continue;
      }
      const proc = currentProc(pid);
      if (proc.pid !== pid) throw new Error("thread execve is not supported in load trace");
      if (proc.pid === rootPid) throw new Error("unexpected executable in process tree");
      if (!path.isAbsolute(target)) throw new Error(`unresolved helper executable path ${target}`);
      proc.exe = target;
      proc.mappings = new Set();
      continue;
    }
    if (/^execveat\(/.test(call)) {
      const target = stracePathFromAt(call);
      if (!target || !/ = 0$/.test(call)) throw new Error("malformed execveat record");
      if (pid === rootPid) throw new Error("unexpected executable in process tree");
      const proc = currentProc(pid);
      if (proc.pid !== pid || proc.pid === rootPid) throw new Error("unexpected executable in process tree");
      if (!path.isAbsolute(target)) throw new Error(`unresolved helper executable path ${target}`);
      proc.exe = target;
      proc.mappings = new Set();
      continue;
    }
    if (/^(?:clone3?|fork|vfork)\(/.test(call)) {
      const parent = currentProc(pid);
      const result = call.match(/ = (\d+)$/)?.[1];
      if (!result) throw new Error("clone record lacks a child id");
      const childId = Number(result);
      if (!Number.isSafeInteger(childId) || childId <= 0) throw new Error("invalid clone child id");
      const isThread = /^clone3?\s*\(/.test(call) && /\bCLONE_THREAD\b/.test(call);
      if (isThread) {
        if (procByTid.has(childId)) throw new Error(`duplicate thread id ${childId}`);
        procByTid.set(childId, parent);
        parent.threads.add(childId);
        threadIds.add(childId);
        continue;
      }
      if (helperPolicy !== "capture") throw new Error("unsupported helper in load trace");
      if (procByPid.has(childId) || procByTid.has(childId)) throw new Error(`duplicate helper process id ${childId}`);
      const child = {
        pid: childId,
        ppid: parent.pid,
        exe: parent.exe,
        mappings: new Set(parent.mappings),
        threads: new Set(),
        exited: false,
        exitCode: null,
      };
      procByPid.set(childId, child);
      procByTid.set(childId, child);
      continue;
    }
    if (call.startsWith("mmap(")) {
      const proc = currentProc(pid);
      if (call.includes("MAP_ANONYMOUS")) continue;
      if (!call.includes("PROT_EXEC") && /<\/memfd:[^>]+>\(deleted\),/.test(call)) continue;
      const file = call.match(/, \d+<([^>]+)>, (?:0x[0-9a-f]+|0)\)/)?.[1];
      if (!file || !path.isAbsolute(file) || /[\\"]/.test(file)) {
        throw new Error("unresolved mmap path " + call.slice(0, 200));
      }
      if (!call.includes("PROT_EXEC")) {
        if (file.startsWith("/dev/") || file.startsWith("/memfd:")) continue;
        const bytes = Buffer.alloc(4);
        const fd = fs.openSync(file, "r");
        try { fs.readSync(fd, bytes, 0, 4, 0); } finally { fs.closeSync(fd); }
        if (bytes.readUInt32BE() !== 0x7f454c46) continue;
      }
      proc.mappings.add(fs.realpathSync(file));
      continue;
    }
    if (call.startsWith("mprotect(")) continue;
    throw new Error("unhandled process or mapping event: " + call.slice(0, 100));
  }
  if (!executed) throw new Error("incomplete process lifetime: executable was not run");
  for (const proc of procByPid.values()) {
    if (!proc.exited) throw new Error(`incomplete process lifetime: pid ${proc.pid} did not exit`);
  }
  if (procByTid.size > 0) throw new Error("incomplete process lifetime: thread remained after exit");
  if (rootExitCode === null) throw new Error("incomplete process lifetime: root exit code was not recorded");
  if (rootExitCode !== 0) throw new Error(`root process exited with code ${rootExitCode}`);
  const processes = [...procByPid.values()].map((proc) => ({
    pid: proc.pid,
    ppid: proc.ppid,
    exe: proc.exe,
    state: "exited",
    exitCode: proc.exitCode,
    loadedComplete: true,
    loaded: [...proc.mappings].sort().map((file) => ({ path: file, kind: "library" })),
  }));
  const rawCapture = options.rawCapture ?? null;
  const accounting = options.accounting ?? (rawCapture ? {
    helperPolicy,
    syscalls: records.length,
    threads: threadIds.size,
    straceFollowForks: helperPolicy === "capture",
  } : null);
  return finalizeTrace({
    platform: "linux",
    rootPid,
    processes,
    command: options.command ?? [exe],
    exitCode: rootExitCode,
    target: options.target ?? null,
    capturedAt: options.capturedAt ?? new Date().toISOString(),
    extraCollector: options.extraCollector ?? {},
    rawCapture,
    accounting,
  });
}

export function collect(output, executable, args, options = {}) {
  if (process.platform !== "linux") throw new Error("loads-linux.mjs is only supported on Linux");
  if (!output || !executable) throw new Error("usage on Linux: loads-linux.mjs OUT.json BINARY [ARGS...]");
  const exe = fs.realpathSync(executable);
  const before = digest(exe);
  const headers = execFileSync("readelf", ["-lW", exe], { encoding: "utf8", timeout: 15000, env: { ...process.env, LC_ALL: "C" } });
  const interpreter = headers.match(/Requesting program interpreter: ([^\]]+)/)?.[1];
  if (!interpreter) throw new Error("missing Linux interpreter");
  const raw = output + ".strace";
  fs.mkdirSync(path.dirname(path.resolve(output)), { recursive: true });
  for (const file of [output, raw]) if (fs.existsSync(file)) throw new Error("refusing to overwrite " + file);
  const limit = timeoutSeconds(options.timeoutSeconds ?? 90);
  const strace = process.env.STRACE || "strace";
  let straceVersion = null;
  try {
    straceVersion = execFileSync(strace, ["-V"], { encoding: "utf8", timeout: 5000 }).split(/\r?\n/)[0]?.trim() || null;
  } catch {
    // The run below reports a clear spawn error if strace is actually missing.
  }
  const child = spawnSync("timeout", [
    "--kill-after=5",
    String(limit),
    strace,
    "-f", "-yy", "-s", "4096",
    "-e", "trace=execve,execveat,clone,clone3,fork,vfork,mmap,mprotect",
    "-o", raw,
    "--", exe, ...args,
  ], {
    stdio: ["ignore", "ignore", "inherit"],
    timeout: (Math.min(limit, 3600) + 20) * 1000 + 5000,
  });
  if (child.error) throw child.error;
  if (child.status !== 0) {
    const timedOut = child.status === 124 || child.status === 137;
    throw new Error(timedOut
      ? `audit run timed out after ${limit}s (kill disabled or slow shutdown)`
      : `audit run failed with status ${child.status ?? "signal"}`);
  }
  if (before !== digest(exe)) throw new Error("audited executable changed while running");
  const rawText = fs.readFileSync(raw, "utf8");
  const rawBytes = fs.statSync(raw).size;
  const rawCapture = {
    format: "strace",
    file: path.basename(raw),
    sha256: sha256File(raw, "strace capture"),
    bytes: rawBytes,
  };
  const trace = parseLoads(rawText, exe, interpreter, {
    helperPolicy: "capture",
    command: [exe, ...args],
    extraCollector: straceVersion ? { straceVersion } : {},
    rawCapture,
  });
  writeTraceExclusive(output, trace);
  return trace;
}

const isDirectRun =
  process.argv[1] &&
  import.meta.url === pathToFileURL(path.resolve(process.argv[1])).href;

if (isDirectRun) {
  try {
    collect(process.argv[2], process.argv[3], process.argv.slice(4));
  } catch (error) {
    console.error(`loads-linux: ${error.message}`);
    process.exitCode = 1;
  }
}
