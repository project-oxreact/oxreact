// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { once } from "node:events";
import fs from "node:fs";
import { SourceMap } from "node:module";
import path from "node:path";
import test from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { Client } from "../../../crates/oxreact-js/tests/fixtures/cdp.mjs";
import { OxreactDriver } from "./oxreact-driver.mjs";

const root = fileURLToPath(new URL("../../../", import.meta.url));
const suffix = process.platform === "win32" ? ".exe" : "";
const cli = process.env.OXREACT_BIN ?? path.join(root, "target/debug/oxreact" + suffix);
const runtime =
  process.env.OXREACT_RUNTIME_BIN ?? path.join(root, "target/debug/oxreact-runtime" + suffix);
const authored = `globalThis.measured = function measured(n: number) {
  const local: number = n + 2;
  return local * 2;
};
`;
const generated = authored.replaceAll(": number", "");

async function until(read, description) {
  const end = Date.now() + 8000;
  while (Date.now() < end) {
    const result = await read();
    if (result) return result;
    await delay(20);
  }
  assert.fail(description);
}

async function targets(driver) {
  const endpoint = await until(
    () => driver.stderrText().match(/Inspector listening on (http:\/\/\S+)/)?.[1],
    "no discovery address"
  );
  return (await fetch(endpoint + "/json/list", { signal: AbortSignal.timeout(3000) })).json();
}

async function inspectApp(driver, dev) {
  const page = await until(
    async () => (await targets(driver)).find((t) => t.type === "page"),
    "no page target"
  );
  const client = await Client.open(page.webSocketDebuggerUrl);
  try {
    await client.call("Runtime.enable");
    await client.call("Debugger.enable");
    assert.equal(await client.eval("typeof measured"), "undefined");
    await client.call("Runtime.runIfWaitingForDebugger");
    const initial = await client.event("Debugger.paused");
    assert.equal(initial.reason, "Break on start");
    assert.equal(await client.eval("typeof measured"), "undefined");
    await client.call("Debugger.resume");
    const parsed = await client.event("Debugger.scriptParsed", (e) =>
      e.url.endsWith(dev ? "/app.ts" : "/app.js")
    );
    const raw = await (await fetch(new URL(parsed.sourceMapURL, parsed.url))).json();
    const map = new SourceMap(raw);
    const code = (await client.call("Debugger.getScriptSource", { scriptId: parsed.scriptId }))
      .scriptSource;
    // Find the generated return statement and check where DevTools maps the stop.
    const lineNumber = code.split("\n").findIndex((line) => line.includes("return local"));
    assert.ok(lineNumber >= 0);
    const bp = await client.call("Debugger.setBreakpointByUrl", { url: parsed.url, lineNumber });
    const calculation = client.eval("measured(19)");
    const stopped = await client.event("Debugger.paused");
    assert.ok(stopped.hitBreakpoints.includes(bp.breakpointId));
    const frame = stopped.callFrames[0];
    const location = map.findEntry(frame.location.lineNumber, frame.location.columnNumber);
    assert.match(location.originalSource, /app\.ts$/);
    assert.equal(location.originalLine + 1, 3);
    assert.equal(
      (
        await client.call("Debugger.evaluateOnCallFrame", {
          callFrameId: frame.callFrameId,
          expression: "local",
        })
      ).result.value,
      21
    );
    await client.call("Debugger.resume");
    assert.equal(await calculation, 42);
    await client.call("Debugger.removeBreakpoint", bp);

    await client.eval("console.warn('process fixture', { answer:42 }); 0");
    const log = await client.event(
      "Runtime.consoleAPICalled",
      (e) => e.args[0]?.value === "process fixture"
    );
    const props = await client.call("Runtime.getProperties", {
      objectId: log.args[1].objectId,
      ownProperties: true,
    });
    assert.equal(props.result.find((p) => p.name === "answer").value.value, 42);
    await client.eval("document.body.appendChild(document.createElement('iframe')); 0");
    const child = await client.event(
      "Runtime.executionContextCreated",
      (e) => e.context.name === "about:blank"
    );
    assert.equal(await client.eval("top !== window", child.context.id), true);
    await client.call("Profiler.enable");
    await client.call("Profiler.start");
    await client.eval(
      "function sampleWork() { for (const end=Date.now()+180; Date.now()<end;) measured(1); } sampleWork(); 0"
    );
    const { profile } = await client.call("Profiler.stop");
    assert.ok(
      profile.samples.length && profile.nodes.some((n) => n.callFrame.functionName === "sampleWork")
    );
    if (!dev) {
      await client.eval(
        "setTimeout(() => { globalThis.pending = Promise.reject(new Error('late process error')); }, 0); 0"
      );
      const error = (await client.event("Runtime.exceptionThrown")).exceptionDetails;
      assert.match(error.exception.description, /late process error/);
      await client.eval("setTimeout(() => pending.catch(() => {}), 0); 0");
      assert.equal((await client.event("Runtime.exceptionRevoked")).exceptionId, error.exceptionId);

      await client.eval(`globalThis.job = new Worker(URL.createObjectURL(new Blob(
        ["onmessage = () => { debugger; postMessage(42); }"], {type:"text/javascript"}))); 0`);
      const worker = await until(
        async () => (await targets(driver)).find((t) => t.type === "worker"),
        "no worker target"
      );
      const debugWorker = await Client.open(worker.webSocketDebuggerUrl);
      try {
        await debugWorker.call("Debugger.enable");
        await client.eval(
          "job.onmessage = e => { globalThis.workerAnswer = e.data; }; job.postMessage(1); 0"
        );
        await debugWorker.event("Debugger.paused");
        assert.equal(await client.eval("measured(19)"), 42);
        await debugWorker.call("Debugger.resume");
        await until(() => client.eval("globalThis.workerAnswer === 42"), "worker response");
        await client.eval("job.terminate(); 0");
        await debugWorker.closed;
      } finally {
        debugWorker.socket.close();
      }
    }
    if (dev) {
      await until(() => client.eval("globalThis.hotValue === 1"), "initial Vite module");
    }
  } finally {
    client.socket.close();
    await client.closed;
  }
  return page;
}

