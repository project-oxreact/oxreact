// SPDX-License-Identifier: MIT
// Process-tree peak RSS memory driver for the OxReact AOT benchmark harness.
// Runs the exact Excalidraw workload defined in tests/excalidraw/src/memory.mjs
// (startup -> draw -> 10 canonical scenes -> 1,000-element pan), while
// continuously sampling the entire runtime process tree (root + all recursive
// child processes such as crash-monitor) with the platform RSS collector.

import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { setTimeout as sleep } from "node:timers/promises";

import { fixturesDir } from "../../tests/excalidraw/src/fixtures.mjs";
import { NativeExcalidraw } from "../../tests/excalidraw/src/flow/drivers.mjs";
import { elementTypes, waitForScene } from "../../tests/excalidraw/src/flow/state.mjs";
import { flowSteps } from "../../tests/excalidraw/src/flow/steps.mjs";
import { thousandElements } from "../../tests/excalidraw/src/measure.mjs";
import {
  LAVAPIPE_WORKLOAD,
  MEMORY_WORKLOAD,
  readLavapipeTouchedBytes,
} from "../../tests/excalidraw/src/memory.mjs";

import { PORTABLE_RSS, portableRssProblem } from "./benchmark-rss.mjs";
import { readProcessTreeRss, startProcessTreeSampler } from "./benchmark-workloads.mjs";

const DRAW_STEPS = [
  "empty-scene",
  "draw-rectangle",
  "draw-ellipse",
  "draw-arrow",
  "draw-freedraw",
  "draw-text",
  "edit-text",
];

const [binary, output] = process.argv.slice(2);
assert.ok(binary, "pass the path to the packed Excalidraw binary");
assert.ok(output, "pass the output directory");
assert.ok(["linux", "darwin", "win32"].includes(process.platform), "unsupported RSS platform");

const lavapipe = process.argv.includes("--lavapipe");
assert.ok(!lavapipe || process.platform === "linux", "lavapipe accounting requires /proc");
// A separate headless diagnostic runs the complete scene sequence on hosts
// without a windowed control transport. Keep its numbers out of release gates.
const diagnostic = process.argv.includes("--headless-rss");
assert.ok(!diagnostic || (!lavapipe && !process.argv.includes("--samples")),
  "--headless-rss uses process accounting only and cannot be combined with adapter samples");
const headless = lavapipe || diagnostic;
const sampleMemory = lavapipe || process.argv.includes("--samples");
const packIdx = process.argv.indexOf("--pack");
const externalPack = packIdx !== -1 && process.argv[packIdx + 1] ? path.resolve(process.argv[packIdx + 1]) : null;
const work = path.resolve(output);
fs.mkdirSync(work, { recursive: true });
const timeline = path.join(work, "timeline.json");
fs.rmSync(timeline, { force: true });
if (!headless) process.env.OXREACT_FRAME_TIMELINE = timeline;
else delete process.env.OXREACT_FRAME_TIMELINE;
const xdg = fs.mkdtempSync(path.join(work, "xdg-"));

const elements = thousandElements();
const template = JSON.parse(fs.readFileSync(path.join(fixturesDir, "01-basic-shapes.excalidraw"), "utf8"));
const largeScene = path.join(work, "1000.excalidraw");
fs.writeFileSync(largeScene, JSON.stringify({ ...template, elements }));
const scenes = fs
  .readdirSync(fixturesDir)
  .filter((name) => name.endsWith(".excalidraw"))
  .sort()
  .map((name) => {
    const file = path.join(fixturesDir, name);
    return { file, elements: JSON.parse(fs.readFileSync(file, "utf8")).elements.length };
  });
assert.equal(scenes.length, 10, "expected the 10 canonical scenes in tests/excalidraw/fixtures");

const loadAverage = () => os.loadavg().slice(0, 3).map((v) => Number(v.toFixed(2)));
const started = performance.now();
const phases = [];
const reasons = [];
let driver;
let sampler;
let pid;
let finalTree = null;
const loadStart = loadAverage();

let sampleMemoryUnavailableReason = null;

async function snapshot() {
  if (!sampler.checkpoint) return readProcessTreeRss(pid);
  const tree = await sampler.checkpoint();
  if (!tree) throw new Error("native process-tree RSS snapshot unavailable");
  return tree;
}

async function recordPhase(id) {
  const tree = await snapshot();
  let memory = null;
  if (sampleMemory && !sampleMemoryUnavailableReason) {
    try {
      memory = await driver.driver.request("memory.sample");
      if (lavapipe && memory?.gpu) memory.gpu.touchedBytes = readLavapipeTouchedBytes(pid);
    } catch (err) {
      const msg = String(err?.message ?? err);
      if (/unsupported compact control method|unknown method|method not found/i.test(msg)) {
        sampleMemoryUnavailableReason = msg.split("\n")[0];
      } else {
        throw err;
      }
    }
  }
  phases.push({
    id,
    ...(memory ? { memory } : {}),
    rootVmHwmBytes: tree?.rootVmHwmBytes ?? null,
    ...(tree?.rootPeakWorkingSetBytes ? { rootPeakWorkingSetBytes: tree.rootPeakWorkingSetBytes } : {}),
    rootVmRssBytes: tree?.rootVmRssBytes ?? null,
    childRssBytes: tree?.childRssBytes ?? 0,
    processTreeRssBytes: tree?.totalRssBytes ?? null,
    childPids: tree?.childPids ?? [],
    atMs: Number((performance.now() - started).toFixed(1)),
  });
}

