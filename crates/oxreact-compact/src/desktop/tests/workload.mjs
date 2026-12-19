// SPDX-License-Identifier: MIT
// Small, non-gating smoke for the unmodified packaged Excalidraw app.
// Run with a timeout inside a private 1280x800 Linux desktop.
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { setTimeout as sleep } from "node:timers/promises";
import { NativeExcalidraw } from "../../../../../tests/excalidraw/src/flow/drivers.mjs";
import { elementTypes, waitForScene } from "../../../../../tests/excalidraw/src/flow/state.mjs";
import { fixturesDir } from "../../../../../tests/excalidraw/src/fixtures.mjs";
import { thousandElements } from "../../../../../tests/excalidraw/src/measure.mjs";
import { summarizeTypingRun } from "../../../../../tests/excalidraw/src/typing.mjs";
import { typingUploads } from "../../../../../scripts/aot/benchmark-uploads.mjs";
import { extractFrameMetricsFromTimeline } from "../../../../../scripts/aot/benchmark-workloads.mjs";

const binaryPath = path.resolve(process.argv[2]);
const workDir = fs.mkdtempSync(path.join(path.resolve(process.argv[3]), "workload-"));
const gpuAdapter = process.env.OXREACT_GPU_ADAPTER ?? "software";
console.log(workDir);

async function exercise(name, action) {
  const timeline = path.join(workDir, name + ".json");
  process.env.OXREACT_FRAME_TIMELINE = timeline;
  const xdgDataHome = fs.mkdtempSync(path.join(workDir, "xdg-"));
  const app = await NativeExcalidraw.launch({
    binaryPath, workDir, xdgDataHome, headless: false, gpuAdapter, timeoutMs: 45000,
  });
  try {
    await action(app);
  } finally {
    const driver = app.driver;
    fs.writeFileSync(path.join(workDir, name + ".log"), driver.stderrText());
    await app.close();
    assert.equal(driver._child.exitCode, 0, driver.stderrText());
  }
  const data = JSON.parse(fs.readFileSync(timeline, "utf8"));
  assert.equal(data.dropped, 0);
  assert.ok(data.adapter);
  for (const frame of data.frames) {
    assert.ok(Number.isSafeInteger(frame.gpuUploadCount) && frame.gpuUploadCount >= 0);
    assert.ok(Number.isSafeInteger(frame.gpuUploadBytes) && frame.gpuUploadBytes >= frame.gpuUploadCount);
    if (!frame.gpuUploadCount) assert.equal(frame.gpuUploadBytes, 0);
  }
  return data;
}

function verifyUploads(name, metrics) {
  assert.ok(metrics.explicitCountersAvailable, metrics.reason);
  assert.ok(metrics.uploadCountTotal > 0 && metrics.uploadBytesTotal >= metrics.uploadCountTotal);
  console.log(name, metrics.frameCount, "frames", metrics.uploadCountTotal, "writes", metrics.uploadBytesTotal, "bytes");
}

const typed = "quick test";
let finalText;
delete process.env.OXREACT_FRAME_TIMELINE_HZ;
const typing = await exercise("typing", async (app) => {
  await app.selectTool("text");
  const rect = await app.canvasRect();
  await app.clickPoint({ x: rect.x + rect.width * 0.25, y: rect.y + rect.height * 0.78 });
  await app.driver.nextPresented();
  assert.ok(await app.eval('document.activeElement.matches("textarea.excalidraw-wysiwyg")'));
  await app.type(typed);
  await app.driver.nextPresented();
  finalText = await app.eval("document.activeElement.value");
  await app.driver.screenshot(path.join(workDir, "typing.png"));
});
const summary = summarizeTypingRun(typing, { typed, finalText });
assert.ok(summary.valid, summary.invalidReasons.join(", "));
verifyUploads("typing", typingUploads(typing, summary.count));
console.log("Excalidraw typed and attributed", summary.keys, "keys");

const deltas = [38, 38, -38, 38, 38, 38];
process.env.OXREACT_FRAME_TIMELINE_HZ = "60";
const pan = await exercise("pan", async (app) => {
  const scene = path.join(workDir, "large.excalidraw");
  const template = JSON.parse(fs.readFileSync(path.join(fixturesDir, "01-basic-shapes.excalidraw")));
  const elements = thousandElements();
  fs.writeFileSync(scene, JSON.stringify({ ...template, elements }));
  await app.openFile(scene);
  const initial = await waitForScene(app, (s) => elementTypes(s).length === elements.length, {
    label: "1,000-element scene", timeoutMs: 25000,
  });
  const { scrollY, zoom } = initial.scene.appState;
  await app.driver.nextPresented();
  await app.eval(`(() => {
    window.testWheels = [];
    addEventListener('wheel', e => {
      if (e.isTrusted && e.target instanceof HTMLCanvasElement) testWheels.push(e.deltaY);
    }, { capture: true, passive: true });
    return true;
  })()`);
  for (const dy of deltas) {
    await app.wheel(640, 400, 0, dy);
    await sleep(1000 / 60);
  }
  await app.driver.nextPresented();
  assert.deepEqual(await app.eval("testWheels"), deltas);
  const expected = scrollY - deltas.reduce((sum, dy) => sum + dy, 0) / (zoom?.value ?? 1);
  await waitForScene(app, (s) => Math.abs(s.scene.appState.scrollY - expected) <= 1,
    { label: "panned large scene", timeoutMs: 15000 });
  await app.driver.screenshot(path.join(workDir, "panned.png"));
});
assert.equal(pan.wheelNs.length, deltas.length);
const measured = extractFrameMetricsFromTimeline(pan);
assert.ok(measured.valid);
verifyUploads("pan", measured.gpuUploads);
console.log("Excalidraw 1,000 elements, trusted wheel events", deltas.length, "on", pan.adapter);