test(
  "the dev CLI and a packaged executable debug authored code over loopback",
  {
    skip: process.env.OXREACT_GPU_TESTS !== "1",
    timeout: 180_000,
  },
  async () => {
    // Vite resolves the app's installed dependencies through the workspace.
    const work = fs.mkdtempSync(path.join(root, "target/inspector-app-"));
    let driver;
    try {
      fs.writeFileSync(
        path.join(work, "package.json"),
        JSON.stringify({ name: "inspector-test", type: "module" })
      );
      fs.writeFileSync(
        path.join(work, "index.html"),
        '<body><script type="module" src="/app.ts"></script></body>'
      );
      fs.writeFileSync(path.join(work, "app.ts"), authored + '\nimport "./hot.ts";');
      const hot = path.join(work, "hot.ts");
      const writeHot = (version) =>
        fs.writeFileSync(
          hot,
          `globalThis.hotValue = ${version}; if (import.meta.hot) import.meta.hot.accept();`
        );
      writeHot(1);
      driver = await OxreactDriver.launch({
        binaryPath: cli,
        args: [
          "dev",
          work,
          "--runtime",
          runtime,
          "--work-dir",
          path.join(work, "handoff"),
          "--port",
          "0",
          "--inspect-brk=0",
        ],
        width: 160,
        height: 120,
      });
      await inspectApp(driver, true);
      writeHot(2);
      await until(() => driver.eval("globalThis.hotValue === 2"), "Vite replacement module");
      await driver.close();
      driver = null;

      const dist = path.join(work, "web");
      fs.mkdirSync(dist);
      fs.writeFileSync(
        path.join(dist, "index.html"),
        '<body><script type="module" src="/app.js"></script></body>'
      );
      fs.writeFileSync(path.join(dist, "app.js"), generated + "\n//# sourceMappingURL=app.js.map");
      fs.writeFileSync(
        path.join(dist, "app.js.map"),
        JSON.stringify({
          version: 3,
          names: [],
          sources: ["app.ts"],
          sourcesContent: [authored],
          mappings: "AAAA;AACA;AACA;AACA",
        })
      );
      const output = path.join(work, "debug-app");
      const pack = path.join(work, "app.oxpak");
      const build = [
        "build",
        work,
        "--no-installer",
        "--skip-app-build",
        "--dist",
        dist,
        "--runtime",
        runtime,
        "--out",
        output,
        "--oxpak-out",
        pack,
        "--include-sourcemaps",
      ];
      const app =
        process.platform === "darwin"
          ? path.join(output + ".app", "Contents/MacOS", "debug-app")
          : output + suffix;
      fs.writeFileSync(path.join(work, "extra.map"), "{}");
      fs.writeFileSync(
        path.join(work, "oxreact.config.json"),
        JSON.stringify({
          assets: [{ path: "/extra.map", file: "./extra.map" }],
        })
      );
      execFileSync(cli, build, { timeout: 60_000 });
      for (const flag of ["--inspect=0", "--inspect-brk=0"]) {
        const shipped = spawnSync(app, [flag], { encoding: "utf8", timeout: 5000 });
        assert.equal(shipped.status, 1, shipped.stderr);
        assert.match(shipped.stderr, /inspector disabled/);
        assert.doesNotMatch(shipped.stderr, /Inspector listening/);
      }
      const entries = () =>
        execFileSync(cli, ["inspect", "--dump-pack", pack], { encoding: "utf8", timeout: 5000 });
      assert.doesNotMatch(entries(), /(?:app\.js|extra)\.map/);
      execFileSync(cli, [...build, "--developer-hooks"], { timeout: 60_000 });
      assert.match(entries(), /app\.js\.map/);
      assert.match(entries(), /extra\.map/);
      driver = await OxreactDriver.launch({ binaryPath: app, width: 160, height: 120 });
      assert.equal(await driver.eval("measured(19)"), 42);
      assert.doesNotMatch(driver.stderrText(), /Inspector listening/);
      await driver.close();
      driver = await OxreactDriver.launch({
        binaryPath: app,
        args: ["--inspect-brk=0"],
        width: 160,
        height: 120,
      });
      // A startup pause can outlast the ordinary 12-second frame deadline.
      await delay(13_000);
      assert.equal((await driver.request("window.list")).windows[0].ready, false);
      const page = await inspectApp(driver, false);
      const reattached = await Client.open(page.webSocketDebuggerUrl);
      await reattached.call("Debugger.enable");
      void reattached.eval("debugger; 0").catch(() => {});
      await reattached.event("Debugger.paused");
      const exited = once(driver._child, "exit");
      await driver.request("app.quit", {}, 3000);
      assert.deepEqual(await exited, [0, null], driver.stderrText());
      await reattached.closed;
    } finally {
      await driver?.close();
      fs.rmSync(work, { recursive: true, force: true });
    }
  }
);

