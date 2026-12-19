// SPDX-License-Identifier: MIT
// The Popover API behaves as in Chromium: the attribute and methods, events,
// the stack of auto and hint popovers, invokers, the top layer (geometry,
// hit testing and pixels), focus, light dismiss and Escape.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { PNG } from "pngjs";
import { ChromiumDriver } from "./chromium-driver.mjs";
import { OxreactDriver } from "./oxreact-driver.mjs";

const root = fileURLToPath(new URL("../../../", import.meta.url));
const fixture = path.join(root, "tests/fixtures/popover");
const SIZE = { width: 520, height: 400 };

async function scenario(driver, name) {
  await driver.eval(`run(${JSON.stringify(name)})`);
  const deadline = Date.now() + 15_000;
  while (!(await driver.eval("window.__done === true"))) {
    assert.ok(Date.now() < deadline, `scenario ${name} never finished`);
    await new Promise((resolve) => setTimeout(resolve, 50));
  }
  return JSON.parse(await driver.eval("JSON.stringify(window.__log)"));
}

async function both(body) {
  const chromium = await ChromiumDriver.launch({ distDir: fixture, ...SIZE });
  const suffix = process.platform === "win32" ? ".exe" : "";
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "popover-"));
  let native;
  try {
    const pack = path.join(work, "popover.oxpak");
    execFileSync(process.env.OXREACT_BIN ?? path.join(root, "target/debug/oxreact" + suffix),
      ["pack", fixture, "--out", pack], { timeout: 15_000 });
    native = await OxreactDriver.launch({
      binaryPath: process.env.OXREACT_RUNTIME_BIN ?? path.join(root, "target/debug/oxreact-runtime" + suffix),
      args: [pack], ...SIZE, gpuAdapter: process.env.OXREACT_GPU_ADAPTER,
    });
    await body(chromium, native);
  } finally {
    await native?.close();
    await chromium.close();
    fs.rmSync(work, { recursive: true, force: true });
  }
}

const gated = { skip: process.env.OXREACT_GPU_TESTS !== "1", timeout: 120_000 };

for (const name of ["types", "events", "stack", "invokers", "layout", "trace", "overflow", "dialogs", "focus"]) {
  test(`popover ${name} match Chromium`, gated, async () => {
    await both(async (chromium, native) => {
      assert.deepEqual(await scenario(native, name), await scenario(chromium, name));
    });
  });
}

function pixel(png, x, y) {
  const at = (y * png.width + x) * 4;
  return [...png.data.subarray(at, at + 4)];
}

test("a popover is above a fixed element with the highest z-index, in pixels and in hits", gated, async () => {
  await both(async (chromium, native) => {
    const seen = [];
    for (const driver of [chromium, native]) {
      await scenario(driver, "layout");
      await driver.eval("build(`<div id=a popover=manual class=sized></div><div id=cover></div>`); show('a')".replace("show('a')", "document.getElementById('a').showPopover()"));
      await driver.waitForIdle();
      const png = PNG.sync.read(await driver.screenshot());
      seen.push({
        center: pixel(png, 260, 200), corner: pixel(png, 4, 4), border: pixel(png, 204, 200),
        hit: await driver.eval("document.elementFromPoint(260, 200).id"),
        cornerHit: await driver.eval("document.elementFromPoint(4, 4).id"),
      });
    }
    assert.deepEqual(seen[1], seen[0]);
    assert.deepEqual(seen[0].corner, [255, 0, 0, 255], "the cover is red");
    assert.equal(seen[0].hit, "a");
  });
});

async function center(driver, name) {
  const rect = await driver.queryRect(`#${name}`);
  return { x: Math.round(rect.x + rect.width / 2), y: Math.round(rect.y + rect.height / 2) };
}

test("light dismiss and Escape match Chromium", gated, async () => {
  await both(async (chromium, native) => {
    const runs = [];
    for (const driver of [chromium, native]) {
      const steps = [];
      // A show returns before its toggle task runs. Another input can close
      // the popover and coalesce those events. These steps exercise distinct
      // interactions, while the events scenario covers same-task changes.
      const waitForToggle = async (name, state) => {
        const deadline = Date.now() + 5_000;
        while (!(await driver.eval(`sawToggle(${JSON.stringify(name)}, ${JSON.stringify(state)})`))) {
          assert.ok(Date.now() < deadline, `missing toggle for ${name} ${state}`);
          await driver.waitForIdle(1);
        }
      };
      const show = async (name) => {
        await driver.eval(`show(${JSON.stringify(name)})`);
        await waitForToggle(name, "open");
      };
      const note = async (label, toggle) => {
        if (toggle) await waitForToggle("a", toggle);
        await driver.waitForIdle();
        steps.push([label, await driver.eval("state()"), await driver.eval("JSON.stringify(take())")]);
      };
      await driver.eval("prepare.light()");
      await show("a");
      await driver.waitForIdle();
      await driver.click(await center(driver, "ab"));
      await note("click inside");
      await driver.click(await center(driver, "out"));
      await note("click outside", "closed");
      await show("a");
      await show("b");
      await note("b closed a? (siblings)");
      await show("m");
      await show("a");
      await driver.click({ x: 300, y: 390 });
      await note("click empty page", "closed");
      await show("a");
      await driver.click(await center(driver, "inv"));
      await note("click the invoker of a showing popover", "closed");
      await driver.click(await center(driver, "inv"));
      await note("click the invoker again", "open");
      await driver.press("Escape");
      await note("escape", "closed");
      await driver.eval("show('m')"); // Already open, so there is no new toggle.
      await show("a");
      await driver.press("Escape");
      await note("escape closes the topmost only", "closed");
      await driver.press("Escape");
      await note("escape again leaves the manual popover");
      await driver.eval("document.addEventListener('keydown', (e) => e.preventDefault(), { once: true })");
      await show("a");
      await driver.press("Escape");
      await note("a canceled escape keeps it");
      runs.push(steps);
    }
    assert.deepEqual(runs[1], runs[0]);
  });
});
