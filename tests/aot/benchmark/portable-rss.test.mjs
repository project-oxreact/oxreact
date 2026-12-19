// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { EventEmitter, once } from "node:events";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { PassThrough } from "node:stream";
import test from "node:test";
import { setTimeout as sleep } from "node:timers/promises";
import {
  parseResidentTree, portableRssProblem, startPortableSampler, windowsReader,
} from "../../../scripts/aot/benchmark-rss.mjs";
import { summarizePeaks, workloadDetails } from "../../../scripts/aot/benchmark-attribution.mjs";
import {
  readProcessTreeRss, runInterleavedMemory, startProcessTreeSampler,
} from "../../../scripts/aot/benchmark-workloads.mjs";

const mac = (rows) => parseResidentTree("darwin", 71, rows);
const win = (rows) => parseResidentTree("win32", 71, rows);
const date = "Mon Dec  7 12:34:56 2026";
const macTable = [
  "    0     0       0 S    " + date,
  "   73    72    2048 R+   " + date,
  "   71    10    3072 S    " + date,
  "   72    71    1024 S<   " + date,
  "   74    71       0 Z+   " + date,
  "   88    10    9999 S    " + date,
].join("\n");

test("Darwin ps converts KiB and keeps only the live recursive tree", () => {
  const tree = mac(macTable);
  assert.equal(tree.rootVmHwmBytes, null);
  assert.equal(tree.rootPeakWorkingSetBytes, null);
  assert.equal(tree.rootVmRssBytes, 3 * 1048576);
  assert.equal(tree.totalRssBytes, 6 * 1048576);
  assert.deepEqual(tree.childPids, [72, 73]);
  assert.equal(mac("1 0 33 S " + date), null);
  assert.equal(mac("71 10 0 Z " + date), null);
});

test("CIM and PeakWorkingSet64 are bytes, never KiB, handles or CPU time", () => {
  const tree = win("10000;74 72 33 18;71 10 9000 12;72 71 100 14;73 71 99 16;80 0 0 0;\r\n");
  assert.equal(tree.totalRssBytes, 9232);
  assert.equal(tree.childRssBytes, 232);
  assert.equal(tree.processCount, 4);
  assert.equal(tree.rootPeakWorkingSetBytes, 10000);
  assert.equal(tree.rootVmHwmBytes, null);
  assert.deepEqual(tree.childPids, [72, 73, 74]);
  assert.equal(win("exited"), null);
});

test("a stale Windows creator PID cannot import an older unrelated subtree", () => {
  const tree = win("200;71 1 145 638961885550000002;72 71 95 638961885550000001;73 72 30 638961885550000004;");
  assert.equal(tree.totalRssBytes, 145);
  assert.deepEqual(tree.childPids, []);
});

test("incomplete, inaccessible and ambiguous counters cannot become a smaller valid tree", () => {
  for (const text of [
    "", "bad header", "1;", "1e3;71 10 9 7;", "1;71 0 1 12", "1;71 0 0 12;", "0;71 0 1 12;",
    "1;71 1 1 12;71 1 1 12;", "1;71 72 1 12;72 71 1 12;",
    "1;71 0 1 12;72 71 0 13;", "1;71 0 1 12;72 71 15 0;",
    "1;71 1 9007199254740991 12;72 71 1 13;",
  ]) assert.throws(() => win(text), text);
  assert.throws(() => mac(macTable.replace("1024", "-")));
  assert.throws(() => mac(macTable.replaceAll(date, "unavailable")));
  assert.throws(() => mac(macTable.replace("1024", "0")));
});

function fixtureSampler(platform, samples, options = {}) {
  const reader = {
    closed: 0,
    async read() {
      const value = samples.shift();
      if (value instanceof Error) throw value;
      return value;
    },
    close() { reader.closed++; },
  };
  const sampler = startPortableSampler(71, { platform, reader, intervalMs: 60_000, ...options });
  return { sampler, reader };
}

