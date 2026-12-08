// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { spawnSync } from "node:child_process";
import test from "node:test";
import { chromium } from "playwright-core";
import { PNG } from "pngjs";
import { chromiumRenderOptions, findChromiumPath, pinnedChromium } from "../../../scripts/chromium-path.mjs";

const evidence = process.env.OXREACT_SCROLLBAR_EVIDENCE;
const headless = process.env.OXREACT_WINDOW_TESTS !== "1";

test("comparison drivers default to visible chrome and preserve the hidden override", () => {
  const previous = process.env.OXREACT_VISIBLE_SCROLLBARS;
  try {
    for (const [flag, visible] of [[undefined, true], ["0", false], ["1", true]]) {
      if (flag === undefined) delete process.env.OXREACT_VISIBLE_SCROLLBARS;
      else process.env.OXREACT_VISIBLE_SCROLLBARS = flag;
      const options = chromiumRenderOptions();
      assert.equal(options.ignoreDefaultArgs.includes("--hide-scrollbars"), visible);
      assert.equal(options.args.includes("--hide-scrollbars"), !visible);
    }
  } finally {
    if (previous === undefined) delete process.env.OXREACT_VISIBLE_SCROLLBARS;
    else process.env.OXREACT_VISIBLE_SCROLLBARS = previous;
  }
});

for (const visible of [false, true]) {
  const mode = visible ? "visible" : "hidden";
  test(`Chromium scrollbar geometry and pixels (${mode})`, { timeout: 30_000 }, async () => {
    const options = chromiumRenderOptions({ headless, visibleScrollbars: visible });
    const browser = await chromium.launch({ executablePath: findChromiumPath(), ...options, args: [...options.args, "--enable-automation"] });
    try {
      const page = await browser.newPage({ viewport: { width: 400, height: 320 }, deviceScaleFactor: 1 });
      await page.goto(new URL("../fixtures/scrollbars.html", import.meta.url).href);
      await page.mouse.move(300, 200);
      const cdp = await browser.newBrowserCDPSession();
      const version = await cdp.send("Browser.getVersion");
      assert.equal(version.product.split("/")[1], pinnedChromium().browserVersion);
      const { arguments: switches } = await cdp.send("Browser.getBrowserCommandLine");
      assert.equal(switches.includes("--hide-scrollbars"), !visible);
      const profile = process.platform === "darwin"
        ? spawnSync("defaults", ["read", "-g", "AppleShowScrollBars"], { encoding: "utf8" }).stdout.trim() || "system default"
        : null;
      const report = {
        platform: process.platform, release: os.release(), profile, product: version.product,
        revision: version.revision, headless, visible, dpr: await page.evaluate(() => devicePixelRatio),
        switches: switches.filter(arg => /scrollbar|headless|ozone-platform/i.test(arg)),
        focused: await page.evaluate(() => document.hasFocus()),
        gutters: {}, pixels: {},
      };
      if (evidence) fs.mkdirSync(evidence, { recursive: true });
      for (const width of ["auto", "thin", "none", "stable", "both", "custom"]) {
        report.gutters[width] = await page.evaluate(width => {
          const root = document.documentElement;
          const box = document.getElementById("scroller");
          const empty = width === "stable" || width === "both";
          document.getElementById("content").hidden = empty;
          root.className = box.className = width === "custom" ? "custom" : "";
          root.style.scrollbarWidth = box.style.scrollbarWidth = ["none", "thin"].includes(width) ? width : "auto";
          box.style.scrollbarGutter = empty ? (width === "both" ? "stable both-edges" : "stable") : "auto";
          return [innerWidth - root.clientWidth, box.offsetWidth - box.clientWidth,
            box.offsetHeight - box.clientHeight, box.clientLeft];
        }, width);
        if (evidence && ["auto", "thin"].includes(width)) {
          await page.screenshot({ path: path.join(evidence, `${mode}-${width}.png`) });
        }
      }
      const { auto, thin, none, stable, both, custom } = report.gutters;
      assert.deepEqual(none, [0, 0, 0, 0]);
      assert.deepEqual(auto, [auto[0], auto[0], auto[0], 0]);
      assert.deepEqual(thin, [thin[0], thin[0], thin[0], 0]);
      if (visible && process.platform === "darwin" && profile !== "Always") {
        assert.ok(auto[0] === 0 || auto[0] === 15);
        assert.equal(thin[0], auto[0] === 0 ? 0 : 11);
      } else {
        assert.equal(auto[0], visible ? 15 : 0);
        assert.equal(thin[0], visible ? (process.platform === "darwin" ? 11 : 10) : 0);
      }
      if (visible) assert.equal(stable[1], auto[0]);
      assert.deepEqual(both, [stable[0], 2 * stable[1], 0, stable[1]]);
      assert.deepEqual(custom, visible ? [auto[0] === 0 ? 0 : 23, 23, 11, 0] : [0, 0, 0, 0]);
      assert.equal(await page.locator("#scroller").evaluate(el =>
        getComputedStyle(el, "::-webkit-scrollbar").width), "23px");
      for (const [state, expected] of [["rest", "ff0000"], ["hover", "00ff00"], ["pressed", "ffff00"]]) {
        if (state === "hover") await page.mouse.move(110, 8);
        if (state === "pressed") await page.mouse.down();
        const buffer = await page.screenshot();
        const png = PNG.sync.read(buffer);
        const offset = (8 * png.width + 110) * 4;
        report.pixels[state] = png.data.toString("hex", offset, offset + 3);
        if (evidence) fs.writeFileSync(path.join(evidence, `${mode}-${state}.png`), buffer);
        assert.equal(report.pixels[state], visible ? expected : "eeffbb");
      }
      await page.mouse.up();
      await page.mouse.move(300, 200);
      // Standard scrollbar styling changes the used chrome. The authored
      // pseudo declarations are still observable through getComputedStyle.
      for (const [property, value, expected] of [
        ["scrollbar-width", "thin", thin], ["scrollbar-width", "none", none],
        ["scrollbar-color", "red blue", auto], ["scrollbar-color", "auto", custom],
      ]) {
        const metrics = await page.locator("#scroller").evaluate((box, [property, value]) => {
          box.removeAttribute("style");
          box.style.setProperty(property, value);
          return [box.offsetWidth - box.clientWidth, box.offsetHeight - box.clientHeight,
            getComputedStyle(box, "::-webkit-scrollbar").width,
            getComputedStyle(box, "::-webkit-scrollbar-thumb").backgroundColor];
        }, [property, value]);
        assert.deepEqual(metrics, [...expected.slice(1, 3), "23px", "rgb(255, 0, 0)"]);
      }
      if (evidence) fs.writeFileSync(path.join(evidence, `${mode}.json`), JSON.stringify(report, null, 2) + "\n");
    } finally {
      await browser.close();
    }
  });
}
