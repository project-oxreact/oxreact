// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";
import { buildSync } from "esbuild";
import { resolveBuiltApp } from "../../scripts/aot/release-fixtures.mjs";

const exe = name => path.resolve("target/dist", name + (process.platform === "win32" ? ".exe" : ""));
const cli = exe("oxreact");
const compact = exe("oxreact-compact");
const native = exe("oxreact-roots-app");
const available = [cli, compact, native].every(file => fs.existsSync(file));
const read = file => fs.readFileSync(file, "utf8");

test("compiled-root selection uses a complete app proof and retains React on rejection", {
  timeout: 140_000, skip: available ? false : "requires CLI, compact and native root dist templates",
}, t => {
  const dir = fs.mkdtempSync(path.resolve("target", "root-choice-"));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const project = path.join(dir, "counter");
  fs.cpSync(path.resolve("tests/aot/roots/fixtures/counter"), project, { recursive: true });
  fs.writeFileSync(path.join(project, "package.json"), JSON.stringify({ name:"root-test", version:"1.0.0" }));
  const env = {
    ...process.env, XDG_DATA_HOME:path.join(dir, "data"), OXREACT_AOT_DIR:dir,
    OXREACT_ROOTS_BIN:native, OXREACT_COMPACT_BIN:compact,
  };
  delete env.OXREACT_COMPACT_CATALOG;
  const run = (file, args) => execFileSync(file, args, {
    encoding:"utf8", timeout:40_000, env, stdio:["ignore","pipe","pipe"],
  });
  const args = ["build", project, "--runtime", "compact", "--experimental-compiled-roots",
    "--no-installer", "--explain", "--skip-app-build", "--developer-hooks"];
  const report = () => JSON.parse(read(path.join(dir, "build-report.json")));
  assert.throws(() => run(cli, args.slice(0,-1)), /developer-hooks/);
  const out = path.join(dir, "counter-native");
  env.OXREACT_ROOTS_BIN = compact;
  assert.throws(() => run(cli, [...args, "--out", out]), /incompatible compiled-root/);
  env.OXREACT_ROOTS_BIN = native;
  run(cli, [...args, "--out", out]);
  assert.equal(report().compiledRoots.eligible, true);
  assert.equal(report().selectedRuntime.execution, "compiled-root");
  const script = path.join(project, "script.json");
  const replay = JSON.parse(run(resolveBuiltApp(out).executable, ["--headless","--script",script]));
  const clicks = replay.trace.checkpoints.find(c => c.name === "two-rapid-clicks");
  assert.match(clicks.html, /Count is 2/);
  // Unknown effects make the same app ineligible. Its web build must
  // execute all effects and continue handling React updates normally.
  fs.appendFileSync(path.join(project, "main.tsx"), "\nglobalThis.extra = 42;\n");
  const dist = path.join(project, "dist");
  buildSync({entryPoints:[path.join(project,"main.tsx")], outdir:dist, jsx:"automatic",
    format:"esm", bundle:true, define:{"process.env.NODE_ENV":'"production"'}});
  fs.writeFileSync(path.join(dist,"index.html"),read(path.join(project,"index.html"))
    .replace("./main.tsx","./main.js").replace("</head>",'<link rel="stylesheet" href="./main.css"></head>'));
  const fallback = path.join(dir,"counter-compatible");
  run(cli,[...args,"--out",fallback]);
  assert.equal(report().compiledRoots.eligible,false);
  assert.equal(report().selectedRuntime.descriptor.engine,"quickjs-ng");
  const steps = path.join(dir, "steps.json");
  fs.writeFileSync(steps,JSON.stringify([{wait:150},{click:'[data-testid="inc"]'},{wait:50},
    {eval:'[extra,document.querySelector(\'[data-testid="count"]\').textContent]'}]));
  const trace = JSON.parse(run(resolveBuiltApp(fallback).executable, ["--headless","--trace",steps]));
  assert.deepEqual(trace.results.at(-1),[42,"1"]);
});
