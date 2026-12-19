// SPDX-License-Identifier: MIT
// Portable benchmark observers are siblings of the measured runtime. Only
// process identities, parent links and resident byte counts enter the tree.
import { execFile, execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { promisify } from "node:util";

const LIMIT = 4 * 1024 * 1024;
const TIMEOUT = 5000;
const PS_ARGS = ["-axww", "-o", "pid=", "-o", "ppid=", "-o", "rss=", "-o", "state=", "-o", "lstart="];
const options = {
  encoding: "utf8", timeout: TIMEOUT, killSignal: "SIGKILL",
  maxBuffer: LIMIT, windowsHide: true,
};
const psOptions = () => ({ ...options, env: { LC_ALL: "C", TZ: "UTC0" } });
const powershell = path.win32.join(process.env.SystemRoot ?? "C:\\Windows",
  "System32", "WindowsPowerShell", "v1.0", "powershell.exe");
const windowsArgs = () => [
  "-NoLogo", "-NoProfile", "-NonInteractive", "-Command",
  fs.readFileSync(new URL("./benchmark-rss-windows.ps1", import.meta.url), "utf8"),
];

export const PORTABLE_RSS = {
  darwin: "ps-rss-kib",
  win32: "cim-working-set-bytes",
};

function pidNumber(value) {
  if (!Number.isSafeInteger(value) || value <= 0 || value > 0xffffffff) throw new Error("invalid process ID");
}

function bytes(n) {
  if (!Number.isSafeInteger(n) || n <= 0) throw new Error("invalid or missing resident byte count");
  return n;
}

function parseRow(line, windows) {
  if (windows) {
    const parts = /^(\d+) (\d+) (\d+) (\d+)$/.exec(line);
    if (!parts) throw new Error("malformed CIM process row");
    const [, pid, ppid, rss, born] = parts;
    return { pid: Number(pid), ppid: Number(ppid), rss: Number(rss), born: BigInt(born) };
  }
  // macOS ps reports resident size in KiB. C locale and UTC avoid locale
  // dependent date parsing and ambiguous times across DST changes.
  const parts = /^(\d+)\s+(\d+)\s+(\d+)\s+(\S+)\s+(.+)$/.exec(line);
  if (!parts) throw new Error("malformed ps process row");
  const [, pid, ppid, kib, state, start] = parts;
  const hasDate = /^[A-Z][a-z]{2} [A-Z][a-z]{2} +\d{1,2} \d\d:\d\d:\d\d \d{4}$/.test(start);
  return {
    pid: Number(pid), ppid: Number(ppid), rss: Number(kib) * 1024,
    zombie: state.startsWith("Z"), born: hasDate ? Date.parse(start + " GMT") : null,
  };
}

/** Build one simultaneous tree sum. No per-process peak summation. */
export function parseResidentTree(platform, rootPid, text) {
  pidNumber(rootPid);
  if (!Object.hasOwn(PORTABLE_RSS, platform)) throw new Error("unsupported RSS platform");
  const windows = platform === "win32";
  const raw = text.trim();
  if (!raw) throw new Error("empty process table");
  if (windows && raw === "exited") return null;
  if (windows && !raw.endsWith(";")) throw new Error("incomplete CIM process table");
  const lines = windows ? raw.slice(0, -1).split(";") : raw.split(/\r?\n/);
  if (windows && (lines.length < 2 || !/^\d+$/.test(lines[0]))) throw new Error("invalid CIM peak or table");
  const peak = windows ? bytes(Number(lines.shift())) : null;
  const byPid = new Map();
  const edges = new Map();
  for (const line of lines) {
    const row = parseRow(line.trim(), windows);
    if (row.pid === 0) continue; // kernel_task
    pidNumber(row.pid);
    if (row.ppid !== 0) pidNumber(row.ppid);
    if (byPid.has(row.pid)) throw new Error("duplicate process ID in snapshot");
    byPid.set(row.pid, row);
    if (!edges.has(row.ppid)) edges.set(row.ppid, []);
    edges.get(row.ppid).push(row);
  }
  const root = byPid.get(rootPid);
  if (!root || root.zombie) return null;
  const queue = [root];
  const processes = [];
  const seen = new Set();
  let totalRssBytes = 0;
  for (const row of queue) {
    if (seen.has(row.pid)) throw new Error("cycle in process tree");
    seen.add(row.pid);
    if (!(row.born > 0)) throw new Error("missing process creation time");
    const vmRssBytes = bytes(row.rss);
    totalRssBytes = bytes(totalRssBytes + vmRssBytes);
    processes.push({ pid: row.pid, vmRssBytes });
    for (const child of edges.get(row.pid) ?? []) {
      if (child.zombie) continue;
      if (!(child.born > 0)) throw new Error("missing child creation time");
      // Windows retains the creator PID after exit. An older process
      // cannot be a child of the current owner of a recycled PID.
      if (child.born < row.born) continue;
      queue.push(child);
    }
  }
  return {
    rootPid, rootBirth: String(root.born), processCount: processes.length,
    rootVmRssBytes: root.rss, rootVmHwmBytes: null, rootPeakWorkingSetBytes: peak,
    childPids: processes.slice(1).map((p) => p.pid),
    childRssBytes: totalRssBytes - root.rss, totalRssBytes, processes,
  };
}

// Synchronous one-shot API for callers outside periodic sampling.
export function readPortableTree(platform, rootPid) {
  pidNumber(rootPid);
  if (!Object.hasOwn(PORTABLE_RSS, platform)) throw new Error("unsupported RSS platform");
  const output = platform === "darwin"
    ? execFileSync("/bin/ps", PS_ARGS, psOptions())
    : execFileSync(powershell, windowsArgs(), { ...options, input: String(rootPid) + "\n" });
  return parseResidentTree(platform, rootPid, output);
}

// Reuse one interpreter. A single outstanding request bounds both pipe
// buffering and CPU use. Neither a hung query nor a broken pipe can block
// teardown indefinitely. The helper has no subprocesses.
export function windowsReader(rootPid, { launch = spawn, timeoutMs = TIMEOUT } = {}) {
  pidNumber(rootPid);
  const child = launch(powershell, windowsArgs(), {
    windowsHide: true, stdio: ["pipe", "pipe", "pipe"],
  });
  let request, failed;
  let output = "";
  let diagnostic = "";
  let closing = false;
  const closed = new Promise((resolve) => child.once("close", (code) => {
    if (!closing || request || code !== 0) {
      fail(new Error("RSS helper exited (" + code + ") " + diagnostic.trim()));
    }
    resolve();
  }));
  function fail(error) {
    if (failed) return;
    failed = error;
    if (request) {
      clearTimeout(request.timer);
      request.reject(failed);
      request = null;
    }
    if (child.pid && child.exitCode == null && !child.killed) child.kill("SIGKILL");
  }
  child.on("error", fail);
  child.stdin.on("error", fail);
  child.stdout.on("error", fail);
  child.stderr.on("error", fail);
  child.stderr.setEncoding("utf8").on("data", (s) => { diagnostic = (diagnostic + s).slice(-512); });
  child.stdout.setEncoding("utf8").on("data", (s) => {
    output += s;
    if (!request || output.length > LIMIT) return fail(new Error("invalid RSS helper response"));
    if (!output.endsWith("\n")) return;
    const line = output.trim();
    output = "";
    if (line.includes("\n")) return fail(new Error("unexpected RSS helper output"));
    clearTimeout(request.timer);
    request.resolve(line);
    request = null;
  });
  return {
    async read() {
      if (failed) throw failed;
      if (request) throw new Error("overlapping RSS queries");
      const text = await new Promise((resolve, reject) => {
        const timer = setTimeout(() => fail(new Error("RSS helper timeout")), timeoutMs);
        request = { timer, resolve, reject };
        child.stdin.write(String(rootPid) + "\n");
      });
      return parseResidentTree("win32", rootPid, text);
    },
    async close() {
      closing = true;
      child.stdin.end();
      let timer;
      const deadline = new Promise((_, reject) => {
        timer = setTimeout(() => {
          fail(new Error("RSS helper shutdown timeout"));
          reject(failed);
        }, timeoutMs);
      });
      try {
        await Promise.race([closed, deadline]);
        if (failed) throw failed;
      } finally {
        clearTimeout(timer);
      }
    },
  };
}

function platformReader(platform, rootPid) {
  if (platform === "win32") return windowsReader(rootPid);
  return {
    async read() {
      const { stdout } = await promisify(execFile)("/bin/ps", PS_ARGS, psOptions());
      return parseResidentTree("darwin", rootPid, stdout);
    },
    close() {},
  };
}

/** Preserve the actual tree at the sampled peak separately from the
 * conservative Windows correction (two possibly different instants). */
export function startPortableSampler(rootPid, {
  platform = process.platform, intervalMs = 100, reader, hasExited = () => false,
} = {}) {
  pidNumber(rootPid);
  if (!Object.hasOwn(PORTABLE_RSS, platform)) throw new Error("unsupported RSS platform");
  if (!Number.isSafeInteger(intervalMs) || intervalMs < 1 || intervalMs > 60_000) {
    throw new Error("invalid RSS sample interval");
  }
  const start = performance.now();
  let lastAt = start, maxGapMs = 0, skipped = 0;
  let samples = 0, maxRootRssBytes = null, rootPeakWorkingSetBytes = null;
  let peak = null, childPeak = null, rootBirth = null;
  const children = new Set();
  let failure, active, stopping, exited = false;

  function record(snap) {
    if (!snap) {
      if (samples > 0 && hasExited()) {
        exited = true;
        return;
      }
      throw new Error("root process disappeared or was inaccessible");
    }
    rootBirth ??= snap.rootBirth;
    if (rootBirth !== snap.rootBirth || snap.rootPid !== rootPid) throw new Error("root PID reused");
    const now = performance.now();
    maxGapMs = Math.max(maxGapMs, now - lastAt);
    lastAt = now;
    samples++;
    const atMs = Math.round(now - start);
    const { totalRssBytes, rootVmRssBytes, childRssBytes, childPids } = snap;
    if (!peak || peak.totalRssBytes < totalRssBytes) {
      peak = { atMs, totalRssBytes, rootVmRssBytes, childRssBytes, childPids };
    }
    if (!childPeak || childPeak.childRssBytes < childRssBytes) {
      childPeak = { atMs, childRssBytes, childPids };
    }
    maxRootRssBytes = Math.max(maxRootRssBytes ?? 0, rootVmRssBytes);
    if (platform === "win32") {
      rootPeakWorkingSetBytes = Math.max(rootPeakWorkingSetBytes ?? 0, bytes(snap.rootPeakWorkingSetBytes));
    }
    for (const pid of childPids) children.add(pid);
  }

  function invalidate(error) {
    failure ??= "process-tree RSS: " + String(error.message ?? error).split("\n")[0].slice(0, 240);
  }

  function sample() {
    if (active) return active;
    if (failure || stopping || exited) return Promise.resolve(null);
    active = Promise.resolve().then(() => {
      reader ??= platformReader(platform, rootPid);
      return reader.read();
    }).then((snap) => {
      record(snap);
      return snap;
    }).catch((err) => { invalidate(err); return null; }).finally(() => { active = null; });
    return active;
  }

  async function finish() {
    clearInterval(timer);
    await active;
    try {
      await reader?.close();
    } catch (err) {
      invalidate(err);
    }
    const sampled = peak?.totalRssBytes ?? null;
    const child = childPeak?.childRssBytes ?? 0;
    const correction = rootPeakWorkingSetBytes === null ? null : rootPeakWorkingSetBytes + child;
    if (correction !== null && !Number.isSafeInteger(correction)) invalidate("unsafe combined peak");
    if (!samples) invalidate("no usable samples");
    return {
      samples,
      peakProcessTreeRssBytes: failure ? null : Math.max(sampled, correction ?? 0),
      sampledPeakTreeRssBytes: sampled,
      rootVmHwmBytes: null,
      rootPeakWorkingSetBytes,
      maxRootRssBytes, maxChildRssBytes: child,
      observedChildPids: [...children].sort((a, b) => a - b),
      ...(failure ? { rssError: failure } : {}),
      residency: {
        platform, collector: PORTABLE_RSS[platform], rootPid, intervalMs,
        maxGapMs: Math.round(maxGapMs), skippedIntervals: skipped,
        peakSource: failure ? null : correction > sampled ? "root-peak-plus-child-peak" : "sampled-tree",
        sampledPeak: peak, childPeak,
      },
    };
  }

  sample();
  const timer = setInterval(() => {
    if (active) skipped++;
    else sample();
  }, intervalMs);
  timer.unref();
  return {
    sample,
    async checkpoint() {
      // Never reuse an in-flight sample started before the phase finished.
      if (active) await active;
      return sample();
    },
    stop() { return stopping ??= finish(); },
  };
}

// Reconcile the driver's serialized RSS evidence independently of optional
// runtime heap and GPU diagnostics. An absent counter is never zero RSS.
export function portableRssProblem(run, platform, headless) {
  const meta = run.residency;
  const positive = (n) => Number.isSafeInteger(n) && n > 0;
  const natural = (n) => Number.isSafeInteger(n) && n >= 0;
  const pid = (p) => positive(p) && p <= 0xffffffff;
  if (!Object.hasOwn(PORTABLE_RSS, platform) || meta?.platform !== platform ||
      meta.collector !== PORTABLE_RSS[platform] || meta.intervalMs !== 100 ||
      !pid(meta.rootPid) || !natural(meta.maxGapMs) || !natural(meta.skippedIntervals) ||
      run.rssError || run.rootVmHwmBytes !== null || run.headless !== headless) {
    return "missing or mismatched native RSS collector evidence";
  }
  const { sampledPeak, childPeak } = meta;
  const observed = run.observedChildPids;
  if (!Array.isArray(observed) || !observed.every(pid) || observed.includes(meta.rootPid) ||
      new Set(observed).size !== observed.length) return "invalid observed descendant IDs";
  const childrenMatch = (s) => natural(s?.childRssBytes) && Array.isArray(s.childPids)
    && (s.childRssBytes === 0) === (s.childPids.length === 0)
    && new Set(s.childPids).size === s.childPids.length
    && s.childPids.every((p) => observed.includes(p));
  const treeMatches = (s, total) => childrenMatch(s) && positive(s.rootVmRssBytes)
    && positive(total) && s.rootVmRssBytes + s.childRssBytes === total
    && s.childRssBytes <= run.maxChildRssBytes && total <= run.sampledPeakTreeRssBytes;
  if (!treeMatches(sampledPeak, run.sampledPeakTreeRssBytes) ||
      sampledPeak.totalRssBytes !== run.sampledPeakTreeRssBytes || !natural(sampledPeak.atMs) ||
      !childrenMatch(childPeak) || childPeak.childRssBytes !== run.maxChildRssBytes ||
      !natural(childPeak.atMs) || childPeak.childRssBytes >= run.sampledPeakTreeRssBytes ||
      (observed.length === 0) !== (run.maxChildRssBytes === 0)) {
    return "inconsistent sampled tree or descendant RSS peak";
  }
  const rootPeak = run.rootPeakWorkingSetBytes;
  if (platform === "win32" ? !positive(rootPeak) : rootPeak !== null) {
    return "invalid native root high-water counter";
  }
  const corrected = rootPeak === null ? 0 : rootPeak + run.maxChildRssBytes;
  const source = corrected > run.sampledPeakTreeRssBytes ? "root-peak-plus-child-peak" : "sampled-tree";
  if (!positive(run.peakProcessTreeRssBytes) || meta.peakSource !== source ||
      run.peakProcessTreeRssBytes !== Math.max(run.sampledPeakTreeRssBytes, corrected) ||
      run.peakBytes !== run.peakProcessTreeRssBytes) return "inconsistent process-tree RSS peak";
  const phases = ["startup", ...(headless ? ["settled"] : []), "draw", "scenes", "large-scene"];
  if (!positive(run.samples) || run.samples < phases.length || !Array.isArray(run.phases) ||
      run.phases.length !== phases.length || phases.some((id, i) => {
        const phase = run.phases[i];
        return phase?.id !== id || !treeMatches(phase, phase.processTreeRssBytes) ||
          (platform === "win32" && (!positive(phase.rootPeakWorkingSetBytes) || phase.rootPeakWorkingSetBytes > rootPeak));
      })) return "missing or inconsistent RSS phase snapshots";
  return null;
}
