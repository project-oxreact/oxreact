// SPDX-License-Identifier: MIT
// Run under a private desktop with a timeout. Arguments are the compact
// template, appended developer counter, frame-preview pack and output dir.
// Pass --headless for the offscreen regression cases.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { OxreactDriver } from "../../../../../tests/compat/src/oxreact-driver.mjs";
import { runFramePreviewScript } from "../../../../../tests/compat/src/scripts/frame-preview.mjs";
import { summarizeTypingRun } from "../../../../../tests/excalidraw/src/typing.mjs";
import { extractFrameMetricsFromTimeline } from "../../../../../scripts/aot/benchmark-workloads.mjs";

const [runtime, counter, frames, out] = process.argv.slice(2, 6).map((arg) => path.resolve(arg));
const headless = process.argv.includes("--headless");
const adapter = process.env.OXREACT_GPU_ADAPTER ?? "software";
const work = fs.mkdtempSync(path.join(out, headless ? "offscreen-" : "window-"));
console.log(work);

async function exercise(name, binaryPath, args, action) {
  const timeline = path.join(work, name + ".json");
  const driver = await OxreactDriver.launch({
    binaryPath, args, width: 800, height: 600, headless, gpuAdapter: adapter, timeoutMs: 20000,
    env: { OXREACT_FRAME_TIMELINE: timeline, OXREACT_FRAME_TIMELINE_HZ: "60", OXREACT_STARTUP_PROFILE: "1" },
  });
  try {
    assert.equal(fs.statSync(driver._socketPath).mode & 0o777, 0o600);
    await action(driver);
  } finally {
    await driver.close();
    fs.writeFileSync(path.join(work, name + ".log"), driver.stderrText());
  }
  assert.equal(driver._child.exitCode, 0, driver.stderrText());
  if (headless) {
    assert.equal(fs.existsSync(timeline), false);
    return;
  }
  const data = JSON.parse(fs.readFileSync(timeline, "utf8"));
  assert.equal(fs.statSync(timeline).mode & 0o777, 0o600);
  assert.ok(data.adapter);
  assert.equal(data.dropped, 0);
  assert.ok(data.frames.some((f) => f.submitNs != null && f.rendered));
  for (const f of data.frames.filter((item) => item.submitNs != null)) {
    const times = [f.vsyncNs, f.paintStartNs, f.commitNs, f.latchNs, f.latchEndNs, f.encodeEndNs, f.submitNs];
    assert.ok(times.every(Number.isSafeInteger));
    assert.deepEqual(times, [...times].sort((a, b) => a - b));
    assert.ok(f.vsyncNs < f.deadlineNs && f.deadlineNs < f.presentAtNs);
  }
  for (const event of data.inputs) {
    assert.ok(event.receivedNs <= event.dispatchedNs);
    assert.ok(data.frames.some((f) => f.commitSequence > event.afterTick && f.submitNs >= event.dispatchedNs));
    assert.deepEqual(Object.keys(event).sort(), ["afterTick", "dispatchedNs", "kind", "receivedNs", "request"]);
  }
  return data;
}

const typed = "Typing";
let finalText;
const data = await exercise("counter", counter, [], async (driver) => {
  await driver.waitForSelector("[data-testid=inc]");
  const first = await driver.nextPresented();
  await driver.click("[data-testid=inc]");
  await driver.click("[data-testid=inc]");
  const second = await driver.nextPresented();
  assert.ok(second.presentedAtMs > first.presentedAtMs && second.frameId > first.frameId);
  assert.equal(await driver.queryText("[data-testid=count]"), "2");
  const ax = await driver.accessibilityTree();
  assert.ok(ax.nodes.some((n) => n.id === ax.focus && n.role === "Button" && n.name === "+1"));
  assert.ok((await driver.request("memory.sample")).gpu.adapter);
  await assert.rejects(driver.request("input.key", { kind: "bogus" }));
  if (headless) await driver.request("window.resize", { width: 640, height: 580 });
  const frame = await driver.screenshot(path.join(work, "counter.png"));
  const size = await driver.eval("[innerWidth,innerHeight]");
  if (headless) assert.deepEqual(size, [640, 580]);
  assert.deepEqual([frame.readUInt32BE(16), frame.readUInt32BE(20)], await driver.eval(
    "[Math.round(innerWidth*devicePixelRatio),Math.round(innerHeight*devicePixelRatio)]"));
  await driver.eval(`(() => {
    const editor = document.createElement("textarea");
    editor.id = "editor";
    editor.style.cssText = "position:fixed;top:10px;left:10px;width:180px;height:80px";
    document.body.appendChild(editor);
    editor.focus();
    window.wheels = [];
    window.addEventListener("wheel", e => wheels.push([e.isTrusted,e.deltaY]), {capture:true});
    return true;
  })()`);
  await driver.nextPresented();
  await driver.type(typed);
  await driver.nextPresented();
  finalText = await driver.queryValue("#editor");
  assert.equal(finalText, typed);
  for (const dy of [38, -38, 38]) await driver.wheel(40, 40, 0, dy);
  await driver.waitForIdle(2);
  assert.deepEqual(await driver.eval("wheels"), [[true, 38], [true, -38], [true, 38]]);
});
if (data) {
  const typing = summarizeTypingRun(data, { typed, finalText });
  assert.ok(typing.valid, typing.invalidReasons.join(", "));
  assert.equal(data.wheelNs.length, 3);
  assert.ok(extractFrameMetricsFromTimeline(data).valid);
}
await exercise("frames", runtime, [frames], async (driver) => {
  const result = await runFramePreviewScript(driver, { screenshotDir: work });
  console.log(result.checkpoints.map((entry) => entry.name));
});
