// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import test from "node:test";
import { runUiShards } from "../../../scripts/aot/matrix-lanes.mjs";
import { parseMatrixArgs } from "../../../scripts/aot/matrix.mjs";

test("parallel UI reports retain inventory order and bound active processes", async () => {
  let active = 0;
  let peak = 0;
  const results = await runUiShards([3, 1, 2, 0], 2, async (index) => {
    peak = Math.max(peak, ++active);
    await new Promise((resolve) => setTimeout(resolve, index * 5));
    active--;
    return index;
  });
  assert.deepEqual(results, [3, 1, 2, 0]);
  assert.equal(peak, 2);
  assert.deepEqual(await runUiShards([], 1, assert.fail), []);
  assert.equal(parseMatrixArgs([]).wptUiJobs, 1);
  assert.equal(parseMatrixArgs(["--wpt-ui-jobs", "4"]).wptUiJobs, 4);
  for (const jobs of ["0", "17", "1.5", "abc"]) {
    assert.throws(() => parseMatrixArgs(["--wpt-ui-jobs", jobs]), /wpt-ui-jobs/);
  }
});
