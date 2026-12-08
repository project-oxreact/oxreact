// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import fs from "node:fs";
import { setTimeout as sleep } from "node:timers/promises";

import { OxreactDriver } from "../../../../tests/compat/src/oxreact-driver.mjs";

const [runtime, pack, timeline] = process.argv.slice(2);
const driver = await OxreactDriver.launch({
  binaryPath: runtime,
  args: [pack],
  width: 160,
  height: 100,
  headless: false,
  env: { OXREACT_FRAME_TIMELINE: timeline },
});
try {
  await driver.waitForIdle(2);
  await driver.eval("requestAnimationFrame(function tick() { requestAnimationFrame(tick); }); null");
  await sleep(2000);
} finally {
  await driver.close();
}

const { frames } = JSON.parse(fs.readFileSync(timeline, "utf8"));
fs.rmSync(timeline);
// A complete, unchanged tick has its own document commit and no submit.
const skipped = frames.filter((frame) =>
  frame.commitSequence === frame.sequence && frame.submitNs === null && !frame.rendered,
).slice(4);
assert.ok(skipped.length >= 20, `expected a steady skipped-present loop, got ${skipped.length} frames`);
const period = Math.max(...skipped.map((frame) => frame.presentAtNs - frame.vsyncNs));
const overshoot = skipped.map((frame) => frame.latchNs - frame.deadlineNs).sort((a, b) => a - b);
const median = overshoot[Math.floor(overshoot.length / 2)];
const deadlineWakes = skipped.filter((frame) => frame.deadlineWake).length;
console.log(`skipped ${skipped.length} frames at a ${period / 1e6} ms period, ${deadlineWakes} event-loop wakes, median overshoot ${median / 1e6} ms`);
// A virtual timer may arrive late. Check that it actually wakes the render
// thread in this loop, with the original channel timeout still available.
assert.ok(deadlineWakes > 0, "the Windows event loop should wake the renderer for skipped presents");
