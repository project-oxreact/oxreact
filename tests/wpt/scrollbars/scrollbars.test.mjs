// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import path from "node:path";
import test from "node:test";
import { PNG } from "pngjs";
import { repoRoot } from "../lanes.mjs";
import { cases, compareReference, runScrollbars } from "./run.mjs";

test("scrollbar reference pairs enforce both upstream fuzzy bounds", () => {
  const image = new PNG({ width: 2, height: 1 });
  image.data.fill(255);
  const before = PNG.sync.write(image);
  image.data[0] -= 2;
  image.data[4] -= 2;
  const after = PNG.sync.write(image);
  assert.ok(compareReference(before, after, "mismatch").pass);
  assert.ok(compareReference(before, after, "match", [2, 2]).pass);
  assert.equal(compareReference(before, after, "match", [1, 2]).pass, false);
  assert.equal(compareReference(before, after, "match", [2, 1]).pass, false);
});

for (const engine of ["chromium", "native"]) {
  test(`scrollbar WPT pages in ${engine}`, {
    timeout: 600_000, skip: engine === "native" && process.env.SQUARK_GPU_TESTS !== "1",
  }, async () => {
    const report = await runScrollbars({ engine, out: path.join(repoRoot, "target/wpt-scrollbars", engine) });
    assert.equal(report.harness.cases.length, cases.harness.length);
    assert.equal(report.pairs.length + Object.keys(report.deferred).length, Object.keys(cases.pairs).length);
    assert.deepEqual(report.unexpected, []);
  });
}
