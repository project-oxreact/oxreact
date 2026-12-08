// SPDX-License-Identifier: MIT
// Native `oxreact dev` on apps/shadcn with the real runtime,
// measured from save to the presented frame. Needs a Vulkan device, so it runs
// only when OXREACT_GPU_TESTS=1 (CI's lavapipe job) or OXREACT_NATIVE_DEV_TESTS=1.

import assert from "node:assert/strict";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

import { checkoutRelative, measureNativeDevLoop, repoRoot } from "./measure-native.mjs";

const enabled =
  process.env.OXREACT_GPU_TESTS === "1" || process.env.OXREACT_NATIVE_DEV_TESTS === "1";

test(
  "native oxreact dev: save to presented frame is under 1 s and Fast Refresh keeps state",
  { timeout: 300_000, skip: enabled ? false : "set OXREACT_GPU_TESTS=1 to run the native dev measurement" },
  async () => {
    const report = await measureNativeDevLoop({
      iterations: 3,
      reportPath: path.join(repoRoot, "tests/results/interactive-apps/dev-loop.json"),
    });
    assert.equal(report.engine, "native");
    assert.equal(report.iterations, 3);
    assert.equal(report.fastRefreshKeptState, true);
    assert.ok(report.visibleChange, "expected before/after frames");
    assert.ok(
      report.visibleChange.diffPixels > 100,
      `the presented frame did not visibly change: ${JSON.stringify(report.visibleChange)}`,
    );
    assert.ok(
      report.saveToPresentedMs.max < 1000,
      `save -> presented frame max ${report.saveToPresentedMs.max} ms (limit: < 1000 ms)`,
    );
    assert.equal(report.passed, true);
    assert.ok(!path.isAbsolute(report.oxreactBin), `the report names ${report.oxreactBin}`);
  },
);

test("the dev-loop report names binaries inside the checkout relative to it", () => {
  assert.equal(checkoutRelative(path.join(repoRoot, "target", "debug", "oxreact")), "target/debug/oxreact");
  const outside = path.resolve(repoRoot, "..", "elsewhere", "oxreact");
  assert.equal(checkoutRelative(outside), outside);
});
