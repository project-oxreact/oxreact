// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import {
  packBytecodeManifest, packEntry, readPack, sha256Buffer,
} from "../../../scripts/aot/release-lib.mjs";
import { OxreactDriver } from "../../compat/src/oxreact-driver.mjs";

function binary(variable, name) {
  const suffix = process.platform === "win32" ? ".exe" : "";
  return path.resolve(process.env[variable] || `target/dist/${name}${suffix}`);
}
const cli = binary("OXREACT_BIN", "oxreact");
const reference = binary("OXREACT_RUNTIME_BIN", "oxreact-runtime");
const compact = binary("OXREACT_COMPACT_BIN", "oxreact-compact");

// The classic caller is deliberately sloppy. V8 hides it too once it has
// crossed a strict frame. Only the module's invoke() refers to candidate.
const html = `<!doctype html><body>
<script>
globalThis.sloppyVisible = (function check() {
  const previous = Error.prepareStackTrace;
  try {
    Error.prepareStackTrace = (_, frames) => frames;
    return new Error().stack[0].getFunction() === check;
  } finally {
    Error.prepareStackTrace = previous;
  }
})();
globalThis.ancestor = function ancestor(fn) { return fn(); };
</script>
<script type="module" src="/entry.js"></script>
</body>`;
const candidate = `function candidate(value) {
  globalThis.positive = 6 * 7;
  capture();
  return value + 1;
}`;
const source = `let saved;
function capture() {
  const previous = Error.prepareStackTrace;
  try {
    Error.prepareStackTrace = (_, frames) => frames;
    const frames = new Error().stack;
    if (!saved) saved = frames.slice(0, 4).map(frame => [frame.getFunctionName(), frame.getFunction()]);
  } finally {
    Error.prepareStackTrace = previous;
  }
}
${candidate}
function invoke() { return candidate(2); }
const original = ancestor(invoke);
const callback = saved[1][1];
globalThis.probe = {
  original, sloppyVisible: globalThis.sloppyVisible,
  types: saved.map(pair => [pair[0], typeof pair[1]]),
  alternate: typeof callback === "function" ? callback(40) : null,
  positive: globalThis.positive,
  body: typeof callback === "function" ? String(callback) : null,
};
`;
const names = ["capture", "candidate", "invoke", "ancestor"];
const fold = text => text.replace("6 * 7", "42   ");
// Deliberately unsound substitution for the negative control, never a CLI option.
const specialize = text => text.replace("return value + 1;", "return 3;");

test("strict stack frames and compact parameter folding", { timeout: 60_000 }, async t => {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-stack-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const dist = path.join(root, "dist");
  fs.mkdirSync(dist);
  fs.writeFileSync(path.join(root, "package.json"), '{"name":"stack-test","version":"1.0.0"}');
  const index = path.join(dist, "index.html");
  const entry = path.join(dist, "entry.js");
  fs.writeFileSync(index, html);
  fs.writeFileSync(entry, source);
  const env = { ...process.env, OXREACT_COMPACT_BIN: compact, XDG_DATA_HOME: path.join(root, "data") };
  delete env.OXREACT_COMPACT_CATALOG;
  function run(bin, args, extra = {}) {
    return execFileSync(bin, args, { encoding: "utf8", timeout: 10_000, env: { ...env, ...extra } });
  }
  function sourcePack(name) {
    const pack = path.join(root, name + ".oxpak");
    run(cli, ["pack", dist, "--html", index, "--out", pack]);
    assert.equal(packBytecodeManifest(readPack(pack)), null);
    return pack;
  }
  function checkCompact(pack, bytecode, body, alternate) {
    const result = JSON.parse(run(compact, ["--headless", "--pack", pack, "--eval", "globalThis.probe"]));
    assert.equal(result.engine, "quickjs-ng");
    assert.equal(result.shutdown, true);
    assert.equal(result.bytecodeManifest, bytecode);
    assert.deepEqual(result.results, [{
      original: 3, positive: 42, sloppyVisible: true, alternate, body,
      types: names.map(name => [name, "function"]),
    }]);
  }

  const baseline = sourcePack("source");
  await t.test("V8 hides the strict frames and their sloppy caller", async () => {
    const driver = await OxreactDriver.launch({
      binaryPath: reference, args: [baseline], headless: true, stdioControl: false, timeoutMs: 8_000,
    });
    try {
      assert.deepEqual(await driver.eval("globalThis.probe"), {
        original: 3, positive: 42, sloppyVisible: true, alternate: null, body: null,
        types: names.map(name => [name, "undefined"]),
      });
    } finally {
      await driver.close();
    }
  });
  await t.test("QuickJS-ng recovers and re-enters candidate from the same source pack", () => {
    checkCompact(baseline, false, candidate, 41);
  });

  for (const flag of ["", "--no-precalculation", "--experimental-precalculation"]) {
    await t.test(`compact bytecode preserves the unseen call under ${flag || "defaults"}`, () => {
      const experimental = flag === "--experimental-precalculation";
      const out = path.join(root, flag.slice(2) || "default");
      const pack = out + ".oxpak";
      const reportDir = out + "-report";
      run(cli, [
        "build", root, "--dist", dist, "--skip-app-build", "--no-installer",
        "--runtime", "compact", "--explain", "--out", out, "--oxpak-out", pack,
        ...(flag ? [flag] : []),
      ], { OXREACT_AOT_DIR: reportDir });

      const report = JSON.parse(fs.readFileSync(path.join(reportDir, "build-report.json"), "utf8"));
      const plan = report.precalculation;
      assert.equal(report.passes.precalculation, experimental);
      assert.equal(plan.mode, experimental ? "experimental" : "report-only");
      assert.equal(plan.rewrites, experimental ? 1 : 0);
      const analysis = plan.modules["/entry.js"];
      assert.equal(analysis.parsed, true);
      assert.equal(analysis.sourceType, "module");
      assert.deepEqual(analysis.budgetExhausted, []);
      assert.deepEqual(analysis.foldSamples.map(({ start, end }) => source.slice(start, end)), ["6 * 7"]);

      const entries = readPack(pack);
      const module = packBytecodeManifest(entries).modules.find(m => m.url === "/entry.js");
      const packed = packEntry(entries, "/entry.js").data;
      assert.equal(packed.toString(), experimental ? fold(source) : source);
      assert.equal(sha256Buffer(packed), module.sourceSha256);
      assert.equal(sha256Buffer(packEntry(entries, module.artifact).data), module.bytecodeSha256);
      checkCompact(pack, true, experimental ? fold(candidate) : candidate, 41);
      assert.equal(fs.readFileSync(entry, "utf8"), source);
    });
  }
  await t.test("assuming candidate only receives 2 silently breaks the second result", () => {
    fs.writeFileSync(entry, specialize(source));
    checkCompact(sourcePack("mutant"), false, specialize(candidate), 3);
  });
});
