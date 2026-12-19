// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";

import { parseRuntimeTrace } from "../../../scripts/aot/audit-parse.mjs";
import { verifyRawCapture } from "../../../scripts/aot/audit-raw.mjs";
import { assertProcessTree, finalizeTrace } from "../../../scripts/aot/loads-common.mjs";
import { parseLoads } from "../../../scripts/aot/loads-linux.mjs";
import {
  buildMacTraceFromCapture,
  collect as collectMac,
  parseDyldLine,
  parseDyldOutput,
} from "../../../scripts/aot/loads-macos.mjs";
import {
  buildWindowsTraceFromCapture,
  collect as collectWindows,
} from "../../../scripts/aot/loads-windows.mjs";

import { makeTempDir, writeElf, writeText } from "./fixtures.mjs";

function temp(t, prefix = "oxreact-collector-") {
  const dir = makeTempDir(prefix);
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  return dir;
}

test("Linux parser accounts for helper processes when capture mode is enabled", () => {
  const node = fs.realpathSync(process.execPath);
  const log = [
    `100 execve("${node}", ["app"], 0x0) = 0`,
    "100 clone(flags=CLONE_VM|SIGCHLD) = 101",
    `101 execve("${node}", ["helper"], 0x0) = 0`,
    "101 +++ exited with 3 +++",
    "100 +++ exited with 0 +++",
  ].join("\n") + "\n";
  assert.throws(() => parseLoads(log, node, node), /helper/);
  const trace = parseLoads(log, node, node, { helperPolicy: "capture", command: [node, "--app"] });
  assert.equal(trace.platform, "linux");
  assert.equal(trace.complete, true);
  assert.equal(trace.processes.length, 2);
  assert.equal(trace.processes[0].pid, 100);
  assert.equal(trace.processes[1].pid, 101);
  assert.equal(trace.processes[1].ppid, 100);
  assert.equal(trace.processes[1].exitCode, 3);
  assert.match(trace.processes[0].sha256, /^[0-9a-f]{64}$/);
  assert.match(trace.processes[1].sha256, /^[0-9a-f]{64}$/);
  assert.equal(trace.collector.name, "loads-linux");
  assert.equal(trace.collector.mechanism, "strace");
  assert.equal(trace.collector.helperAccounting, "strace-follow-forks");
  assert.deepEqual(trace.collector.command, [node, "--app"]);
  assert.equal(trace.collector.exitCode, 0);
  assert.equal(trace.collector.timedOut, false);
  assert.throws(
    () => parseLoads(log.replace("101 execve", "202 execve"), node, node, { helperPolicy: "capture" }),
    /unknown process\/thread/,
  );
  assert.throws(
    () => parseLoads(`100 execve("${node}", ["app"], 0x0) = 0\n100 +++ killed by SIGKILL +++\n`, node, node),
    /unsupported process termination/,
  );
});

test("macOS dyld output parser attributes library lines to PIDs and rejects malformed lines", () => {
  assert.deepEqual(parseDyldLine("dyld[123]: <0x100> /usr/lib/libSystem.B.dylib"), {
    pid: 123,
    path: "/usr/lib/libSystem.B.dylib",
  });
  assert.deepEqual(parseDyldLine("dyld[456]: loaded: <0x1> /opt/app/libfoo.dylib"), {
    pid: 456,
    path: "/opt/app/libfoo.dylib",
  });
  assert.deepEqual(parseDyldLine("dyld: loaded: /System/lib/libx.dylib"), {
    pid: null,
    path: "/System/lib/libx.dylib",
  });
  assert.equal(parseDyldLine("dyld[9]: warning: something"), null);
  assert.equal(parseDyldLine("ordinary application stderr"), null);

  const parsed = parseDyldOutput(
    [
      "dyld[100]: <0x1> /usr/lib/libSystem.B.dylib",
      "dyld[100]: <0x1> /usr/lib/libSystem.B.dylib",
      "dyld[101]: <0x2> /opt/app/libHelper.dylib",
      "application output",
    ].join("\n"),
  );
  assert.deepEqual([...parsed.keys()].sort(), [100, 101]);
  assert.deepEqual([...parsed.get(100)], ["/usr/lib/libSystem.B.dylib"]);
  const legacy = parseDyldOutput("dyld: loaded: /usr/lib/libSystem.B.dylib\n", 77);
  assert.deepEqual([...legacy.get(77)], ["/usr/lib/libSystem.B.dylib"]);
  assert.throws(() => parseDyldOutput("dyld: loaded: /usr/lib/libSystem.B.dylib\n"), /no process id/);
});

