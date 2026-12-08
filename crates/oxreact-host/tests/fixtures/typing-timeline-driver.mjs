// SPDX-License-Identifier: MIT
// Types into a windowed runtime with the frame timeline on, and checks that
// the timeline attributes every keydown to a presented frame with new pixels,
// committed after the document dispatched the key.

import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { setTimeout as sleep } from "node:timers/promises";

import { OxreactDriver, controlSocketPath, keyToCode } from "../../../../tests/compat/src/oxreact-driver.mjs";
import { attributeInputs, summarizeTypingRun } from "../../../../tests/excalidraw/src/typing.mjs";

const [runtime, pack, output] = process.argv.slice(2);
fs.mkdirSync(output, { recursive: true });
const timelinePath = path.join(output, "timeline.json");
fs.rmSync(timelinePath, { force: true });
process.env.OXREACT_FRAME_TIMELINE = timelinePath;
delete process.env.OXREACT_FRAME_TIMELINE_HZ;

const typed = "abc";
const driver = await OxreactDriver.launch({
  binaryPath: runtime,
  args: [pack],
  // A short socket path whatever the checkout's depth.
  socketPath: controlSocketPath("typing"),
  width: 80,
  height: 60,
  headless: false,
});
let finalText;
try {
  await driver.waitForSelector("#focus", 15_000);
  await driver.nextPresented();
  assert.equal(await driver.eval(`(document.getElementById("focus").focus(), document.activeElement.id)`), "focus");
  for (const character of typed) {
    const key = { key: character, code: keyToCode(character), modifiers: 0 };
    await driver.request("input.key", { kind: "down", ...key, text: character });
    await sleep(20);
    await driver.request("input.key", { kind: "up", ...key });
    await sleep(80);
  }
  await sleep(300);
  finalText = await driver.eval(`document.getElementById("focus").value`);
} finally {
  await driver.close();
}

const timeline = JSON.parse(fs.readFileSync(timelinePath, "utf8"));
const kinds = timeline.inputs.map((input) => input.kind);
assert.deepEqual(kinds.filter((kind) => kind.startsWith("key")), ["keydown", "keyup", "keydown", "keyup", "keydown", "keyup"]);
const requests = timeline.inputs.map((input) => input.request);
assert.deepEqual(requests, [...requests].sort((a, b) => a - b), "input numbers rise in dispatch order");
for (const input of timeline.inputs) {
  assert.ok(input.dispatchedNs >= input.receivedNs, JSON.stringify(input));
  assert.ok(input.afterTick > 0, "the first frame's tick precedes any input");
}
const run = summarizeTypingRun(timeline, { typed, finalText });
// A tiling window manager may resize this window while other tests open
// theirs. That changes the viewport, not the attribution this test checks.
assert.deepEqual(run.invalidReasons.filter((reason) => !reason.startsWith("the viewport changed")), []);
assert.equal(run.keys, 3);
for (const sample of attributeInputs(timeline)) {
  assert.ok(sample.frame.commitSequence > timeline.inputs.find((input) => input.request === sample.request).afterTick);
  assert.ok(sample.latencyMs > 0 && sample.latencyMs < 1000, `implausible latency ${sample.latencyMs} ms`);
}
console.log(`typing timeline: ${run.keys} keys, p50 ${run.p50Ms} ms, max ${run.maxMs} ms`);
