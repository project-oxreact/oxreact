// SPDX-License-Identifier: MIT
// Run the same language probes on both Oxreact hosts and optionally the
// JavaScriptCore shell. A shell has no DOM and supplies no host Worker.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { parseArgs } from "node:util";
import { OxreactDriver } from "../../tests/compat/src/oxreact-driver.mjs";

function hash(file) {
  return createHash("sha256").update(fs.readFileSync(file)).digest("hex");
}

export async function compare({reference, compact, pack, out, jsc}) {
  const probe = new URL("../../crates/oxreact-compact/tests/semantics.js", import.meta.url);
  const source = fs.readFileSync(probe, "utf8");
  const dir = path.dirname(out);
  fs.mkdirSync(dir, {recursive: true});
  const results = [];
  function record(engine, binary, checks) {
    assert.equal(typeof checks, "object");
    assert(Object.values(checks).every(x => typeof x === "boolean"));
    if (results.length) assert.deepEqual(Object.keys(checks).sort(), Object.keys(results[0].checks).sort());
    results.push({ engine, bytes: fs.statSync(binary).size, sha256: hash(binary), checks,
      passed: Object.values(checks).filter(Boolean).length, total: Object.keys(checks).length });
  }
  const d = await OxreactDriver.launch({binaryPath: path.resolve(reference), args:[path.resolve(pack)]});
  try { record("v8-reference", reference, await d.eval(source)); }
  finally { await d.close(); }

  const trace = path.join(dir, "engine-probe.json");
  fs.writeFileSync(trace, JSON.stringify([{eval:source}]));
  for (const workers of ["0", "1"]) {
    const response = JSON.parse(execFileSync(compact, ["--pack", pack, "--trace", trace],
      {encoding: "utf8",timeout: 30000,env: {...process.env,OXREACT_COMPACT_WORKERS:workers}}));
    assert(response.shutdown && response.engine === "quickjs-ng");
    record(workers === "1" ? "quickjs-ng-workers" : "quickjs-ng", compact, response.results[0]);
  }
  if (jsc) {
    const result = execFileSync(jsc, ["--useJIT=false", "-e", "print(JSON.stringify(" + source + "))"],
      {encoding:"utf8",timeout: 30000});
    record("javascriptcore-shell-no-jit", jsc, JSON.parse(result));
  }
  const report = {schema:1, probeSha256:hash(probe), packSha256:hash(pack), results};
  fs.writeFileSync(out, JSON.stringify(report,null,2) + "\n");
  return results;
}

if (import.meta.main) {
  const {values} = parseArgs({options:{
    compact:{type:"string",default:"target/dist/oxreact-compact"},
    reference:{type:"string",default:"target/dist/oxreact-runtime"},
    pack:{type:"string"}, jsc:{type:"string"},
    out:{type:"string",default:"target/aot/engines.json"},
  }});
  if (!values.pack) throw Error("--pack must name a trusted, empty shell pack");
  for (const row of await compare(values)) console.log(row.engine, row.passed, "/", row.total);
}