test("macOS capture builder accounts for helper libraries and fails closed on unverifiable pids", (t) => {
  const dir = temp(t);
  const root = writeElf(path.join(dir, "root"));
  const helper = writeElf(path.join(dir, "helper"));
  const lib = writeElf(path.join(dir, "libx.dylib"));
  const capture = {
    rootPid: 10,
    exitCode: 0,
    timedOut: false,
    command: [root, "--test"],
    processes: [
      { pid: 10, ppid: 0, exe: root, exitCode: 0 },
      { pid: 11, ppid: 10, exe: helper, exitCode: null },
    ],
    librariesByPid: {
      10: [lib],
      11: [lib],
    },
  };
  const trace = buildMacTraceFromCapture(capture);
  assert.equal(trace.platform, "macos");
  assert.equal(trace.collector.name, "loads-macos");
  assert.equal(trace.collector.mechanism, "dyld-print-libraries+ps-process-poll");
  assert.equal(trace.collector.helperAccounting, "process-tree-poll");
  assert.equal(trace.processes.length, 2);
  assert.equal(trace.processes[0].pid, 10);
  assert.equal(trace.processes[1].pid, 11);
  assert.equal(trace.processes[1].ppid, 10);
  assert.equal(trace.processes[1].exitCode, null);
  assert.match(trace.processes[1].sha256, /^[0-9a-f]{64}$/);
  assert.equal(trace.processes[1].loaded[0].sha256, trace.processes[0].loaded[0].sha256);

  assert.throws(
    () => buildMacTraceFromCapture({ ...capture, librariesByPid: { 10: [lib], 999: [lib] } }),
    /never observed/,
  );
  assert.throws(() => buildMacTraceFromCapture({ ...capture, timedOut: true }), /timed out/);
  assert.throws(() => buildMacTraceFromCapture({ ...capture, exitCode: 9 }), /exited with code 9/);
  assert.throws(
    () => buildMacTraceFromCapture({
      ...capture,
      processes: [{ pid: 10, ppid: 0, exe: root, exitCode: 0 }, { pid: 11, ppid: 999, exe: helper, exitCode: null }],
    }),
    /missing parent/,
  );
});

test("Windows capture builder requires module lists for every process and rejects failed captures", (t) => {
  const dir = temp(t);
  const root = writeElf(path.join(dir, "root.exe"));
  const helper = writeElf(path.join(dir, "helper.exe"));
  const lib = writeElf(path.join(dir, "system.dll"));
  const capture = {
    rootPid: 20,
    rootExitCode: 0,
    timedOut: false,
    error: null,
    command: [root],
    processes: [
      { pid: 20, ppid: 0, exe: root, exitCode: 0 },
      { pid: 21, ppid: 20, exe: helper, exitCode: null },
    ],
    modules: {
      20: [lib],
      21: [lib],
    },
  };
  for (const command of [[], [""], [root, 42], [root, "a\0b"]]) {
    assert.throws(() => buildWindowsTraceFromCapture({ ...capture, command }), /command must/);
  }
  const command = [root, "", "a b"];
  const trace = buildWindowsTraceFromCapture({ ...capture, command });
  assert.deepEqual(trace.collector.command, command);
  const file = path.join(dir, "trace.json");
  fs.writeFileSync(file, JSON.stringify(trace));
  assert.deepEqual(parseRuntimeTrace(file).collector.command, command);
  assert.equal(trace.platform, "windows");
  assert.equal(trace.collector.name, "loads-windows");
  assert.equal(trace.collector.mechanism, "powershell-cim-module-poll");
  assert.equal(trace.collector.helperAccounting, "process-tree-poll");
  assert.equal(trace.processes.length, 2);
  assert.equal(trace.processes[1].ppid, 20);
  assert.match(trace.processes[0].sha256, /^[0-9a-f]{64}$/);
  assert.equal(trace.processes[0].loaded[0].sha256, trace.processes[1].loaded[0].sha256);

  assert.throws(
    () => buildWindowsTraceFromCapture({ ...capture, modules: { 20: [lib] } }),
    /missing the loaded module list for process 21/,
  );
  assert.throws(() => buildWindowsTraceFromCapture({ ...capture, error: "boom" }), /boom/);
  assert.throws(() => buildWindowsTraceFromCapture({ ...capture, timedOut: true }), /timed out/);
  assert.throws(() => buildWindowsTraceFromCapture({ ...capture, rootExitCode: 4 }), /exited with code 4/);
  assert.throws(
    () => buildWindowsTraceFromCapture({ ...capture, modules: { 20: [lib], 21: [path.join(dir, "gone.dll")] } }),
    /does not exist|missing/,
  );
});

