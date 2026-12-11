// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { once } from "node:events";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { setTimeout as delay } from "node:timers/promises";
import { fileURLToPath } from "node:url";
import { OxreactDriver } from "./oxreact-driver.mjs";

const root = fileURLToPath(new URL("../../../", import.meta.url));
const runtime = process.env.OXREACT_RUNTIME_BIN ?? path.join(root, "target/debug", process.platform === "win32" ? "oxreact-runtime.exe" : "oxreact-runtime");
const fixture = path.join(root, "crates/oxreact-host/tests/fixtures/runtime.oxpak");
const api = 'globalThis[Symbol.for("oxreact.native")].crashReporter';

async function query(driver, expression) {
  await driver.eval(`globalThis.crashReply = null; (${expression}).then(value => globalThis.crashReply = {value}, e => globalThis.crashReply = {error:String(e)}); 0`);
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

test("panics on runtime threads leave reports the next launch can read", {
  skip: process.env.OXREACT_GPU_TESTS !== "1", timeout: 120000,
}, async () => {
  const home = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-crash-"));
  const launch = () => OxreactDriver.launch({ binaryPath: runtime, args: [fixture], width: 100, height: 80, env: {XDG_DATA_HOME:home} });
  let driver;
  try {
    driver = await launch();
    for (const thread of ["document", "main", "render", "worker-pool", "io", "web-worker", "native"]) {
      await query(driver,`${api}.setExtra("channel","local")`);
      if (thread === "web-worker") {
        await driver.eval('globalThis.worker = new Worker(URL.createObjectURL(new Blob(["self.onmessage = () => {}"], {type:"text/javascript"}))); 0');
      }
      const exited = once(driver._child, "exit");
      void driver.request("crash.panic", {thread}, 3000).catch(() => {});
      assert.deepEqual(await exited, [101, null],thread);
      await driver.close();
      driver = await launch();
      const reports = await query(driver,`${api}.pending()`);
      assert.equal(reports.length, 1,thread);
      const [report] = reports;
      assert.equal(report.thread.kind, thread);
      assert.equal(report.kind, "panic");
      assert.equal(report.recovered, false);
      assert.equal(report.extra.channel, "local");
      assert.ok(report.backtrace.length);
      await query(driver,`${api}.acknowledge(${JSON.stringify(report.id)})`);
      assert.deepEqual(await query(driver,`${api}.pending()`), []);
    }
  } finally {
    await driver?.close();
    fs.rmSync(home, {recursive:true,force:true});
  }
});
