// SPDX-License-Identifier: MIT
// One peak-memory run of the packed Excalidraw: launches it windowed on the
// hardware adapter, runs the workload in memory.mjs's MEMORY_WORKLOAD while
// sampling the process's VmRSS, reads its VmHWM just before quitting, and
// writes the larger of the two as the peak to <output>/summary.json.
//
// Usage (inside the nested Hyprland that scripts/nested-hyprland.sh starts;
// scripts/measure-excalidraw.sh --memory runs it):
//   node tests/excalidraw/src/memory-driver.mjs <packed-binary> <output-dir>

import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { setTimeout as sleep } from "node:timers/promises";

import { repoRoot } from "./build.mjs";
import { fixturesDir } from "./fixtures.mjs";
import { NativeExcalidraw } from "./flow/drivers.mjs";
import { elementTypes, waitForScene } from "./flow/state.mjs";
import { flowSteps } from "./flow/steps.mjs";
import { thousandElements } from "./measure.mjs";
import { LAVAPIPE_WORKLOAD, MEMORY_WORKLOAD, PEAK_METHOD, childProcesses, readLavapipeTouchedBytes, readProcStatus, startSampler } from "./memory.mjs";

const DRAW_STEPS = ["empty-scene", "draw-rectangle", "draw-ellipse", "draw-arrow", "draw-freedraw", "draw-text", "edit-text"];

const [binary, output = path.join(repoRoot, "target/excalidraw/memory")] = process.argv.slice(2);
assert.ok(binary, "pass the path to the packed Excalidraw binary");
assert.equal(process.platform, "linux", "the peak-memory run reads /proc and runs on Linux");

const lavapipe = process.argv.includes("--lavapipe");
const sampleMemory = lavapipe || process.argv.includes("--samples");
const work = path.resolve(output);
fs.mkdirSync(work, { recursive: true });
const timeline = path.join(work, "timeline.json");
fs.rmSync(timeline, { force: true });
// The frame timeline names the adapter the runtime picked. It holds at most
// 8,192 small samples per kind, well under 1% of the peak measured.
if (!lavapipe) process.env.OXREACT_FRAME_TIMELINE = timeline;
const xdg = fs.mkdtempSync(path.join(work, "xdg-"));

const elements = thousandElements();
const template = JSON.parse(fs.readFileSync(path.join(fixturesDir, "01-basic-shapes.excalidraw"), "utf8"));
const largeScene = path.join(work, "1000.excalidraw");
fs.writeFileSync(largeScene, JSON.stringify({ ...template, elements }));
const scenes = fs.readdirSync(fixturesDir)
  .filter((name) => name.endsWith(".excalidraw"))
  .sort()
  .map((name) => {
    const file = path.join(fixturesDir, name);
    return { file, elements: JSON.parse(fs.readFileSync(file, "utf8")).elements.length };
  });
assert.equal(scenes.length, 10, "expected the 10 canonical scenes in tests/excalidraw/fixtures");

const loadAverage = () => os.loadavg().slice(0, 3);
const started = performance.now();
const phases = [];
const reasons = [];
let driver;
let sampler;
let pid;
let peak = null;
let final = null;
let children = [];
const loadStart = loadAverage();

async function phase(id) {
  const status = readProcStatus(pid);
  const memory = sampleMemory ? await driver.driver.request("memory.sample") : null;
  if (lavapipe) memory.gpu.touchedBytes = readLavapipeTouchedBytes(pid);
  phases.push({
    id,
    ...(memory ? { memory } : {}),
    vmHwmBytes: status?.vmHwmBytes ?? null,
    vmRssBytes: status?.vmRssBytes ?? null,
    atMs: Number((performance.now() - started).toFixed(1)),
  });
  console.log(`${id}: VmHWM ${((status?.vmHwmBytes ?? 0) / 1048576).toFixed(1)} MiB, VmRSS ${((status?.vmRssBytes ?? 0) / 1048576).toFixed(1)} MiB`);
}

