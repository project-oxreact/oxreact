// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright-core";
import { chromiumRenderOptions, findChromiumPath } from "../../../scripts/chromium-path.mjs";
import { encodeModifiers, OxreactDriver } from "./oxreact-driver.mjs";

const page = "<!doctype html><meta charset=utf-8><style>body{font:20px/28px monospace;margin:8px;padding-left:40px}" +
  "p,div{margin:0 0 12px;width:24ch}</style><body></body>";
const hosts = "<p id=o>outside text</p><div id=e contenteditable>alpha two three</div><p id=q>after text</p>" +
  "<div id=f contenteditable>second host</div>";
const alone = "<div id=e contenteditable>alpha two three</div>";
const island = "<div id=e contenteditable>one <span id=i contenteditable=false>isle <span id=n contenteditable>nest</span>" +
  " end</span> two</div><p id=q>after text</p>";
const inline = "<p id=o>out <span id=e contenteditable>edit me</span> tail</p>";
const blocks = "<div id=e contenteditable><div id=a>first line</div><div id=b>second line</div></div><p id=q>after text</p>";
// A point is a character of an element's first text, or an offset in pixels from an element's first line.
const drags = [
  [hosts, [-20, "e", 0], ["e", 8]], [hosts, ["o", 3], ["e", 8]], [hosts, ["o", 3], ["q", 5]],
  [hosts, ["q", 5], ["e", 8]], [hosts, ["e", 8], ["o", 3]], [hosts, ["e", 8], ["q", 5]],
  [hosts, ["e", 8], [-20, "e", 0]], [hosts, ["e", 8], ["f", 3]], [hosts, ["f", 3], ["e", 8]],
  [hosts, ["o", 3], ["f", 3]], [hosts, ["e", 8], [200, "f", 90]], [hosts, [-20, "e", 0], [-20, "f", 0]],
  [hosts, ["o", 3], [400, "e", 0]], [alone, [-20, "e", 0], ["e", 8]],
  [island, ["e", 2], ["i", 3]], [island, ["e", 2], [260, "e", 0]], [island, ["i", 2], ["e", 2]],
  [island, ["i", 2], ["q", 3]], [island, ["q", 3], ["i", 2]], [island, ["i", 2], ["n", 2]],
  [island, ["n", 2], ["i", 2]], [island, ["n", 2], ["e", 2]], [island, ["e", 2], ["n", 2]],
  [inline, ["o", 1], ["e", 4]], [inline, ["e", 4], ["o", 1]],
  [blocks, ["a", 3], ["q", 4]], [blocks, ["q", 4], ["a", 3]], [blocks, [-20, "a", 0], ["b", 4]],
  // Past the top or bottom of a host, where Windows keeps the pointer's horizontal position.
  [blocks, ["b", 4], [60, "a", -40]], [blocks, ["b", 4], ["q", 3]], [blocks, ["b", 4], [400, "a", 0]],
];
// A click, then a shift-click that extends the selection.
const extensions = [
  [hosts, ["q", 5], ["e", 8]], [hosts, ["o", 5], ["e", 8]], [hosts, ["e", 5], ["o", 2]],
];

const locate = point => `(() => {
  const point = ${JSON.stringify(point)};
  if (typeof point[0] === "number") {
    const box = document.getElementById(point[1]).getBoundingClientRect();
    return [box.left + point[0], box.top + 14 + point[2]];
  }
  const range = document.createRange();
  const text = document.getElementById(point[0]).firstChild;
  range.setStart(text, point[1]);
  range.setEnd(text, point[1] + 1);
  const box = range.getBoundingClientRect();
  return [box.left + 1, box.top + box.height / 2];
})()`;
const reset = markup => `(() => {
  document.activeElement.blur();
  getSelection().removeAllRanges();
  document.body.innerHTML = ${JSON.stringify(markup)};
})()`;
const read = `(() => {
  const s = getSelection();
  const name = node => node && (node.nodeType === 3 ?
    node.parentNode.id + ":" + [...node.parentNode.childNodes].indexOf(node) : node.id || node.nodeName);
  return JSON.stringify([name(s.anchorNode), s.anchorOffset, name(s.focusNode), s.focusOffset, s.toString(),
    document.activeElement.id || document.activeElement.nodeName]);
})()`;

test("pointer selections respect editing boundaries and move focus as Chromium does", {
  skip: process.env.OXREACT_GPU_TESTS !== "1", timeout: 120_000,
}, async () => {
  const root = fileURLToPath(new URL("../../../", import.meta.url));
  const suffix = process.platform === "win32" ? ".exe" : "";
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "selection-drag-"));
  let driver;
  let browser;
  try {
    fs.writeFileSync(path.join(work, "index.html"), page);
    const pack = path.join(work, "drag.oxpak");
    execFileSync(process.env.OXREACT_BIN ?? path.join(root, "target/debug/oxreact" + suffix),
      ["pack", work, "--html", path.join(work, "index.html"), "--out", pack], { timeout: 15_000 });
    driver = await OxreactDriver.launch({
      binaryPath: process.env.OXREACT_RUNTIME_BIN ?? path.join(root, "target/debug/oxreact-runtime" + suffix),
      args: [pack], width: 800, height: 600, gpuAdapter: process.env.OXREACT_GPU_ADAPTER,
    });
    await driver.waitForIdle(3);
    browser = await chromium.launch({ executablePath: findChromiumPath(), ...chromiumRenderOptions() });
    const reference = await browser.newPage({ viewport: { width: 800, height: 600 } });
    await reference.setContent(page);
    for (const [markup, from, to] of drags) {
      await reference.evaluate(reset(markup));
      await reference.mouse.move(...await reference.evaluate(locate(from)));
      await reference.mouse.down();
      await reference.mouse.move(...await reference.evaluate(locate(to)), { steps: 5 });
      const expected = await reference.evaluate(read);
      await reference.mouse.up();

      await driver.eval(reset(markup));
      await driver.waitForIdle(2);
      const [x, y] = await driver.eval(locate(from));
      const [endX, endY] = await driver.eval(locate(to));
      await driver.drag({ x, y }, { x: endX, y: endY }, 5);
      await driver.waitForIdle(2);
      assert.equal(await driver.eval(read), expected, `${JSON.stringify([from, to])} ${markup}`);
    }
    // A click where there is no text beside a host.
    for (const [markup, from, to] of [...extensions, [hosts, [400, "e", 0]]]) {
      await reference.evaluate(reset(markup));
      await reference.mouse.click(...await reference.evaluate(locate(from)));
      if (to) {
        await reference.keyboard.down("Shift");
        await reference.mouse.click(...await reference.evaluate(locate(to)));
        await reference.keyboard.up("Shift");
      }
      const expected = await reference.evaluate(read);

      await driver.eval(reset(markup));
      await driver.waitForIdle(2);
      for (const [point, shift] of [[from, false], ...(to ? [[to, true]] : [])]) {
        const [x, y] = await driver.eval(locate(point));
        for (const [kind, buttons] of [["down", 1], ["up", 0]]) {
          await driver.request("input.pointer",
            { kind, x, y, button: 0, buttons, modifiers: encodeModifiers({ shift }), pointerId: 1, clickCount: 1 });
        }
        // Keep the next click from counting as a double click.
        await new Promise(resolve => setTimeout(resolve, 600));
      }
      await driver.waitForIdle(2);
      assert.equal(await driver.eval(read), expected, `${JSON.stringify([from, to])} ${markup}`);
    }
  } finally {
    await browser?.close();
    await driver?.close();
    fs.rmSync(work, { recursive: true, force: true });
  }
});