try {
  driver = await NativeExcalidraw.launch({
    binaryPath: path.resolve(binary),
    ...(externalPack ? { args: [externalPack] } : {}),
    workDir: work,
    xdgDataHome: xdg,
    headless,
    gpuAdapter: lavapipe ? "software" : "hardware",
    timeoutMs: 30_000,
  });
  pid = driver.driver._child?.pid;
  assert.ok(pid, "the runtime has no pid");
  sampler = startProcessTreeSampler(pid, { intervalMs: 100 });
  await recordPhase("startup");
  if (headless) {
    await driver.driver.waitForSelector('[data-testid="main-menu-trigger"]', 60_000);
    await driver.driver.nextPresented().catch(() => null);
    await sleep(Math.max(0, started + 3000 - performance.now()));
    await recordPhase("settled");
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
      timeoutMs: 15_000,
    });
    await step.check(state, ctx);
  }
  await recordPhase("draw");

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
      timeoutMs: 15_000,
    });
    await sleep(300);
  }
  await recordPhase("scenes");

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
  await recordPhase("large-scene");

  finalTree = await snapshot();
} catch (error) {
  reasons.push(`the workload failed: ${String(error?.message ?? error).split("\n")[0]}`);
  console.error(error);
} finally {
  const stopped = await sampler?.stop() ?? null;
  if (stopped?.rssError) reasons.push(stopped.rssError);
  if (driver) {
    fs.writeFileSync(path.join(work, "runtime.log"), driver.driver.stderrText());
    await driver.close();
  }
  fs.rmSync(xdg, { recursive: true, force: true });

  const workload = headless ? LAVAPIPE_WORKLOAD : MEMORY_WORKLOAD;
  if (phases.length !== workload.length) {
    reasons.push(`${phases.length} of ${workload.length} workload phases finished`);
  }

  let adapter = phases[0]?.memory?.gpu?.adapter ?? null;
  if (!headless) {
    try {
      adapter = JSON.parse(fs.readFileSync(timeline, "utf8")).adapter ?? adapter;
    } catch {
      reasons.push("the runtime wrote no frame timeline");
    }
  }

  const peakProcessTreeRssBytes = stopped?.peakProcessTreeRssBytes ?? null;
  if (typeof peakProcessTreeRssBytes !== "number") {
    reasons.push("host reported no process-tree peak RSS");
  }

  const sampledMaxBytes = {};
  if (sampleMemory && !sampleMemoryUnavailableReason) {
    const owners = {
      gpu: lavapipe
        ? ["allocatedBytes", "reservedBytes", "canvasTextureBytes", "touchedBytes"]
        : ["allocatedBytes", "reservedBytes", "canvasTextureBytes"],
      v8: ["usedBytes", "totalBytes", "physicalBytes", "externalBytes"],
      process: ["vmHwmBytes", "vmRssBytes"],
      engine: ["usedBytes", "totalBytes", "mallocSize", "memoryUsedSize"],
    };
    for (const [owner, fields] of Object.entries(owners)) {
      const hasOwner = phases.some((p) => p.memory && p.memory[owner] && typeof p.memory[owner] === "object");
      if (!hasOwner && owner !== "gpu") continue;
      sampledMaxBytes[owner] = Object.fromEntries(
        fields.map((field) => {
          const values = phases.map((p) => p.memory?.[owner]?.[field]).filter(Number.isFinite);
          return [field, values.length ? Math.max(...values) : null];
        }),
      );
    }
  }

  const summary = {
    valid: reasons.length === 0,
    headless,
    ...(diagnostic ? { diagnostic: "headless-rss", promotionEligible: false } : {}),
    ...(sampleMemoryUnavailableReason ? { sampleMemoryUnavailableReason } : {}),
    invalidReasons: reasons,
    peakBytes: peakProcessTreeRssBytes,
    peakProcessTreeRssBytes,
    peakMiB: typeof peakProcessTreeRssBytes === "number" ? Number((peakProcessTreeRssBytes / 1048576).toFixed(1)) : null,
    method: {
      linux: "max(sampled recursive process-tree VmRSS every 100 ms, root VmHWM + max child VmRSS)",
      win32: "max(sampled tree working set, root PeakWorkingSet64 + maximum simultaneous child working set)",
      darwin: "maximum sampled recursive process-tree resident bytes (ps RSS KiB × 1024)",
    }[process.platform],
    ...(stopped?.residency ? {
      residency: stopped.residency,
      rootPeakWorkingSetBytes: stopped.rootPeakWorkingSetBytes,
      ...(stopped.rssError ? { rssError: stopped.rssError } : {}),
    } : {}),
    sampledPeakTreeRssBytes: stopped?.sampledPeakTreeRssBytes ?? null,
    rootVmHwmBytes: stopped?.rootVmHwmBytes ?? finalTree?.rootVmHwmBytes ?? null,
    maxChildRssBytes: stopped?.maxChildRssBytes ?? 0,
    observedChildPids: stopped?.observedChildPids ?? [],
    samples: stopped?.samples ?? 0,
    sampleMemory,
    ...(sampleMemory ? { sampledMaxBytes } : {}),
    lavapipe,
    phases,
    workload,
    adapter,
    durationMs: Number((performance.now() - started).toFixed(1)),
    loadStart,
    loadEnd: loadAverage(),
  };

  if (summary.valid && Object.hasOwn(PORTABLE_RSS, process.platform)) {
    const problem = portableRssProblem(summary, process.platform, headless);
    if (problem) {
      reasons.push(problem);
      summary.valid = false;
    }
  }
  fs.writeFileSync(path.join(work, "summary.json"), `${JSON.stringify(summary, null, 2)}\n`);
  process.exitCode = summary.valid ? 0 : 1;
}
