// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { execFileSync, spawn, spawnSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import { once } from "node:events";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { OxreactDriver } from "./oxreact-driver.mjs";

const root = fileURLToPath(new URL("../../../", import.meta.url));
const runtime =
  process.env.OXREACT_RUNTIME_BIN ??
  path.join(
    root,
    "target/debug",
    process.platform === "win32" ? "oxreact-runtime.exe" : "oxreact-runtime"
  );
const fixture = path.join(root, "crates/oxreact-host/tests/fixtures/runtime.oxpak");
const api = 'globalThis[Symbol.for("oxreact.native")].crashReporter';

test("the local crash store has no network feature dependencies", () => {
  const manifest = fs.readFileSync(path.join(root, "crates/oxreact-native/Cargo.toml"), "utf8");
  const features = JSON.parse(manifest.match(/^crash-reports\s*=\s*(\[.*\])/m)[1]);
  assert.deepEqual(features.sort(), ["dep:object", "dep:serde", "dep:serde_json", "dep:tempfile"]);
  for (const source of [
    "crates/oxreact-native/src/crash.rs",
    "crates/oxreact-js/src/crash.rs",
    "crates/oxreact-host/src/crash_monitor.rs",
    "crates/oxreact-host/src/crash_signal.rs",
  ]) {
    assert.doesNotMatch(
      fs.readFileSync(path.join(root, source), "utf8"),
      /\b(?:oxreact_net|reqwest|hyper|ureq)::|\b(?:TcpStream|TcpListener|UdpSocket)\b/,
      source
    );
  }
});