test("separate Windows sampled tree, root high water and simultaneous child maximum", async () => {
  const { sampler, reader } = fixtureSampler("win32", [
    win("1080;71 0 1000 12;72 71 80 13;"),
    win("1200;71 0 500 12;73 71 100 15;74 73 90 16;"),
  ]);
  await sampler.sample();
  await sampler.sample();
  const memory = await sampler.stop();
  assert.equal(await sampler.stop(), memory);
  assert.equal(reader.closed, 1);
  assert.equal(memory.samples, 2);
  assert.equal(memory.sampledPeakTreeRssBytes, 1080);
  assert.equal(memory.maxChildRssBytes, 190);
  assert.equal(memory.peakProcessTreeRssBytes, 1390);
  assert.equal(memory.residency.peakSource, "root-peak-plus-child-peak");
  assert.deepEqual(memory.observedChildPids, [72, 73, 74]);
  assert.deepEqual(memory.residency.sampledPeak.childPids, [72]);
  assert.deepEqual(memory.residency.childPeak.childPids, [73, 74]);
  const peakSources = summarizePeaks([memory]);
  assert.equal(peakSources.maxCorrectionBytes, 310);
  assert.match(workloadDetails("memoryWarm", { baseline: { peakSources } }).join(" "), /PeakWorkingSet64/);
});

test("Darwin uses the simultaneous tree, never independent root and child maxima", async () => {
  const { sampler } = fixtureSampler("darwin", [
    mac(macTable), mac("71 10 5000 S " + date),
  ]);
  await sampler.sample();
  await sampler.sample();
  const memory = await sampler.stop();
  assert.equal(memory.peakProcessTreeRssBytes, 6144 * 1024);
  assert.equal(memory.maxRootRssBytes, 5000 * 1024);
  assert.equal(memory.rootVmHwmBytes, null);
  assert.equal(memory.residency.peakSource, "sampled-tree");
  const peakSources = summarizePeaks([memory]);
  assert.equal(peakSources.rootHwmMedianBytes, null);
  assert.match(workloadDetails("memoryWarm", { baseline: { peakSources } }).join(" "), /sampled peak only/);
});

test("sampler rejects collection failure, a lost root or PID reuse even after valid evidence", async () => {
  for (const error of [new Error("denied"), null, win("110;71 0 105 15;")]) {
    const { sampler, reader } = fixtureSampler("win32", [win("105;71 0 100 12;"), error]);
    await sampler.sample();
    await sampler.sample();
    const memory = await sampler.stop();
    assert.equal(memory.peakProcessTreeRssBytes, null);
    assert.equal(memory.residency.peakSource, null);
    assert.match(memory.rssError, /denied|disappeared|reused/);
    assert.equal(reader.closed, 1);
  }
});

test("phase snapshots are fresh and stored native peaks must reconcile before promotion", async () => {
  for (const platform of ["darwin", "win32"]) {
    const snapshot = platform === "darwin" ? mac(macTable) : win("500;71 0 420 4;73 71 110 6;");
    const { sampler } = fixtureSampler(platform, [
      platform === "darwin" ? mac("71 1 1 S " + date) : win("2;71 0 2 4;"),
      snapshot, snapshot, snapshot, snapshot,
    ], { intervalMs: 100 });
    const phases = [];
    for (const id of ["startup", "draw", "scenes", "large-scene"]) {
      const tree = await sampler.checkpoint();
      assert.equal(tree, snapshot);
      phases.push({
        id, rootVmRssBytes: tree.rootVmRssBytes, childRssBytes: tree.childRssBytes,
        childPids: tree.childPids, rootPeakWorkingSetBytes: tree.rootPeakWorkingSetBytes,
        processTreeRssBytes: tree.totalRssBytes,
      });
    }
    const memory = await sampler.stop();
    assert.equal(memory.samples, 5);
    const run = JSON.parse(JSON.stringify({
      ...memory, phases, headless: false, peakBytes: memory.peakProcessTreeRssBytes,
    }));
    assert.equal(portableRssProblem(run, platform, false), null);
    assert.ok(portableRssProblem(run, platform, true));
    for (const tamper of [
      { samples: 0 }, { residency: null }, { observedChildPids: [71] },
      { peakProcessTreeRssBytes: run.peakBytes - 1 }, { peakBytes: 0 },
      { rootPeakWorkingSetBytes: platform === "darwin" ? 500 : null },
      { maxChildRssBytes: 0 }, { phases: phases.slice(1) },
      { residency: { ...run.residency, peakSource: "gpu" } },
      { phases: phases.map((p) => ({ ...p, processTreeRssBytes: p.rootVmRssBytes })) },
    ]) assert.ok(portableRssProblem({ ...run, ...tamper }, platform, false));
  }
});

