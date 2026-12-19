// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { buildSync } from "esbuild";
import { symbolicate } from "../../scripts/aot/symbolicate.mjs";
import { resolveBuiltApp } from "../../scripts/aot/release-fixtures.mjs";

const bin = name => path.resolve("target/dist",name + (process.platform === "win32" ? ".exe" : ""));
const cli = bin("oxreact"), compact = bin("oxreact-compact");

test("out-of-scope frames never cause file reads", () => {
  const stack = ["https://other.invalid/e.js","/../e.js","//host/e.js","/%2e%2e/e.js","/C:/e.js","/missing.js"]
    .map(url => "    at f ("+url+":1:2)").join("\n");
  assert.equal(symbolicate(stack, ".", {files:{}}),stack);
});

test("packed stack locations survive a real rewrite and resolve to TypeScript", {
  skip:[cli,compact].every(file => fs.existsSync(file)) ? false : "requires dist binaries",
  timeout: 90_000,
}, t => {
  const dir = fs.mkdtempSync(path.resolve("target", "stack-"));
  t.after(() => fs.rmSync(dir,{recursive:true,force:true}));
  const web = path.join(dir,"dist");
  fs.writeFileSync(path.join(dir,"package.json"),JSON.stringify({name:"stack-test",version:"1.0.0"}));
  fs.writeFileSync(path.join(dir,"index.ts"),[
    "const answer: number = 2 * 3 * 7;",
    "function fail() {",
    "  throw new Error('mapped');",
    "}",
    "try { fail(); } catch (e) { globalThis.stack = [answer, e.stack]; }",
  ].join("\n"));
  buildSync({entryPoints:[path.join(dir,"index.ts")],format:"esm",sourcemap:"external",outfile:path.join(web,"entry.js")});
  fs.writeFileSync(path.join(web,"index.html"),'<script type="module" src="/entry.js"></script>');
  const env = {...process.env,OXREACT_AOT_DIR:path.join(dir,"report"),OXREACT_COMPACT_BIN:compact,XDG_DATA_HOME:path.join(dir,"data")};
  delete env.OXREACT_COMPACT_CATALOG;
  let first, report;
  for (const flag of ["--no-precalculation","--experimental-precalculation"]) {
    const out = path.join(dir,flag.slice(2));
    execFileSync(cli,["build",dir,"--skip-app-build","--no-installer","--developer-hooks","--runtime","compact",
      "--explain",flag,"--out",out],{env,timeout:25_000});
    report = JSON.parse(fs.readFileSync(path.join(env.OXREACT_AOT_DIR,"build-report.json")));
    assert.equal(report.passes.precalculation,flag === "--experimental-precalculation");
    const {executable} = resolveBuiltApp(out);
    const result = JSON.parse(execFileSync(executable,["--headless","--eval","globalThis.stack"],{env,timeout:15_000}));
    assert.equal(result.bytecodeManifest,true);
    const [answer,stack] = result.results[0];
    assert.equal(answer,42);
    first ??= stack;
    assert.equal(stack,first);
    const mapped = symbolicate(stack,web,report);
    assert.match(mapped,/index\.ts:3:\d+/);
    assert.match(mapped,/index\.ts:5:\d+/);
    assert.equal(symbolicate(stack.replaceAll("/entry.js","http://oxreact.invalid/entry.js?x=1"),web,report),mapped);
  }
  fs.appendFileSync(path.join(web,"entry.js.map")," ");
  assert.throws(() => symbolicate(first,web,report),/differs from the compiler report/);
});