try {
  driver = await NativeExcalidraw.launch({
    binaryPath: path.resolve(binary),
    workDir: work,
    xdgDataHome: xdg,
    headless: lavapipe,
    gpuAdapter: lavapipe ? "software" : "hardware",
    timeoutMs: 20_000,
  });
  pid = driver.driver._child?.pid;
  assert.ok(pid, "the runtime has no pid");
  sampler = startSampler(pid);
  await phase("startup");
  if (lavapipe) {
    await driver.driver.waitForSelector('[data-testid="main-menu-trigger"]', 60_000);
    await driver.driver.nextPresented();
    await sleep(Math.max(0, started + 3000 - performance.now()));
    await phase("settled");
  }

  const ctx = {
    fs,
    savedFile: path.join(work, "scene.excalidraw"),
    exportedPng: path.join(work, "export.png"),
    exportedSvg: path.join(work, "export.svg"),
    clipboardPng: path.join(work, "clipboard.png"),
  };
  for (const step of flowSteps(ctx).filter((candidate) => DRAW_STEPS.includes(candidate.id))) {
    await step.run(driver, ctx);
    const state = await waitForScene(driver, (candidate) => step.wait(candidate, ctx), {
      label: `${step.id} scene`,
      timeoutMs: 12_000,
    });
    await step.check(state, ctx);
  }
  await phase("draw");

  // Opening a file over a non-empty scene asks to replace it, so delete
  // everything first, as the e2e flow's open-file step does. Select-all
  // leaves a frame's children out, so deleting a frame takes a second pass.
  const openIntoEmptyScene = async (file) => {
    for (let pass = 0; pass < 3; pass += 1) {
      await driver.press("a", { primary: true });
      await driver.press("Backspace");
      try {
        await waitForScene(driver, (state) => elementTypes(state).length === 0, {
          label: "the emptied scene",
          timeoutMs: pass < 2 ? 2_000 : 12_000,
        });
        break;
      } catch (error) {
        if (pass === 2) throw error;
      }
    }
    await driver.openFile(file);
  };
  for (const scene of scenes) {
    await openIntoEmptyScene(scene.file);
    await waitForScene(driver, (state) => elementTypes(state).length === scene.elements, {
      label: `${path.basename(scene.file)} (${scene.elements} elements)`,
      timeoutMs: 12_000,
    });
    await sleep(300);
  }
  await phase("scenes");

  await openIntoEmptyScene(largeScene);
  await waitForScene(driver, (state) => elementTypes(state).length === elements.length, {
    label: "the opened 1,000-element scene",
    timeoutMs: 20_000,
  });
  await sleep(500);
  const period = 1000 / 60;
  const start = performance.now();
  for (let index = 0; index < 120; index += 1) {
    const wait = start + index * period - performance.now();
    if (wait > 0) await sleep(wait);
    await driver.wheel(640, 400, 0, (Math.floor(index / 30) % 2 === 0 ? 1 : -1) * 38);
  }
  await sleep(500);
  await phase("large-scene");

  children = childProcesses(pid);
  final = readProcStatus(pid);
} catch (error) {
  reasons.push(`the workload failed: ${error.message.split("\n")[0]}`);
  console.error(error);
} finally {
  sampler?.stop();
  if (driver) {
    fs.writeFileSync(path.join(work, "runtime.log"), driver.driver.stderrText());
    await driver.close();
  }
  fs.rmSync(xdg, { recursive: true, force: true });
}

// VmHWM can trail a sampled VmRSS by a few MiB (see memory.mjs), so the
// peak is the larger of the two.
if (final) peak = Math.max(final.vmHwmBytes, sampler?.maxRssBytes ?? 0);

let adapter = phases[0]?.memory?.gpu?.adapter ?? null;
if (!lavapipe) {
  try {
    adapter = JSON.parse(fs.readFileSync(timeline, "utf8")).adapter ?? null;
  } catch {
    reasons.push("the runtime wrote no frame timeline");
  }
}

const summary = {
  peakBytes: peak,
  sampleMemory,
  lavapipe,
  method: peak === null ? null : PEAK_METHOD,
  vmHwmBytes: final?.vmHwmBytes ?? null,
  sampledMaxRssBytes: sampler?.maxRssBytes ?? null,
  samples: sampler?.samples ?? 0,
  final,
  phases,
  workload: lavapipe ? LAVAPIPE_WORKLOAD : MEMORY_WORKLOAD,
  childProcesses: children,
  adapter,
  durationMs: Number((performance.now() - started).toFixed(1)),
  loadStart,
  loadEnd: loadAverage(),
  invalidReasons: reasons,
};
const report = JSON.stringify(summary, null, 2);
console.log(report);
fs.writeFileSync(path.join(work, "summary.json"), `${report}\n`);
process.exitCode = reasons.length === 0 && peak !== null ? 0 : 1;
