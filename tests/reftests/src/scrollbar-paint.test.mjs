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

const fixture = new URL("../fixtures/scrollbar-paint.html", import.meta.url);
const viewport = { width: 400, height: 320 };
const suffix = process.platform === "win32" ? ".exe" : "";
const bin = process.env.OXREACT_BIN || fileURLToPath(new URL(`../../../target/debug/oxreact${suffix}`, import.meta.url));
const runtime = process.env.OXREACT_RUNTIME_BIN || fileURLToPath(new URL(`../../../target/debug/oxreact-runtime${suffix}`, import.meta.url));

test("native scrollbar parts match visible Chromium at both device scales", {
  skip: process.env.OXREACT_GPU_TESTS !== "1", timeout: 90_000,
}, async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ox-scrollbars-"));
  const browser = await chromium.launch({ executablePath: findChromiumPath(), ...chromiumRenderOptions({ visibleScrollbars: true }) });
  try {
    for (const dpr of [1, 1.5]) {
      const page = await browser.newPage({ viewport, deviceScaleFactor: dpr });
      await page.goto(fixture.href);
      await page.mouse.move(375, 300);
      const expected = PNG.sync.read(await page.screenshot());
      const out = path.join(dir, "native.png");
      execFileSync(bin, ["screenshot", fileURLToPath(fixture), "--runtime", runtime, "--width", "400",
        "--height", "320", "--dpr", String(dpr), "--gpu-adapter", process.env.OXREACT_GPU_ADAPTER || "software",
        "--out", out, "--timeout", "30"], {
        timeout: 35_000, env: { ...process.env, OXREACT_VISIBLE_SCROLLBARS: "1", XDG_DATA_HOME: dir },
      });
      const actual = PNG.sync.read(fs.readFileSync(out));
      assert.deepEqual([actual.width, actual.height], [expected.width, expected.height]);
      // Interior samples avoid Skia and the native rasterizer's different edge coverage.
      const probes = [
        ["default track", 110, 79], ["default thumb", 112, 26], ["default arrow", 112, 9],
        ["thin thumb", 234, 19], ["none", 352, 33], ["empty stable gutter", 125, 141],
        ["custom button", 11, 125], ["custom thumb", 11, 138], ["thumb border", 1, 137],
        ["custom track", 12, 200], ["horizontal thumb", 111, 235], ["corner", 10, 235],
        ["positioned sibling", 11, 170], ["standard thumb", 352, 146],
        ["standard track", 352, 204], ["viewport thumb", 392, 42], ["viewport track", 392, 250],
      ];
      const pixel = (image, x, y) => {
        const i = (Math.floor(y * dpr) * image.width + Math.floor(x * dpr)) * 4;
        return Array.from(image.data.subarray(i, i + 4));
      };
      for (const [name, x, y] of probes) {
        assert.deepEqual(pixel(actual, x, y), pixel(expected, x, y), `${name} at (${x}, ${y}), DPR ${dpr}`);
      }
      await page.close();
    }
  } finally {
    await browser.close();
    fs.rmSync(dir, { recursive: true, force: true });
  }
});
