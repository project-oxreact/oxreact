// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { OxreactDriver } from "../compat/src/oxreact-driver.mjs";
import { resolveBuiltApp } from "../../scripts/aot/release-fixtures.mjs";

const exe = name => path.resolve("target/dist", name + (process.platform === "win32" ? ".exe" : ""));
const cli = exe("oxreact");
const compact = process.env.OXREACT_COMPACT_BIN ?? exe("oxreact-compact");
test("inherited pipes require an exclusive control channel", async () => {
  for (const options of [{ headless:false, socketPath:"path" }, {socketPath:"-"}]) {
    await assert.rejects(OxreactDriver.launch({ ...options, binaryPath:compact, stdioControl:true }), /combined with a socket path/);
  }
});

test("packaged compact control uses the child pipes and closes after quit or EOF", {
  skip: [cli, compact].every(file => fs.existsSync(file)) ? false : "requires dist CLI and compact",
  timeout: 120_000,
}, async t => {
  const root = fs.mkdtempSync(path.resolve("target", "stdio-"));
  t.after(() => fs.rmSync(root, {recursive:true,force:true}));
  const web = path.join(root, "dist");
  fs.mkdirSync(web);
  fs.writeFileSync(path.join(root,"package.json"), JSON.stringify({name:"pipe-test",version:"1.0.0"}));
  fs.writeFileSync(path.join(web,"index.html"), '<!doctype html><button id="go">Start</button><script type="module" src="/entry.js"></script>');
  fs.writeFileSync(path.join(web,"entry.js"), "const b=document.getElementById('go'); b.onclick=()=>{b.textContent='Ready'};");
  const env = {...process.env, OXREACT_COMPACT_BIN:compact, OXREACT_AOT_DIR:path.join(root,"report"), XDG_DATA_HOME:path.join(root,"data")};
  delete env.OXREACT_COMPACT_CATALOG;
  for (const enabled of [false,true]) {
    const out = path.join(root,enabled ? "preview" : "sealed");
    const build = spawnSync(cli, ["build",root,"--skip-app-build","--no-installer","--runtime","compact",
      ...(enabled ? ["--developer-hooks"] : []),"--out",out],{env,timeout:30_000,encoding:"utf8"});
    assert.equal(build.status,0,build.stderr);
    const {executable} = resolveBuiltApp(out);
    const probe = spawnSync(executable, ["--headless","--test-control","-"],{
      input:'broken\n{"jsonrpc":"2.0","method":"dom.eval","params":{"script":"1+2"},"id":7}\n',
      encoding:"utf8",env,timeout:15_000,
    });
    if (!enabled) {
      assert.notEqual(probe.status,0);
      assert.match(probe.stderr,/developer hooks disabled/);
      const windowed = spawnSync(executable, ["--test-control","-"], {input:"",encoding:"utf8",env,timeout:15_000});
      assert.notEqual(windowed.status,0);
      assert.match(windowed.stderr,/developer hooks disabled/);
      continue;
    }
    assert.equal(probe.status,0,probe.stderr);
    const lines = probe.stdout.trim().split("\n").map(s=>JSON.parse(s));
    assert.equal(lines.length,2);
    assert.equal(lines[0].error.code,-32700);
    assert.equal(lines[1].id,7);
    assert.equal(lines[1].result.value,3);
    const driver = await OxreactDriver.launch({ binaryPath:executable, env, stdioControl:true, headless:true, timeoutMs:15_000 });
    try {
      await driver.waitForSelector("#go");
      await driver.click("#go");
      await driver.nextPresented();
      assert.equal(await driver.eval("document.querySelector('#go').textContent"),"Ready");
      assert.match(JSON.stringify(await driver.accessibilityTree()),/Ready/);
      assert.equal((await driver.screenshot()).subarray(1,4).toString(),"PNG");
    } finally { await driver.close(); }
    assert.equal(driver._child.exitCode,0,driver._stderrRef());
    if (process.env.OXREACT_TEST_WINDOWED_PIPE === "1") {
      const windowed = await OxreactDriver.launch({
        binaryPath:executable, env:{...env, OXREACT_REPORT_REFRESH:"1"}, stdioControl:true,
        headless:false, width:640, height:480, timeoutMs:30_000,
      });
      try {
        await windowed.waitForSelector("#go");
        await windowed.click("#go");
        const frame = await windowed.nextPresented();
        assert.ok(frame.frameId > 0);
        assert.equal(await windowed.eval("document.querySelector('#go').textContent"),"Ready");
        assert.match(windowed.stderrText(), /^oxreact-display [0-9]+ mHz/m);
      } finally { await windowed.close(); }
      assert.equal(windowed._child.exitCode,0,windowed._stderrRef());
    }
  }
});
