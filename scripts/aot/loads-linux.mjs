// SPDX-License-Identifier: MIT
// Run a trusted local Linux test build under strace. This collector covers
// the single-process host, including its document and worker threads. Stop on
// an unexpected helper instead of silently marking the process tree complete.
import { execFileSync, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";

function digest(file) {
  return createHash("sha256").update(fs.readFileSync(file)).digest("hex");
}

function calls(text) {
  const pending = new Map();
  const result = [];
  for (const line of text.trim().split("\n")) {
    const match = line.match(/^(\d+)\s+(.+)$/);
    if (!match) throw Error("unrecognized trace record");
    const pid = Number(match[1]);
    let call = match[2];
    if (call.startsWith("--- ")) continue;
    if (call.endsWith("<unfinished ...>")) {
      if (pending.has(pid)) throw Error("overlapping unfinished calls");
      pending.set(pid, call.slice(0, -"<unfinished ...>".length).trimEnd());
      continue;
    }
    if (call.startsWith("<... ")) {
      const resumed = call.match(/^<\.\.\. (\w+) resumed>(.*)$/);
      if (!resumed || !pending.get(pid)?.startsWith(resumed[1] + "(")) throw Error("missing syscall start");
      call = pending.get(pid) + resumed[2];
      pending.delete(pid);
    }
    result.push({ pid, call });
  }
  if (pending.size) throw Error("incomplete syscall");
  return result;
}

export function parseLoads(text, exe, interpreter) {
  const records = calls(text);
  const rootPid = records[0].pid;
  const live = new Set([rootPid]);
  const files = new Set([fs.realpathSync(interpreter)]);
  let executed = false;
  for (const { pid, call } of records) {
    if (/^\+\+\+ exited with 0 \+\+\+$/.test(call)) {
      live.delete(pid);
      continue;
    }
    if (/ = -1 /.test(call)) continue;
    if (/^execve\(/.test(call)) {
      if (executed || pid !== rootPid || !call.startsWith('execve("' + exe + '",') || !/ = 0$/.test(call)) {
        throw Error("unexpected executable in process tree");
      }
      executed = true;
    } else if (/^clone3?\(/.test(call)) {
      const tid = call.match(/ = (\d+)$/)?.[1];
      if (!tid || !call.includes("CLONE_THREAD")) throw Error("unsupported helper in load trace");
      live.add(Number(tid));
    } else if (call.startsWith("mmap(")) {
      if (call.includes("MAP_ANONYMOUS")) continue;
      // Shared memory for Wayland buffers and the software renderer.
      // Only skip a non-executable anonymous memfd, never a deleted library.
      if (!call.includes("PROT_EXEC") && /<\/memfd:[^>]+>\(deleted\),/.test(call)) continue;
      const file = call.match(/, \d+<([^>]+)>, (?:0x[0-9a-f]+|0)\)/)?.[1];
      if (!file || !path.isAbsolute(file) || /[\\"]/.test(file)) throw Error("unresolved mmap path " + call.slice(0, 200));
      // Include mapped ELF files even if initially mapped read-only.
      if (!call.includes("PROT_EXEC")) {
        if (file.startsWith("/dev/") || file.startsWith("/memfd:")) continue;
        const bytes = Buffer.alloc(4);
        const fd = fs.openSync(file, "r");
        try { fs.readSync(fd, bytes, 0, 4, 0); } finally { fs.closeSync(fd); }
        if (bytes.readUInt32BE() !== 0x7f454c46) continue;
      }
      files.add(fs.realpathSync(file));
    } else if (!call.startsWith("mprotect(")) {
      throw Error("unhandled process or mapping event: " + call.slice(0, 100));
    }
  }
  if (!executed || live.size) throw Error("incomplete process lifetime");
  files.delete(exe);
  const loaded = [...files].sort().map(file => ({ path: file, kind: "library", sha256: digest(file) }));
  return { schema: "oxreact-audit-trace/1", platform: "linux", rootPid, complete: true,
    processes: [{ pid: rootPid, ppid: 0, exe, sha256: digest(exe), state: "exited", loadedComplete: true, loaded }] };
}

export function collect(output, executable, args) {
  if (process.platform !== "linux" || !output || !executable) throw Error("usage on Linux: loads-linux.mjs OUT.json BINARY [ARGS...]");
  const exe = fs.realpathSync(executable);
  const before = digest(exe);
  const headers = execFileSync("readelf", ["-lW", exe], { encoding: "utf8", timeout: 15000, env: { ...process.env, LC_ALL: "C" } });
  const interpreter = headers.match(/Requesting program interpreter: ([^\]]+)/)?.[1];
  if (!interpreter) throw Error("missing Linux interpreter");
  const raw = output + ".strace";
  fs.mkdirSync(path.dirname(output), { recursive: true });
  for (const file of [output, raw]) if (fs.existsSync(file)) throw Error("refusing to overwrite " + file);
  const child = spawnSync("timeout", ["--kill-after=5", "90", "strace", "-f", "-yy", "-s", "4096", "-e",
    "trace=execve,execveat,clone,clone3,fork,vfork,mmap,mprotect", "-o", raw, "--", exe, ...args],
    { stdio: ["ignore", "ignore", "inherit"] });
  if (child.error || child.status !== 0 || before !== digest(exe)) throw child.error ?? Error("failed or changed executable");
  const trace = parseLoads(fs.readFileSync(raw, "utf8"), exe, interpreter);
  fs.writeFileSync(output, JSON.stringify(trace, null, 2) + "\n", { flag: "wx" });
}
if (import.meta.main) collect(process.argv[2], process.argv[3], process.argv.slice(4));