test("collectors refuse wrong hosts and common tree validation rejects incomplete trees", async (t) => {
  const dir = temp(t);
  const app = writeElf(path.join(dir, "app"));
  if (process.platform !== "darwin") {
    await assert.rejects(() => collectMac(path.join(dir, "trace.json"), app, []), /only supported on macOS/);
  }
  if (process.platform !== "win32") {
    assert.throws(() => collectWindows(path.join(dir, "trace.json"), app, []), /only supported on Windows/);
  }
  assert.throws(() => assertProcessTree([{ pid: 1, ppid: 0 }], 2), /missing root/);
  assert.throws(() => assertProcessTree([{ pid: 1, ppid: 0 }, { pid: 2, ppid: 3 }], 1), /missing parent/);
  assert.throws(() => assertProcessTree([{ pid: 1, ppid: 0 }, { pid: 2, ppid: 1 }, { pid: 1, ppid: 0 }], 1), /duplicate pid/);
  assert.throws(() => assertProcessTree([{ pid: 1, ppid: 0 }, { pid: 2, ppid: 2 }], 1), /own parent/);
  assert.throws(
    () => finalizeTrace({
      platform: "linux",
      rootPid: 1,
      command: [app],
      exitCode: 0,
      processes: [
        { pid: 1, ppid: 0, exe: app, state: "exited", exitCode: 0, loaded: [{ path: path.join(dir, "missing.so"), kind: "library" }] },
      ],
    }),
    /does not exist|missing/,
  );
  const scriptError = writeText(path.join(dir, "capture.json"), "{not json");
  assert.ok(fs.existsSync(scriptError));
});

test("Windows supervisor preserves arguments and accounts for a helper process", {
  skip: process.platform !== "win32", timeout: 45_000,
}, t => {
  const dir = temp(t);
  const observed = path.join(dir, "received arguments.json");
  const args = ["--pack", "fixture path with spaces", "", 'a"b', "ends in slash \\"];
  const code = 'const fs=require("fs"); const {spawn}=require("child_process"); ' +
    'fs.writeFileSync(process.argv[1], JSON.stringify(process.argv.slice(2))); ' +
    'spawn(process.execPath, ["-e", "setTimeout(() => {}, 700)"], { stdio: "ignore" }); ' +
    'setTimeout(() => {}, 1600)';
  const tracePath = path.join(dir, "trace.json");
  const trace = collectWindows(tracePath, process.execPath,
    ["-e", code, "--", observed, ...args], { timeoutSeconds: 10 });
  assert.deepEqual(JSON.parse(fs.readFileSync(observed)), args);
  assert.equal(trace.collector.version, "2");
  assert.ok(trace.processes.some(proc => proc.loaded.length > 0));
  const helpers = trace.processes.filter(proc => proc.pid !== trace.rootPid);
  assert.ok(helpers.length >= 1, "expected the spawned helper to be accounted for");
  assert.ok(helpers.every(proc => proc.ppid === trace.rootPid));
  assert.ok(helpers.every(proc => proc.loaded.length > 0));
  assert.equal(trace.collector.accounting.helpers, helpers.length);
  assert.equal(trace.collector.accounting.processes, trace.processes.length);
  const parsed = parseRuntimeTrace(tracePath);
  const raw = verifyRawCapture(parsed, tracePath);
  assert.equal(raw.verified, true);
  assert.equal(raw.format, "windows-capture");
});

test("macOS collector accounts for a helper process and binds the dyld log", {
  skip: process.platform !== "darwin",
  timeout: 60_000,
}, async t => {
  const dir = temp(t);
  const tracePath = path.join(dir, "trace.json");
  // Protected system binaries strip DYLD_* from their environment. Build
  // a local executable for both processes, just like the audited runtime.
  const helper = path.join(dir, "helper");
  execFileSync("rustc", ["-", "-o", helper], {
    timeout: 30_000,
    input: `fn main() {
      if std::env::args().len() == 1 {
        let status = std::process::Command::new(std::env::current_exe().unwrap())
            .arg("child").status().unwrap();
        assert!(status.success());
      } else {
        std::thread::sleep(std::time::Duration::from_millis(900));
      }
    }`,
  });
  const trace = await collectMac(tracePath, helper, [], { timeoutSeconds: 15 });
  assert.equal(trace.collector.version, "2");
  const helpers = trace.processes.filter(proc => proc.pid !== trace.rootPid);
  assert.ok(helpers.length >= 1, "expected the spawned sleep helper to be accounted for");
  assert.ok(helpers.every(proc => proc.ppid === trace.rootPid));
  assert.ok(helpers.every(proc => proc.loaded.length > 0));
  assert.equal(trace.collector.accounting.helpers, helpers.length);
  assert.equal(trace.collector.accounting.processes, trace.processes.length);
  const parsed = parseRuntimeTrace(tracePath);
  const raw = verifyRawCapture(parsed, tracePath);
  assert.equal(raw.verified, true);
  assert.equal(raw.format, "dyld-log");
});
