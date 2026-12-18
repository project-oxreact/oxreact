// SPDX-License-Identifier: MIT
// Records a journal tap of the unmodified apps/virtual-list running in the
// real V8 runtime, headless, for the UIIR shadow (roadmap M6). The tap holds
// the exact flush bytes the JavaScript DOM sent to the mirror, so the shadow
// and the mirror differential test run on real React output.
//
// usage: node tests/aot/uiir/record.mjs --binary <app built with
//          --developer-hooks> --out <file.oxjtap> [--width 800 --height 600]
//          [--checkpoints <file.json>]
//
// Acceptance trace (roadmap "Worked example"): open at the first row, wheel
// far enough to replace every initially mounted row, jump near the end,
// wheel back a little, return to the top. Headless test control has no
// window resize, so a second recording at another size stands in for it.

import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { parseArgs } from "node:util";
import { OxreactDriver } from "../../compat/src/oxreact-driver.mjs";

const SCROLLER = '[data-testid="scroll-container"]';

export async function snapshot(driver) {
  return driver.eval(`(() => {
    const scroller = document.querySelector('${SCROLLER}');
    const rows = Array.from(document.querySelectorAll('[data-testid="virtual-row"]'));
    return {
      scrollTop: Math.round(scroller.scrollTop),
      mounted: rows.length,
      first: document.querySelector('[data-testid="first-visible-row"]').textContent,
      indices: rows.map((row) => Number(row.getAttribute("data-index"))),
      labels: rows.slice(0, 3).map((row) => row.textContent),
    };
  })()`);
}

async function settle(driver, frames = 3) {
  // The virtualizer re-renders on scroll; wait for presented frames rather
  // than idle, then for idle with a bound.
  for (let i = 0; i < frames; i++) await driver.nextPresented();
  await driver.waitForIdle(2).catch(() => {});
}

export async function runTrace(driver, { wheelSteps = 16, wheelDelta = 400 } = {}) {
  const checkpoints = [];
  const mark = async (name) => {
    const state = await snapshot(driver);
    checkpoints.push({ name, ...state });
    return state;
  };
  await driver.waitForSelector('[data-testid="virtual-row"]');
  await driver.waitForIdle(2);
  const top = await mark("top");
  assert.equal(top.indices[0], 0);

  const rect = await driver.queryRect(SCROLLER);
  const [x, y] = [rect.x + rect.width / 2, rect.y + rect.height / 2];
  for (let i = 0; i < wheelSteps; i++) {
    await driver.wheel(x, y, 0, wheelDelta);
    await settle(driver, 2);
  }
  const scrolled = await mark("scrolled");
  const initial = new Set(top.indices);
  assert.ok(
    scrolled.indices.every((index) => !initial.has(index)),
    "every initially mounted row was replaced",
  );

  await driver.eval(`document.querySelector('${SCROLLER}').scrollTop = 1e9`);
  await settle(driver);
  const end = await mark("near-end");
  assert.ok(end.indices.includes(9999), "the last row is mounted");

  for (let i = 0; i < 4; i++) {
    await driver.wheel(x, y, 0, -wheelDelta);
    await settle(driver, 2);
  }
  await mark("back-from-end");

  await driver.eval(`document.querySelector('${SCROLLER}').scrollTop = 0`);
  await settle(driver);
  const back = await mark("top-again");
  assert.deepEqual(back.indices, top.indices);
  return checkpoints;
}

async function main() {
  const { values } = parseArgs({
    options: {
      binary: { type: "string" },
      out: { type: "string" },
      width: { type: "string", default: "800" },
      height: { type: "string", default: "600" },
      checkpoints: { type: "string" },
    },
  });
  assert.ok(values.binary && values.out, "--binary and --out are required");
  fs.mkdirSync(path.dirname(path.resolve(values.out)), { recursive: true });
  const driver = await OxreactDriver.launch({
    binaryPath: values.binary,
    args: ["--record-journal", values.out],
    width: Number(values.width),
    height: Number(values.height),
    headless: true,
    timeoutMs: 30_000,
  });
  let checkpoints;
  try {
    checkpoints = await runTrace(driver);
  } finally {
    await driver.close();
  }
  const summary = {
    binary: values.binary,
    tap: values.out,
    viewport: [Number(values.width), Number(values.height)],
    checkpoints,
  };
  if (values.checkpoints) fs.writeFileSync(values.checkpoints, JSON.stringify(summary, null, 2));
  console.log(JSON.stringify({ tap: values.out, checkpoints: checkpoints.map((c) => [c.name, c.mounted, c.indices[0]]) }));
}

if (import.meta.url === `file://${process.argv[1]}`) {
  await main();
}