test("normal command exit only allows a missing root after a valid reading", async () => {
  const { sampler } = fixtureSampler("darwin", [mac(macTable), null], { hasExited: () => true });
  await sampler.sample();
  assert.equal(await sampler.sample(), null);
  assert.equal((await sampler.stop()).peakProcessTreeRssBytes, 6144 * 1024);
});

test("no usable snapshot never reports zero as a measurement", async () => {
  const { sampler } = fixtureSampler("darwin", [null]);
  const memory = await sampler.stop();
  assert.equal(memory.samples, 0);
  assert.equal(memory.peakProcessTreeRssBytes, null);
  assert.ok(memory.rssError);
});

// Model both directions of the pipe so fragmented records, EOF and hung
// helpers can be exercised on every platform without PowerShell installed.
function helper(onQuery) {
  const child = Object.assign(new EventEmitter(), {
    stdin: new PassThrough(), stdout: new PassThrough(), stderr: new PassThrough(),
    pid: 99, exitCode: null,
    kill() {
      this.killed = true;
      this.emit("close", null);
    },
  });
  child.stdin.on("data", (chunk) => {
    assert.equal(chunk.toString(), "71\n");
    onQuery(child);
  });
  child.stdin.on("end", () => {
    if (!child.killed && child.exitCode === null) {
      child.exitCode = 0;
      child.emit("close", 0);
    }
  });
  const reader = windowsReader(71, { launch: () => child, timeoutMs: 150 });
  return { reader, child };
}

test("Windows pipe protocol handles split reads and closes on EOF", async () => {
  const { reader, child } = helper(({ stdout }) => {
    stdout.write("150;71 1 ");
    setImmediate(() => stdout.write("100 13;\r\n"));
  });
  try {
    assert.equal((await reader.read()).totalRssBytes, 100);
    assert.equal((await reader.read()).totalRssBytes, 100);
  } finally {
    await reader.close();
  }
  assert.equal(child.exitCode, 0);
});

test("hung and crashing Windows helpers fail closed with bounded cleanup", { timeout: 3000 }, async () => {
  for (const onQuery of [
    () => {},
    (c) => { c.exitCode = 3; c.emit("close", 3); },
    (c) => c.stdout.write("1;71 0 1 5;\n2;71 0 2 5;\n"),
  ]) {
    const { reader, child } = helper(onQuery);
    const sampler = startPortableSampler(71, { platform: "win32", reader });
    const memory = await sampler.stop();
    assert.match(memory.rssError, /timeout|exited|unexpected/);
    assert.equal(memory.peakProcessTreeRssBytes, null);
    assert.ok(child.exitCode !== null || child.killed);
  }
});

test("a stuck helper at EOF invalidates the run even after a good sample", { timeout: 3000 }, async () => {
  const { reader, child } = helper((c) => c.stdout.write("100;71 1 10 13;\n"));
  child.stdin.removeAllListeners("end");
  const sampler = startPortableSampler(71, { platform: "win32", reader });
  const memory = await sampler.stop();
  assert.equal(memory.samples, 1);
  assert.match(memory.rssError, /shutdown timeout/);
  assert.equal(memory.peakProcessTreeRssBytes, null);
  assert.ok(child.killed);
});

