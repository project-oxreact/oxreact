// SPDX-License-Identifier: MIT
// Isolated first-working-interaction driver (intended to run inside
// scripts/nested-hyprland.sh for windowed hardware runs, or directly for
// headless software runs). Measures process start -> mount ready -> first real
// pointer interaction -> verified DOM change -> presented frame.

import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

import { OxreactDriver } from "../../tests/compat/src/oxreact-driver.mjs";
import { parseStartupProfile } from "../../tests/excalidraw/src/measure.mjs";
import { isPresentationReceipt, startProcessTreeSampler } from "./benchmark-workloads.mjs";

const [binary, output] = process.argv.slice(2);
assert.ok(binary, "pass the binary path");
assert.ok(output, "pass the output directory");

const flagValue = (name, fallback) => {
  const idx = process.argv.indexOf(name);
  return idx !== -1 && process.argv[idx + 1] ? process.argv[idx + 1] : fallback;
};

const headless = process.argv.includes("--headless");
const adapter = flagValue("--adapter", headless ? "software" : "hardware");
const width = Number(flagValue("--width", "1280"));
const height = Number(flagValue("--height", "800"));
const pack = flagValue("--pack", null);
const selector = flagValue("--selector", '[data-testid="main-menu-trigger"]');
const verifyJs = flagValue(
  "--verify-js",
  `Boolean(document.querySelector('[data-testid="image-export-button"]') || document.querySelector('[role="menu"]'))`,
);
const timeoutMs = Number(flagValue("--timeout-ms", "45000"));

const work = path.resolve(output);
fs.mkdirSync(work, { recursive: true });
const xdg = fs.mkdtempSync(path.join(work, "xdg-"));
const loadAverage = () => os.loadavg().slice(0, 3).map((v) => Number(v.toFixed(2)));

const loadStart = loadAverage();
const started = performance.now();
const reasons = [];
const attempts = [];
const elapsedMs = () => Number((performance.now() - started).toFixed(2));
let driver;
let sampler;
let mountReadyMs = null;
let firstWorkingInteractionMs = null;
let presentation = null;
let phases = {};
let verified = false;
let memory = null;

try {
  const args = pack ? [path.resolve(pack)] : [];
  driver = await OxreactDriver.launch({
    binaryPath: path.resolve(binary),
    args,
    headless,
    width,
    height,
    gpuAdapter: adapter,
    env: {
      ...process.env,
      XDG_DATA_HOME: xdg,
      OXREACT_STARTUP_PROFILE: "1",
    },
    timeoutMs,
  });
  // Keep external RSS observers out of latency measurements. The dedicated
  // memory driver collects process-tree peaks on all three desktops.
  if (process.platform === "linux" && driver._child?.pid) {
    sampler = startProcessTreeSampler(driver._child.pid, { intervalMs: 50 });
  }
  await driver.waitForSelector(selector, timeoutMs);
  mountReadyMs = elapsedMs();

  // Click the target and verify the observable DOM update + presented frame.
  const rect = await driver.queryRect(selector);
  if (!rect) throw new Error(`missing click target ${selector}`);
  const cx = rect.x + rect.width / 2;
  const cy = rect.y + rect.height / 2;
  for (let attempt = 0; attempt < 2 && !verified; attempt += 1) {
    if (!headless) {
      await driver.move(cx, cy);
      await new Promise((r) => setTimeout(r, 30));
    }
    // A pre-existing success state is no evidence of a working click.
    if (attempt === 0 && await driver.eval(verifyJs)) {
      throw new Error("interaction verification expression was already truthy before clicking target");
    }
    const record = { clickStartedMs: elapsedMs(), clickAcknowledgedMs: null, polls: 0, verifiedMs: null };
    attempts.push(record);
    await driver.click({ x: cx, y: cy });
    record.clickAcknowledgedMs = elapsedMs();
    const deadline = performance.now() + 4000;
    while (performance.now() < deadline) {
      record.polls += 1;
      verified = Boolean(await driver.eval(verifyJs));
      if (verified) {
        record.verifiedMs = elapsedMs();
        break;
      }
      await new Promise((r) => setTimeout(r, 25));
    }
  }
  if (!verified) {
    reasons.push("interaction verification expression remained falsy after clicking target");
  } else {
    // The DOM check alone cannot prove presentation. Keep the driver's
    // elapsed time separate from the runtime's monotonic timestamp.
    const receipt = await driver.request("frame.nextPresented", {}, 3000);
    if (!isPresentationReceipt(receipt)) throw new Error("invalid frame.nextPresented acknowledgement");
    presentation = { frameId: receipt.frameId, presentedAtMs: receipt.presentedAtMs };
    // Always include earlier attempts, polling and the final acknowledgement.
    firstWorkingInteractionMs = elapsedMs();
  }
  memory = sampler ? sampler.stop() : null;
  phases = parseStartupProfile(driver.stderrText());
} catch (error) {
  sampler?.stop();
  reasons.push(String(error?.message ?? error).split("\n")[0]);
  console.error(error);
} finally {
  if (driver) {
    fs.writeFileSync(path.join(work, "runtime.log"), driver.driver?.stderrText?.() ?? driver.stderrText());
    await driver.close();
  }
  fs.rmSync(xdg, { recursive: true, force: true });
}

const observedEngine = Object.keys(phases).some((k) => /\bv8\b/i.test(k))
  ? "v8"
  : Object.keys(phases).some((k) => /\bcompact\b/i.test(k))
    ? "quickjs-ng"
    : null;

const summary = {
  valid: reasons.length === 0 && verified && firstWorkingInteractionMs !== null,
  invalidReasons: reasons,
  verified,
  mountReadyMs,
  attempts,
  firstWorkingInteractionMs,
  presentation,
  peakProcessTreeRssBytes: memory?.peakProcessTreeRssBytes ?? null,
  rootVmHwmBytes: memory?.rootVmHwmBytes ?? null,
  observedChildPids: memory?.observedChildPids ?? [],
  phases,
  observedEngine,
  loadStart,
  loadEnd: loadAverage(),
};

fs.writeFileSync(path.join(work, "summary.json"), `${JSON.stringify(summary, null, 2)}\n`);
process.exitCode = summary.valid ? 0 : 1;
