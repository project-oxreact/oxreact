// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright-core";
import { PNG } from "pngjs";
import { chromiumRenderOptions, findChromiumPath } from "../../../scripts/chromium-path.mjs";

const fixture = new URL("../fixtures/border-bevels.html", import.meta.url);
const viewport = { width: 490, height: 470 };
const suffix = process.platform === "win32" ? ".exe" : "";
const bin = process.env.OXREACT_BIN || fileURLToPath(new URL(`../../../target/debug/oxreact${suffix}`, import.meta.url));
const runtime = process.env.OXREACT_RUNTIME_BIN || fileURLToPath(new URL(`../../../target/debug/oxreact-runtime${suffix}`, import.meta.url));

// Two things differ in the corners whatever the colours: Chromium antialiases
// the mitre between two sides, and Oxreact rounds the outer corners of
// outlines.
function corner(boxes, x, y, pixel) {
  return boxes.some((box) => {
    const left = x - box.x;
    const right = box.x + box.width - x;
    const top = y - box.y;
    const bottom = box.y + box.height - y;
    if (Math.min(left, right, top, bottom) < 0) return false;
    if (box.outline) return Math.min(left, right) < box.outline && Math.min(top, bottom) < box.outline;
    const [t, r, b, l] = box.widths;
    return [[left, l, top, t], [right, r, top, t], [right, r, bottom, b], [left, l, bottom, b]]
      .some(([dx, width, dy, height]) => dx <= width && dy <= height &&
        Math.abs(dx / width - dy / height) / Math.hypot(1 / width, 1 / height) < 0.75 * pixel);
  });
}

test("inset, outset, groove and ridge borders shade like Chromium", {
  skip: process.env.OXREACT_GPU_TESTS !== "1", timeout: 90_000,
}, async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ox-bevels-"));
  const browser = await chromium.launch({ executablePath: findChromiumPath(), ...chromiumRenderOptions() });
  try {
    for (const dpr of [1, 2]) {
      const page = await browser.newPage({ viewport, deviceScaleFactor: dpr });
      await page.goto(fixture.href);
      const expected = PNG.sync.read(await page.screenshot());
      const boxes = await page.evaluate(() => [...document.querySelectorAll(".row > div, iframe, hr")].map((element) => {
        const rect = element.getBoundingClientRect();
        const style = getComputedStyle(element);
        const outline = style.outlineStyle === "none" ? 0 : parseFloat(style.outlineWidth);
        return {
          x: rect.x - outline, y: rect.y - outline,
          width: rect.width + 2 * outline, height: rect.height + 2 * outline, outline,
          widths: ["Top", "Right", "Bottom", "Left"].map((side) => outline || parseFloat(style[`border${side}Width`])),
        };
      }));
      const out = path.join(dir, `native-${dpr}.png`);
      execFileSync(bin, ["screenshot", fileURLToPath(fixture), "--runtime", runtime,
        "--width", String(viewport.width), "--height", String(viewport.height), "--dpr", String(dpr),
        "--gpu-adapter", process.env.OXREACT_GPU_ADAPTER || "software", "--out", out, "--timeout", "30"], {
        timeout: 35_000, env: { ...process.env, XDG_DATA_HOME: dir },
      });
      const actual = PNG.sync.read(fs.readFileSync(out));
      if (process.env.OXREACT_BEVEL_OUT) {
        fs.writeFileSync(path.join(process.env.OXREACT_BEVEL_OUT, `expected-${dpr}.png`), PNG.sync.write(expected));
        fs.writeFileSync(path.join(process.env.OXREACT_BEVEL_OUT, `actual-${dpr}.png`), PNG.sync.write(actual));
      }
      assert.deepEqual([actual.width, actual.height], [expected.width, expected.height]);
      // A channel differs when it is off by more than rounding.
      const wrong = [];
      for (let i = 0; i < actual.data.length; i += 4) {
        if ([0, 1, 2].every((c) => Math.abs(actual.data[i + c] - expected.data[i + c]) <= 2)) continue;
        const x = (i / 4) % actual.width;
        const y = Math.floor(i / 4 / actual.width);
        if (!corner(boxes, (x + 0.5) / dpr, (y + 0.5) / dpr, 1 / dpr)) wrong.push([x, y]);
      }
      assert.equal(wrong.length, 0, `${wrong.length} pixels differ at DPR ${dpr}, first ${JSON.stringify(wrong.slice(0, 12))}`);
      await page.close();
    }
  } finally {
    await browser.close();
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
