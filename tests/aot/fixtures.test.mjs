// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { test } from "node:test";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { main, packageFixture } from "../../scripts/aot/fixtures.mjs";

test("fixture selection rejects typos and path traversal before touching the output directory", () => {
  for (const args of [["--variants", ""], ["--variants", "AA"], ["--variants", "D"], ["--fixtures", "../counter"]]) {
    assert.throws(() => main(args), /invalid fixture or variant/);
  }
});

const suffix = process.platform === "win32" ? ".exe" : "";
const runtime = (name) => path.resolve("target/dist", name + suffix);
const cli = runtime("oxreact");
const reference = runtime("oxreact-runtime");
const compact = runtime("oxreact-compact");
const available = [cli, reference, compact].every(file => fs.existsSync(file));

test("compare the same web input and reuse cached modules without changing the pack", {
  skip: available ? false : "requires the three dist binaries",
  timeout: 120_000,
}, (t) => {
  const dir = fs.mkdtempSync(path.resolve("target", "fixture-test-"));
  t.after(() => fs.rmSync(dir, { recursive: true, force: true }));
  const web = path.join(dir, "dist");
  fs.mkdirSync(web);
  fs.writeFileSync(path.join(dir, "package.json"), JSON.stringify({ name: "probe", version: "0.0.1" }));
  fs.writeFileSync(path.join(web, "index.html"), '<script type="module" src="./app.js"></script>');
  fs.writeFileSync(path.join(web, "app.js"), "document.body.textContent = String(2 + 3)");
  const build = variant => packageFixture({ cli, reference, compact, name: "probe", variant, dir, hooks: true,
    input: { project: dir, web, config: [] } });
  const a = build("A");
  const b = build("B");
  const c = build("C");
  assert.equal(a.input, b.input);
  assert.equal(a.input, c.input);
  assert.equal(c.packSha256, build("C").packSha256);
  for (const fixture of [b, c]) {
    const report = JSON.parse(fs.readFileSync(path.join(dir, fixture.variant, "build-report.json")));
    assert.equal(report.runtime.selected, "oxreact-compact");
    assert.equal(report.runtime.verified, false);
    assert.equal(report.runtime.reason, report.runtimeSelection.reason);
    const result = JSON.parse(execFileSync(fixture.binary, ["--headless", "--eval", "document.body.textContent"], {
      timeout: 15_000, encoding: "utf8",
    }));
    assert.equal(result.bytecodeManifest, fixture.compiled);
    assert.equal(result.engine, "quickjs-ng");
    assert.equal(result.shutdown, true);
    assert.deepEqual(result.results, ["5"]);
  }
});
