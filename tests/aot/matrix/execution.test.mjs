// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { setTimeout as delay } from "node:timers/promises";

import { ALL_LANE_NAMES, mergeWptUiShards, packagedLaunch } from "../../../scripts/aot/matrix-lanes.mjs";
import { parseMatrixArgs } from "../../../scripts/aot/matrix.mjs";
import {
  buildHarnessEnv, resolveControlTransport, resolveExecutablePath, runCommand,
} from "../../../scripts/aot/matrix-runtime.mjs";

function workspace(t) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "matrix with spaces "));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

test("full coverage, explicit step limits and overall deadline survive argument parsing", () => {
  const opts = parseMatrixArgs(["--preset", "m8", "--timeout-ms", "350", "--run-timeout-ms", "2000"]);
  assert.deepEqual(opts.lanes, ALL_LANE_NAMES);
  assert.equal(opts.lanes.length, 12);
  assert.equal(opts.timeoutMs, 350);
  assert.equal(opts.shardTimeoutMs, 350);
  assert.equal(opts.buildTimeoutMs, 350);
  assert.equal(opts.runTimeoutMs, 2000);
  for (const n of ["-1", "0", "0.2", "2147483648"]) {
    assert.throws(() => parseMatrixArgs(["--run-timeout-ms", n]), /--run-timeout-ms/);
  }
});

test("Windows executable and macOS bundle paths with spaces resolve the actual pack and total bytes", (t) => {
  const dir = workspace(t);
  const win = path.join(dir, "Windows App");
  fs.writeFileSync(win + ".exe", "runtime+pack");
  assert.deepEqual(packagedLaunch(win), { executable: win + ".exe", pack: win + ".exe", bytes: 12 });
  const stem = path.join(dir, "Mac App");
  const executable = path.join(stem + ".app", "Contents", "MacOS", "Mac App");
  const pack = path.join(stem + ".app", "Contents", "Resources", "app.oxpak");
  fs.mkdirSync(path.dirname(executable), { recursive: true });
  fs.mkdirSync(path.dirname(pack), { recursive: true });
  fs.writeFileSync(executable, "runtime");
  fs.writeFileSync(pack, "pack");
  for (const input of [stem, stem + ".app", executable]) {
    assert.deepEqual(packagedLaunch(input), { executable, pack, bytes: 11 });
  }
});

test("compact direct and packaged workers inherit verified transport without leaking it to V8", (t) => {
  const runtimeBin = path.join(workspace(t), "compact");
  fs.writeFileSync(runtimeBin + ".exe", "");
  assert.equal(resolveExecutablePath(runtimeBin, "win32"), runtimeBin + ".exe");
  for (const platform of ["darwin", "win32", "linux"]) {
    for (const directRuntime of [true, false]) {
      const compact = { runtimeKind: "compact", runtimeBin, directRuntime, platform };
      const defaults = resolveControlTransport({ ...compact, env: {} });
      assert.equal(defaults, platform === "linux" ? "socket" : "stdio");
      const controlTransport = resolveControlTransport({
        ...compact, env: {}, protocols: { testControlStdio: true, testControlSocket: false },
      });
      const env = buildHarnessEnv({ ...compact, controlTransport, extra: { OXREACT_CONTROL_STDIO: "0" } });
      assert.equal(env.OXREACT_CONTROL_STDIO, "1");
      assert.equal(env.OXREACT_RUNTIME_BIN, directRuntime ? env.OXREACT_COMPACT_BIN : undefined);
      const v8 = buildHarnessEnv({ ...compact, runtimeKind: "v8", extra: { OXREACT_CONTROL_STDIO: "1" } });
      assert.equal(v8.OXREACT_CONTROL_STDIO, undefined);
    }
  }
});

