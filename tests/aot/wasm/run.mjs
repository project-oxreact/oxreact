// SPDX-License-Identifier: MIT
// node tests/aot/wasm/run.mjs [--reference <v8-runtime> --pack <empty shell.oxpak>]
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { parseArgs } from "node:util";
import { OxreactDriver } from "../../compat/src/oxreact-driver.mjs";
import { prelude } from "./fixtures.mjs";

const { values } = parseArgs({ options: { reference: { type: "string" }, pack: { type: "string" } } });
assert.equal(Boolean(values.reference), Boolean(values.pack), "supply both --reference and --pack");
const cwd = import.meta.dirname;
const out = path.resolve(cwd, "../../../target/aot/gates/wasm");
const target = path.join(out, "target");
const ext = process.platform === "win32" ? ".exe" : "";
fs.mkdirSync(out, { recursive: true });

function hash(file) {
  return createHash("sha256").update(fs.readFileSync(file)).digest("hex");
}
function build(label, features) {
  execFileSync("cargo", ["build", "--locked", "--release", "-j2", ...features], {
    cwd, stdio: "inherit", timeout: 240000, env: { ...process.env, CARGO_TARGET_DIR: target },
  });
  const binary = path.join(out, label + ext);
  fs.copyFileSync(path.join(target, "release", "oxreact-wasm-probe" + ext), binary);
  return { binary, bytes: fs.statSync(binary).size, sha256: hash(binary) };
}
const control = build("control", []);
const interpreter = build("interpreter", ["--features", "interpreter"]);
function input(file) {
  return prelude + "return await (\n" + fs.readFileSync(path.join(cwd, file), "utf8") + "\n)";
}
function quickjs({ binary }, body) {
  return JSON.parse(execFileSync(binary, [], { input: body, encoding: "utf8", timeout: 8000 }));
}
const cases = input("cases.js");
assert.equal(quickjs(control, "return JSON.stringify(typeof WebAssembly)"), "undefined");
const observed = quickjs(interpreter, cases);
const AsyncFunction = (async () => {}).constructor;
const expected = JSON.parse(await new AsyncFunction(cases)());
assert.deepEqual(observed, expected);
assert.equal(Object.keys(expected).length, 27);
assert.equal(observed.compileChain, true);
assert.equal(observed.sameException, true);
assert.equal(observed.independentMemory, 0);
assert.equal(observed.callback, 67);
assert.equal(observed.nontrivial, 1513027);
const limits = quickjs(interpreter, input("limits.js"));
assert.equal(limits.length, 10);
for (const [script, message] of [
  ["return new Promise(() => {})", /promise|job|block/i],
  [" ".repeat(262145), /256 KiB/],
  ["while (true) {}", /interrupted/],
]) {
  const result = spawnSync(interpreter.binary, [], { input: script, timeout: 8000 });
  assert.equal(result.status, 1);
  assert.match(String(result.stderr), message);
}

async function reference() {
  const driver = await OxreactDriver.launch({
    binaryPath: path.resolve(values.reference), args: [path.resolve(values.pack)], headless: true,
  });
  try {
    await driver.eval(`void (async () => { ${cases} })().then(
      v => globalThis.wasmProbe = { value: v }, e => globalThis.wasmProbe = { error: String(e) })`);
    const deadline = Date.now() + 5000;
    while (Date.now() < deadline) {
      const data = await driver.eval("globalThis.wasmProbe ?? null");
      if (data) {
        assert.equal(data.error, undefined);
        assert.deepEqual(JSON.parse(data.value), observed);
        return { referenceSha256: hash(values.reference), packSha256: hash(values.pack) };
      }
      await delay(10);
    }
    throw new Error("Oxreact V8 async reference timed out");
  } finally {
    await driver.close();
  }
}

const oxreact = values.reference ? await reference() : null;
const bench = input("bench.js");
const report = {
  node: process.version, v8: process.versions.v8, platform: process.platform, arch: process.arch,
  cpu: os.cpus()[0].model, rustc: execFileSync("rustc", ["--version"], { cwd, encoding: "utf8", timeout: 10000 }).trim(),
  lockSha256: hash(path.join(cwd, "Cargo.lock")),
  control, interpreter, deltaBytes: interpreter.bytes - control.bytes,
  oxreact, matched: Object.keys(expected).length, observed, limits,
  timings: { control: quickjs(control, bench), interpreter: quickjs(interpreter, bench) },
};
for (const timing of Object.values(report.timings)) {
  timing.medianNsPerCall = {};
  for (const [name, values] of Object.entries(timing.samples)) {
    assert.equal(values.length, 10);
    assert(values.every(x => Number.isFinite(x) && x > 0));
    const sorted = values.toSorted((a, b) => a - b);
    timing.medianNsPerCall[name] = (sorted[4] + sorted[5]) / 2;
  }
}
const file = path.join(out, "report.json");
fs.writeFileSync(file, JSON.stringify(report, null, 2) + "\n");
console.log(`${report.matched} V8 observations matched, ${limits.length} bounded execution checks passed, ${report.deltaBytes} added bytes. See ${file}`);