test(
  "a paused native window preserves input while a second window presents",
  {
    skip: process.env.OXREACT_WINDOW_TESTS !== "1",
    timeout: 45_000,
  },
  async () => {
    const pack = path.join(root, "crates/oxreact-host/tests/fixtures/runtime.oxpak");
    const driver = await OxreactDriver.launch({
      binaryPath: runtime,
      args: [pack, "--inspect=0"],
      headless: false,
      width: 160,
      height: 120,
    });
    try {
      const [primary] = await targets(driver);
      const client = await Client.open(primary.webSocketDebuggerUrl);
      await client.call("Debugger.enable");
      await client.eval(`const cover = document.createElement("button");
      cover.style.cssText = "position:fixed;inset:0;width:100%;height:100%";
      document.body.appendChild(cover);
      cover.focus();
      globalThis.sequence = [];
      for (const name of ["keydown","keyup","pointerdown","pointerup"]) addEventListener(name, e => sequence.push(e.type));
      0`);
      const { windowId } = await driver.request("window.open", { url: "/aux" });
      const auxiliary = await until(
        async () => (await targets(driver)).find((t) => t.id !== primary.id),
        "no second target"
      );
      const child = await Client.open(auxiliary.webSocketDebuggerUrl);
      await driver.request("frame.waitIdle", { frames: 2 });
      const pause = client.eval("debugger; 42");
      await client.event("Debugger.paused");
      for (const kind of ["down", "up"])
        await driver.request("input.key", { kind, key: "q", code: "KeyQ", modifiers: 0 });
      for (const kind of ["down", "up"])
        await driver.request("input.pointer", {
          kind,
          x: 18,
          y: 18,
          button: 0,
          buttons: kind === "down" ? 1 : 0,
          pointerId: 1,
          modifiers: 0,
        });
      assert.equal(await child.eval("document.body.dataset.answer = 42; 42"), 42);
      await driver.request("frame.waitIdle", { frames: 2 }, { windowId });
      await client.call("Debugger.resume");
      assert.equal(await pause, 42);
      await until(() => client.eval("sequence.length >= 4"), "queued input");
      assert.deepEqual(await client.eval("sequence"), ["keydown", "keyup", "pointerdown", "pointerup"]);
      await driver.nextPresented();
      await child.call("Debugger.enable");
      void child.eval("debugger; 0").catch(() => {});
      await child.event("Debugger.paused");
      assert.equal((await driver.request("window.requestClose", {}, { windowId })).closed, true);
      await child.closed;
      assert.deepEqual(
        (await targets(driver)).map((t) => t.id),
        [primary.id]
      );
      client.socket.close();
    } finally {
      await driver.close();
    }
  }
);
