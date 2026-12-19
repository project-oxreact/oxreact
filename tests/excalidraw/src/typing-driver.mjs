// SPDX-License-Identifier: MIT
// One typing-latency run: launches the target windowed on the hardware
// adapter with the frame timeline on, types typing.mjs's text at its fixed
// cadence through test control, checks the text arrived, quits, and writes
// the attributed latencies to <output>/summary.json.
//
// Usage (inside the nested Hyprland that scripts/nested-hyprland.sh starts;
// scripts/measure-excalidraw.sh --typing runs it):
//   node tests/excalidraw/src/typing-driver.mjs excalidraw <packed-excalidraw> <output-dir>
//   node tests/excalidraw/src/typing-driver.mjs textarea <oxreact-runtime> <output-dir> <textarea.oxpak>

import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { setTimeout as sleep } from "node:timers/promises";

import { typingUploads } from "../../../scripts/aot/benchmark-uploads.mjs";
import { OxreactDriver, keyToCode } from "../../compat/src/oxreact-driver.mjs";
import { NativeExcalidraw } from "./flow/drivers.mjs";
import { TYPING_HOLD_MS, summarizeTypingRun, typingSchedule, typingText } from "./typing.mjs";

const [target, binary, output, pack] = process.argv.slice(2);
assert.ok(["excalidraw", "textarea"].includes(target), "the target is excalidraw or textarea");
assert.ok(binary && output, "pass the binary and the output directory");
assert.ok(target !== "textarea" || pack, "the textarea target needs its pack");

const work = path.resolve(output);
fs.mkdirSync(work, { recursive: true });
const timelinePath = path.join(work, "timeline.json");
fs.rmSync(timelinePath, { force: true });
process.env.OXREACT_FRAME_TIMELINE = timelinePath;
// Typing runs at the display's own cadence.
delete process.env.OXREACT_FRAME_TIMELINE_HZ;
const xdg = fs.mkdtempSync(path.join(work, "xdg-"));
const loadAverage = () => os.loadavg().slice(0, 3);
const text = typingText();

async function until(predicate, label, timeoutMs = 10_000) {
  const deadline = performance.now() + timeoutMs;
  while (performance.now() < deadline) {
    if (await predicate()) return;
    await sleep(50);
  }
  throw new Error(`timed out waiting for ${label}`);
}

let app;
let control;
let readText;
let finalText = null;
let loadStart;
let loadEnd;
const reasons = [];
try {
  if (target === "excalidraw") {
    app = await NativeExcalidraw.launch({
      binaryPath: path.resolve(binary),
      workDir: work,
      xdgDataHome: xdg,
      headless: false,
      gpuAdapter: "hardware",
      timeoutMs: 20_000,
    });
    control = app.driver;
    await app.selectTool("text");
    const rect = await app.canvasRect();
    // Below the tool's properties panel, where the e2e flow places its text.
    await app.clickPoint({ x: rect.x + rect.width * 0.25, y: rect.y + rect.height * 0.78 });
    await until(
      () => control.eval(`document.activeElement === document.querySelector("textarea.excalidraw-wysiwyg")`),
      "the focused text editor",
    );
    readText = `document.querySelector("textarea.excalidraw-wysiwyg")?.value ?? null`;
  } else {
    control = await OxreactDriver.launch({
      binaryPath: path.resolve(binary),
      args: [path.resolve(pack)],
      headless: false,
      width: 1280,
      height: 800,
      gpuAdapter: "hardware",
      env: { XDG_DATA_HOME: xdg },
      timeoutMs: 20_000,
    });
    await control.waitForSelector("#editor", 20_000);
    await control.nextPresented();
    await until(
      () => control.eval(`(document.getElementById("editor").focus(), document.activeElement?.id === "editor")`),
      "the focused textarea",
    );
    readText = `document.getElementById("editor").value`;
  }
  await sleep(500);

  // Each key held TYPING_HOLD_MS, on a fixed schedule: a slow round trip
  // delays only its own key.
  const schedule = typingSchedule(text.length);
  loadStart = loadAverage();
  const start = performance.now();
  for (const [index, character] of [...text].entries()) {
    const at = start + schedule[index];
    const key = { key: character, code: keyToCode(character), modifiers: 0 };
    await sleep(Math.max(0, at - performance.now()));
    await control.request("input.key", { kind: "down", ...key, text: character });
    await sleep(Math.max(0, at + TYPING_HOLD_MS - performance.now()));
    await control.request("input.key", { kind: "up", ...key });
  }
  loadEnd = loadAverage();
  await sleep(500);
  finalText = await control.eval(readText);
} catch (error) {
  reasons.push(`the run failed: ${error.message.split("\n")[0]}`);
  console.error(error);
} finally {
  if (control) fs.writeFileSync(path.join(work, "runtime.log"), control.stderrText());
  await (app ?? control)?.close();
  fs.rmSync(xdg, { recursive: true, force: true });
}

let timeline = null;
try {
  timeline = JSON.parse(fs.readFileSync(timelinePath, "utf8"));
} catch {
  reasons.push("the runtime wrote no frame timeline");
}
const run = summarizeTypingRun(timeline, { typed: text, finalText });
const summary = {
  target,
  ...run,
  gpuUploads: typingUploads(timeline, run.keys),
  valid: run.valid && reasons.length === 0,
  invalidReasons: [...reasons, ...run.invalidReasons],
  loadStart,
  loadEnd,
};
console.log(
  `${target}: ${summary.valid ? "valid" : `INVALID (${summary.invalidReasons.join("; ")})`}, ` +
    `${summary.count} keys, p50 ${summary.p50Ms} ms, p95 ${summary.p95Ms} ms, max ${summary.maxMs} ms`,
);
fs.writeFileSync(path.join(work, "summary.json"), `${JSON.stringify(summary, null, 2)}\n`);
process.exitCode = summary.valid ? 0 : 1;