test("a worker deadline kills its descendants, preserves the last case and closes inherited pipes", { timeout: 15_000 }, async (t) => {
  const marker = path.join(workspace(t), "late");
  const code = `
    const { spawn } = require("node:child_process");
    const script = 'setTimeout(() => require("node:fs").writeFileSync(process.argv[1], "late"), 2000)';
    spawn(process.execPath, ["-e", script, process.argv[1]], { stdio: "inherit" });
    console.error("[case] pass prior.html");
    process.on("SIGTERM", () => {});
    setTimeout(() => {}, 6000);
  `;
  const res = await runCommand(process.execPath, ["-e", code, marker], { timeoutMs: 1000 });
  assert.equal(res.timedOut, true);
  assert.match(res.stderr, /prior.html/);
  assert.match(res.error, /timeout after 1000ms/);
  await delay(1600);
  assert.equal(fs.existsSync(marker), false);
});

test("no-progress guard and failed launch are distinct from a successful worker", { timeout: 10_000 }, async () => {
  const stalled = await runCommand(process.execPath, ["-e", "setTimeout(() => {}, 4000)"], {
    idleMs: 200, timeoutMs: 3000,
  });
  assert.equal(stalled.timedOut, true);
  assert.match(stalled.error, /no case progress/);
  const missing = await runCommand("oxreact-nonexistent-command", [], { timeoutMs: 1000 });
  assert.match(missing.error, /ENOENT/);
  assert.notEqual(missing.code, 0);
  const report = mergeWptUiShards({
    engine: "native", expectedIds: ["a.html"],
    shardReports: [{
      shard: { id: "s", subset: "uievents", cases: ["a.html"] }, exitCode: 1,
      report: { status: "passing", cases: [{ file: "a.html", pass: true, subtestsTotal: 1, subtestsPassed: 1 }] },
    }],
  });
  assert.equal(report.status, "failing");
  assert.equal(report.erroredShards[0].shard, "s");
});

test("CLI records an interrupted preflight before any lanes can pass", { timeout: 20_000 }, async (t) => {
  const out = workspace(t);
  const mock = path.join(out, "blocked.mjs");
  fs.writeFileSync(mock, "// SPDX-License-Identifier: MIT\nsetTimeout(() => {}, 12000);");
  const res = await runCommand(process.execPath, [
    "scripts/aot/matrix.mjs", "run", "--runtime", mock, "--oxreact-bin", mock,
    "--run-timeout-ms", "300", "--out", out, "--json",
  ], { timeoutMs: 12_000 });
  assert.equal(res.code, 1, res.stderr);
  const report = JSON.parse(res.stdout);
  assert.deepEqual(report, JSON.parse(fs.readFileSync(path.join(out, "report.json"))));
  assert.equal(report.gates.verdict, "fail");
  assert.equal(report.execution.partial, true);
  assert.match(report.execution.interrupted, /timeout after 300ms/);
  assert.match(fs.readFileSync(path.join(out, "summary.md"), "utf8"), /Partial run/);
  assert.equal(report.gates.promotionAllowed, false);
});

test("CLI reports a thrown lane and still executes subsequent shards, keeping JSON stdout clean", { timeout: 30_000 }, async (t) => {
  const out = workspace(t);
  const mock = path.join(out, "v8.mjs");
  fs.writeFileSync(mock, '// SPDX-License-Identifier: MIT\nconsole.log("oxreact-runtime 1.0 --test-control SOCKET");');
  const res = await runCommand(process.execPath, [
    "scripts/aot/matrix.mjs", "run", "--runtime", mock, "--oxreact-bin", mock, "--json",
    "--lanes", "react-inventory,wpt-ui", "--react-versions", "invalid",
    "--wpt-ui-engine", "node", "--wpt-filter", "inputevent-constructor", "--out", out,
  ], { timeoutMs: 20_000 });
  assert.equal(res.code, 1, res.stderr);
  const report = JSON.parse(res.stdout);
  assert.equal(report.lanes["react-inventory"].status, "failing");
  assert.equal(report.lanes["wpt-ui"].status, "passing", res.stderr);
  assert.match(res.stderr, /node\/uievents-shard-1-of-1/);
  assert.equal(report.gates.verdict, "fail");
  assert.equal(report.execution.steps.at(-1).code, 0);
});