test("invalid RSS, driver exit or timeout cannot be certified from a leftover summary", async () => {
  for (const [peak, result] of [[0, {}], [-1, {}], [Infinity, {}], [2, { timedOut: true }], [2, { exitCode: 1 }]]) {
    const outcome = await runInterleavedMemory({
      artifacts: { baseline: { resolvedPath: process.execPath } },
      pairs: 1, workDir: ".",
      driverRunner: async () => ({
        driverRes: { exitCode: 0, ...result },
        summary: { valid: true, peakProcessTreeRssBytes: peak },
      }),
    });
    assert.equal(outcome.status, "missing-evidence");
    assert.equal(outcome.baseline.validRuns, 0);
  }
});

// Three real processes, with pages faulted in at both descendant levels.
// The observer is a sibling. The leaf exits by itself and each ancestor
// waits for its direct child, so an assertion cannot strand the fixture.
test("live native collector includes a child and grandchild and releases the observer", {
  skip: !["linux", "darwin", "win32"].includes(process.platform), timeout: 25_000,
}, async (t) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-rss-"));
  t.after(() => fs.rmSync(dir, { force: true, recursive: true }));
  const filename = path.join(dir, "fixture.cjs");
  fs.writeFileSync(filename, `// SPDX-License-Identifier: MIT
const level = Number(process.argv[2]);
const hold = Buffer.alloc(16 * 1024 * 1024, 123);
if (level === 2) {
  require("node:fs").writeFileSync(__dirname + "/leaf", String(process.pid));
  setTimeout(() => process.exit(hold[0] === 123 ? 0 : 1), process.platform === "win32" ? 12000 : 6500);
} else {
  const child = require("node:child_process").spawn(process.execPath, [__filename, String(level+1)], {
    stdio: "ignore", timeout: (level === 0 ? 18000 : 15000),
  });
  if (level === 1) require("node:fs").writeFileSync(__dirname + "/child", String(process.pid));
  child.once("close", code => process.exit(hold[0] === 123 && code === 0 ? 0 : 1));
}`);
  const root = spawn(process.execPath, [filename, "0"], { stdio: "ignore", timeout: 20_000 });
  const done = once(root, "close");
  const sampler = startProcessTreeSampler(root.pid, { intervalMs: 100 });
  let result;
  try {
    await sleep(1200);
    if (sampler.checkpoint) await sampler.checkpoint();
    const shot = readProcessTreeRss(root.pid);
    assert.ok(shot?.processCount >= 3, "one-shot RSS snapshot omitted descendants");
  } finally {
    result = await sampler.stop();
    assert.deepEqual(await done, [0, null]);
  }
  assert.equal(result.rssError, undefined);
  assert.ok(result.samples > 0);
  for (const name of ["child", "leaf"]) {
    const pid = Number(fs.readFileSync(path.join(dir, name), "utf8"));
    assert.ok(result.observedChildPids.includes(pid), name + " missing in " + JSON.stringify(result));
  }
  assert.ok(!result.observedChildPids.includes(process.pid));
  assert.ok(result.maxChildRssBytes >= 24 * 1048576);
  assert.ok(result.peakProcessTreeRssBytes >= result.sampledPeakTreeRssBytes);
  if (process.platform === "darwin") {
    assert.equal(result.peakProcessTreeRssBytes, result.sampledPeakTreeRssBytes);
    assert.equal(result.rootVmHwmBytes, null);
  }
  if (process.platform === "win32") {
    assert.ok(result.rootPeakWorkingSetBytes > 0);
    assert.equal(result.peakProcessTreeRssBytes,
      Math.max(result.sampledPeakTreeRssBytes, result.rootPeakWorkingSetBytes + result.maxChildRssBytes));
  }
  t.diagnostic(JSON.stringify(result));
});