// Spawns the runtime binary, which only the jobs that set OXREACT_GPU_TESTS build.
test("an incompatible owner header is rejected before the helper opens its endpoint", { skip: process.env.OXREACT_GPU_TESTS !== "1" }, () => {
  const token = randomBytes(16).toString("hex");
  const base = process.platform === "win32" ? os.tmpdir() : "/tmp";
  const dir = path.join(base, `oxc-${token}`);
  fs.mkdirSync(dir, { mode: 0o700 });
  try {
    const input = JSON.stringify({
      peer: { protocol: 0, image: "old-build" },
      pid: process.pid, started_at: 0, directory: dir,
      app: { name: "fixture", identifier: "test.peer", version: null },
    }) + "\n";
    const run = spawnSync(runtime, ["--crash-monitor", token], {
      input, encoding: "utf8", timeout: 5000,
    });
    assert.ifError(run.error);
    assert.notEqual(run.status, 0);
    assert.match(run.stderr, /incompatible crash monitor protocol or image/);
    assert.deepEqual(fs.readdirSync(dir), []);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

async function query(driver, expression) {
  await driver.eval(
    `globalThis.crashReply = null; (${expression}).then(value => globalThis.crashReply = {value}, e => globalThis.crashReply = {error:String(e)}); 0`
  );
  for (let attempt = 0; attempt < 100; attempt++) {
    const reply = await driver.eval("crashReply");
    if (reply) {
      assert.equal(reply.error, undefined);
      return reply.value;
    }
    await delay(25);
  }
  assert.fail("crash reporter promise did not settle");
}

test(
  "a host with crash reporting navigates an iframe from its initial blank document",
  { skip: process.env.OXREACT_GPU_TESTS !== "1", timeout: 30000 },
  async () => {
    const driver = await OxreactDriver.launch({ binaryPath: runtime, args: [fixture] });
    try {
      assert.equal(await driver.eval(`typeof ${api}.pending`), "function");
      const child = await query(driver, `(async () => {
        const frame = document.createElement("iframe");
        frame.srcdoc = "<p id='result'>loaded</p>";
        const loaded = new Promise(resolve => frame.onload = resolve);
        document.body.appendChild(frame);
        const initialWindow = frame.contentWindow;
        await loaded;
        return [
          frame.contentDocument?.getElementById("result")?.textContent ?? null,
          frame.contentWindow === initialWindow,
        ];
      })()`);
      assert.deepEqual(child, ["loaded", true]);
      assert.equal(await driver.eval('Object.hasOwn(frames[0], Symbol.for("oxreact.native"))'), false);
    } finally {
      await driver.close();
    }
  }
);

test(
  "panics on runtime threads leave reports the next launch can read",
  {
    skip: process.env.OXREACT_GPU_TESTS !== "1",
    timeout: 120000,
  },
  async () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-crash-"));
    const launch = () =>
      OxreactDriver.launch({
        binaryPath: runtime,
        args: [fixture],
        width: 100,
        height: 80,
        env: { XDG_DATA_HOME: home },
      });
    let driver;
    try {
      driver = await launch();
      for (const thread of [
        "document",
        "main",
        "render",
        "worker-pool",
        "io",
        "web-worker",
        "native",
      ]) {
        await query(driver, `${api}.setExtra("channel","local")`);
        let route;
        if (thread === "document") {
          route = await driver.eval('history.pushState(null, "", "#first"); history.replaceState(null, "", "#review"); location.href');
        }
        if (thread === "web-worker") {
          await driver.eval(
            'globalThis.worker = new Worker(URL.createObjectURL(new Blob(["self.onmessage = () => {}"], {type:"text/javascript"}))); 0'
          );
        }
        const exited = once(driver._child, "exit", { signal: AbortSignal.timeout(15000) });
        void driver.request("crash.panic", { thread }, 3000).catch(() => {});
        assert.deepEqual(await exited, [101, null], thread);
        await driver.close();
        driver = await launch();
        const reports = await query(driver, `${api}.pending()`);
        assert.equal(reports.length, 1, thread);
        const [report] = reports;
        assert.equal(report.thread.kind, thread);
        assert.equal(report.kind, "panic");
        if (route) assert.equal(report.window.url, route);
        assert.equal(report.recovered, false);
        assert.equal(report.extra.channel, "local");
        assert.ok(report.backtrace.length);
        await query(driver, `${api}.acknowledge(${JSON.stringify(report.id)})`);
        assert.deepEqual(await query(driver, `${api}.pending()`), []);
      }
    } finally {
      await driver?.close();
      fs.rmSync(home, { recursive: true, force: true });
    }
  }
);

test(
  "a shipped app reads its reports while rejecting fault injection",
  {
    skip: process.env.OXREACT_WINDOW_TESTS !== "1",
    timeout: 90000,
  },
  async () => {
    const project = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-crash-app-"));
    const env = { ...process.env, XDG_DATA_HOME: path.join(project, "data") };
    const cli =
      process.env.OXREACT_BIN ??
      path.join(path.dirname(runtime), process.platform === "win32" ? "oxreact.exe" : "oxreact");
    const output = path.join(project, "reader");
    const pack = path.join(project, "reader.oxpak");
    const binary =
      process.platform === "darwin"
        ? output + ".app/Contents/MacOS/reader"
        : output + (process.platform === "win32" ? ".exe" : "");
    let driver, child;
    try {
      fs.mkdirSync(path.join(project, "dist"));
      fs.writeFileSync(
        path.join(project, "package.json"),
        JSON.stringify({ name: "crash-reader", version: "1.0.0" })
      );
      fs.writeFileSync(
        path.join(project, "dist/index.html"),
        '<body><script type="module" src="/app.js"></script>'
      );
      fs.writeFileSync(
        path.join(project, "dist/app.js"),
        `
      const reporter = ${api};
      reporter.pending().then(reports => reporter.acknowledge(reports.map(report => report.id)));
    `
      );
      const build = () =>
        execFileSync(
          cli,
          [
            "build",
            project,
            "--skip-app-build",
            "--no-installer",
            "--runtime",
            runtime,
            "--out",
            output,
            "--oxpak-out",
            pack,
          ],
          { timeout: 30000 }
        );
      build();
      const rejected = spawnSync(binary, ["--test-control", path.join(project, "disabled.sock")], {
        env,
        encoding: "utf8",
        timeout: 5000,
      });
      assert.equal(rejected.status, 1);
      assert.match(rejected.stderr, /test-control disabled/);
      const launch = () =>
        OxreactDriver.launch({ binaryPath: runtime, args: [pack], env, width: 100, height: 80 });
      driver = await launch();
      const directory = await query(driver, `${api}.directory()`);
      const crash = async () => {
        const exit = once(driver._child, "exit", { signal: AbortSignal.timeout(15000) });
        void driver.request("crash.panic", { thread: "main" }, 3000).catch(() => {});
        assert.deepEqual(await exit, [101, null]);
        await driver.close();
        driver = null;
      };
      await crash();
      assert.equal(fs.readdirSync(directory).filter((p) => p.endsWith(".json")).length, 1);
      child = spawn(binary, [], { env, stdio: "ignore" });
      for (let i = 0; i < 400 && fs.readdirSync(directory).some((p) => p.endsWith(".json")); i++)
        await delay(25);
      assert.deepEqual(fs.readdirSync(directory), []);
      const exit = once(child, "exit");
      child.kill();
      await exit;
      child = null;

      fs.writeFileSync(path.join(project, "oxreact.config.json"), '{"crashReports":false}');
      build();
      driver = await launch();
      assert.equal(await query(driver, `${api}.directory()`), null);
      await crash();
      assert.deepEqual(fs.readdirSync(directory), []);
    } finally {
      if (child && child.exitCode === null && child.signalCode === null) {
        const exit = once(child, "exit");
        child.kill();
        await exit;
      }
      await driver?.close();
      fs.rmSync(project, { recursive: true, force: true });
    }
  }
);

function exceptionStream(dump) {
  const count = dump.readUInt32LE(8);
  const directory = dump.readUInt32LE(12);
  for (let i = 0; i < count; i++) {
    const entry = directory + i * 12;
    if (dump.readUInt32LE(entry) === 6) return dump.readUInt32LE(entry + 8);
  }
  assert.fail("the minidump has no exception stream");
}

test(
  "the native crash monitor leaves a minidump the next launch can acknowledge",
  {
    skip: process.env.OXREACT_GPU_TESTS !== "1",
    timeout: 60000,
  },
  async () => {
    const home = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-native-crash-"));
    const launch = () =>
      OxreactDriver.launch({
        binaryPath: runtime,
        args: [fixture],
        env: { XDG_DATA_HOME: home },
        width: 100,
        height: 80,
      });
    let driver;
    try {
      driver = await launch();
      await driver.nextPresented();
      await query(driver, `${api}.setExtra("channel","test")`);
      const pid = driver._child.pid;
      if (process.platform === "darwin") {
        const previous = await macMonitor(pid);
        process.kill(previous.pid, "SIGTERM");
        await macMonitor(pid, previous.pid);
        assert.ok(!fs.existsSync(previous.endpoint), "old Mach helper endpoint was retired");
      }
      const exit = once(driver._child, "exit", { signal: AbortSignal.timeout(15000) });
      void driver.request("crash.signal", {}, 10000).catch(() => {});
      const [code, signal] = await exit;
      if (process.platform === "linux") assert.equal(signal, "SIGSEGV");
      else assert.ok(code !== 0 || signal);
      await driver.close();
      driver = await launch();
      const [report] = await query(driver, `${api}.pending()`);
      assert.equal(report.process.pid, pid);
      assert.equal(report.kind, process.platform === "linux" ? "signal" : "exception");
      assert.equal(report.extra.channel, "test");
      assert.equal(report.minidump, report.id + ".dmp");
      const directory = await query(driver, `${api}.directory()`);
      const file = path.join(directory, report.minidump);
      const dump = fs.readFileSync(file);
      console.log(`minidump bytes: ${dump.length}`);
      assert.ok(dump.length <= 64 * 1024 * 1024);
      if (process.platform === "win32") {
        // The header's Flags are the MINIDUMP_TYPE DbgHelp wrote. A small dump captures no process
        // memory: it can still carry flags that add context, such as MiniDumpWithAvxXStateContext
        // (0x200000, the AVX register state), which CI's Windows runner sets.
        const flags = dump.readBigUInt64LE(24);
        const memory = Object.entries({
          MiniDumpWithDataSegs: 0x1n,
          MiniDumpWithFullMemory: 0x2n,
          MiniDumpWithHandleData: 0x4n,
          MiniDumpScanMemory: 0x10n,
          MiniDumpWithIndirectlyReferencedMemory: 0x40n,
          MiniDumpWithProcessThreadData: 0x100n,
          MiniDumpWithPrivateReadWriteMemory: 0x200n,
          MiniDumpWithFullMemoryInfo: 0x800n,
          MiniDumpWithCodeSegs: 0x2000n,
          MiniDumpWithFullAuxiliaryState: 0x8000n,
          MiniDumpWithPrivateWriteCopyMemory: 0x10000n,
          MiniDumpWithTokenInformation: 0x40000n,
          MiniDumpWithModuleHeaders: 0x80000n,
          MiniDumpWithIptTrace: 0x400000n,
          MiniDumpScanInaccessiblePartialPages: 0x800000n,
        }).filter(([, bit]) => (flags & bit) !== 0n).map(([name]) => name);
        assert.deepEqual(memory, [], `minidump type 0x${flags.toString(16)} captures memory`);
      }
      assert.equal(dump.toString("ascii", 0, 4), "MDMP");
      const count = dump.readUInt32LE(8),
        table = dump.readUInt32LE(12);
      for (let i = 0; i < count; i++) {
        const entry = table + i * 12;
        if (process.platform === "linux") {
          assert.ok(![0x47670006, 0x47670007].includes(dump.readUInt32LE(entry)),
            "Linux dumps must omit LinuxCmdLine and LinuxEnviron");
        }
      }
      const exception = exceptionStream(dump);
      assert.ok(dump.readUInt32LE(exception));
      const expectedCode = { linux: 11, darwin: 5, win32: 0xc0000005 };
      assert.equal(dump.readUInt32LE(exception + 8), expectedCode[process.platform]);
      await query(driver, `${api}.acknowledge(${JSON.stringify(report.id)})`);
      assert.equal(fs.existsSync(file), false);
    } finally {
      await driver?.close();
      fs.rmSync(home, { recursive: true, force: true });
    }
  }
);

async function macMonitor(parent, previous = 0) {
  const deadline = Date.now() + 8000;
  while (Date.now() < deadline) {
    const rows = execFileSync("ps", ["-axo", "pid=,ppid=,command="], { encoding: "utf8", timeout: 2000 });
    for (const row of rows.split("\n")) {
      const child = row.match(/^\s*(\d+)\s+(\d+)\s+.* --crash-monitor ([0-9a-f]{32})$/);
      if (!child || Number(child[2]) !== parent || Number(child[1]) === previous) continue;
      const endpoint = `/tmp/oxc-${child[3]}`;
      if (fs.existsSync(path.join(endpoint, "server", "annotations.json"))) {
        return { pid: Number(child[1]), endpoint };
      }
    }
    await delay(25);
  }
  assert.fail("macOS helper did not finish registration");
}

async function findMonitor(pid, previous = null) {
  const until = Date.now() + 8000;
  while (Date.now() < until) {
    for (const thread of fs.readdirSync(`/proc/${pid}/task`)) {
      let children;
      try {
        children = fs.readFileSync(`/proc/${pid}/task/${thread}/children`, "utf8").trim();
      } catch (error) {
        if (error.code === "ENOENT") continue;
        throw error;
      }
      for (const child of children.split(" ").filter(Boolean)) {
        let argv;
        try {
          argv = fs.readFileSync(`/proc/${child}/cmdline`, "utf8").split("\0");
        } catch (error) {
          if (error.code === "ENOENT") continue;
          throw error;
        }
        if (argv[1] !== "--crash-monitor" || !/^[0-9a-f]{32}$/.test(argv[2]) || child === previous) continue;
        const endpoint = `/tmp/oxc-${argv[2]}`;
        if (fs.existsSync(path.join(endpoint, "server", "annotations.json"))) return { child, endpoint };
      }
    }
    await delay(30);
  }
  assert.fail("the window did not acquire a live monitor");
}

test("the runtime reaps and replaces a lost native monitor", {
  skip: process.platform !== "linux" || process.env.OXREACT_GPU_TESTS !== "1",
  timeout: 30000,
}, async () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-monitor-replace-"));
  const install = fs.mkdtempSync(path.join(path.dirname(runtime), ".monitor-update-"));
  const executable = path.join(install, "runtime");
  fs.linkSync(runtime, executable);
  const launch = () => OxreactDriver.launch({
    binaryPath: executable, args: [fixture], env: { XDG_DATA_HOME: home }, width: 100, height: 80,
  });
  let driver = await launch();
  const pid = driver._child.pid;

  try {
    await driver.nextPresented();
    await query(driver, `${api}.setExtra("channel","replacement-test")`);
    const old = await findMonitor(pid);
    fs.copyFileSync(process.execPath, path.join(install, "update"));
    fs.renameSync(path.join(install, "update"), executable);
    process.kill(Number(old.child), "SIGTERM");
    const next = await findMonitor(pid, old.child);
    assert.ok(!fs.existsSync(`/proc/${old.child}`), "previous helper was reaped");
    assert.ok(!fs.existsSync(old.endpoint), "previous endpoint was removed");
    const extra = JSON.parse(fs.readFileSync(path.join(next.endpoint, "server", "annotations.json"), "utf8"));
    assert.equal(extra.channel, "replacement-test");
    const exit = once(driver._child, "exit", { signal: AbortSignal.timeout(10000) });
    void driver.request("crash.signal", {}, 8000).catch(() => {});
    const [, signal] = await exit;
    assert.equal(signal, "SIGSEGV");
    await driver.close();
    fs.unlinkSync(executable);
    fs.linkSync(runtime, executable);
    driver = await launch();
    const [report] = await query(driver, `${api}.pending()`);
    assert.equal(report.process.pid, pid);
    assert.equal(report.minidump, report.id + ".dmp");
    const directory = await query(driver, `${api}.directory()`);
    const bytes = fs.statSync(path.join(directory, report.minidump)).size;
    console.log(`minidump bytes: ${bytes}`);
    assert.ok(bytes > 0 && bytes <= 64 * 1024 * 1024);
  } finally {
    await driver.close();
    fs.rmSync(install, { recursive: true, force: true });
    fs.rmSync(home, { recursive: true, force: true });
  }
});

// The kernel blocks the handled signals on the thread inside the trampoline.
// With the helper paused, each signal must enter a different thread.
function handlingSegv(pid) {
  const tids = new Set();
  const segvMask = 1n << BigInt(os.constants.signals.SIGSEGV - 1);
  for (const tid of fs.readdirSync(`/proc/${pid}/task`)) {
    try {
      const status = fs.readFileSync(`/proc/${pid}/task/${tid}/status`, "utf8");
      const mask = BigInt("0x" + status.match(/^SigBlk:\s+(\w+)/m)[1]);
      if ((mask & segvMask) !== 0n) tids.add(Number(tid));
    } catch (error) {
      if (error.code !== "ENOENT") throw error;
    }
  }
  return tids;
}

async function waitForFaultThread(pid, previous) {
  const until = performance.now() + 1500;
  while (performance.now() < until) {
    const tid = [...handlingSegv(pid)].find(tid => !previous.has(tid));
    if (tid !== undefined) return tid;
    await delay(5);
  }
  assert.fail("the signal did not enter a new thread");
}

test("two faulting Linux threads preserve the first thread's minidump", {
  skip: process.platform !== "linux" || process.env.OXREACT_GPU_TESTS !== "1",
  timeout: 30000,
}, async () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-two-faults-"));
  let driver, stopped;
  try {
    driver = await OxreactDriver.launch({
      binaryPath: runtime, args: [fixture], env: { XDG_DATA_HOME: home }, width: 100, height: 80,
    });
    await driver.nextPresented();
    const directory = await query(driver, `${api}.directory()`);
    const pid = driver._child.pid;
    const monitor = await findMonitor(pid);
    const prior = handlingSegv(pid);
    const exit = once(driver._child, "exit", { signal: AbortSignal.timeout(12000) });
    process.kill(Number(monitor.child), "SIGSTOP");
    stopped = Number(monitor.child);
    const stopBy = performance.now() + 2000;
    while (!/^State:\s+T/m.test(fs.readFileSync(`/proc/${stopped}/status`, "utf8"))) {
      assert.ok(performance.now() < stopBy, "the helper did not stop");
      await delay(5);
    }
    // crash.signal waits until the handler is installed before raising SIGSEGV.
    void driver.request("crash.signal", {}, 5000).catch(() => {});
    const first = await waitForFaultThread(pid, prior);
    prior.add(first);
    process.kill(pid, "SIGSEGV");
    await waitForFaultThread(pid, prior);
    process.kill(stopped, "SIGCONT");
    stopped = null;
    assert.equal((await exit)[1], "SIGSEGV");
    const indexes = fs.readdirSync(directory).filter(name => name.endsWith(".json"));
    assert.equal(indexes.length, 1);
    const report = JSON.parse(fs.readFileSync(path.join(directory, indexes[0]), "utf8"));
    assert.equal(report.process.pid, pid);
    const dump = fs.readFileSync(path.join(directory, report.minidump));
    console.log(`minidump bytes: ${dump.length}`);
    assert.equal(dump.readUInt32LE(exceptionStream(dump)), first);
  } finally {
    if (stopped) {
      try { process.kill(stopped, "SIGCONT"); } catch (e) { if (e.code !== "ESRCH") throw e; }
    }
    await driver?.close();
    fs.rmSync(home, { recursive: true, force: true });
  }
});
