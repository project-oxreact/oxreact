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
import { OxreactDriver } from "./oxreact-driver.mjs";

const field = (tag, ...selection) => [tag === "input" ? '<input id=h value="hello world">' : "<textarea id=h>abc\ndefgh\nij</textarea>",
  `h.setSelectionRange(${selection.map(value => JSON.stringify(value)).join()})`];
const host = (html, select) => [`<div id=h contenteditable>${html}</div>`, select];
const caret = at => `getSelection().collapse(h.firstChild,${at})`;
const range = (from, to) => `getSelection().setBaseAndExtent(h.firstChild,${from},h.firstChild,${to})`;
const cases = [
  field("input", 4, 4), field("input", 3, 6, "forward"), field("input", 3, 6, "backward"),
  field("textarea", 6, 6), field("textarea", 4, 4), field("textarea", 9, 9),
  field("textarea", 1, 11, "forward"), field("textarea", 1, 11, "backward"),
  host("hello world", caret(4)), host("hello world", range(3, 6)), host("hello world", range(6, 3)),
  host("abc<br>defgh<br>ij", "getSelection().collapse(h.childNodes[2],2)"),
  host("<div>abc</div><div>de<b>fg</b>h</div>", "getSelection().collapse(h.lastChild.childNodes[1].firstChild,1)"),
  host("<div>abc</div><div>defgh</div>", "getSelection().setBaseAndExtent(h.firstChild.firstChild,1,h.lastChild.firstChild,3)"),
  host('<span style="display:block;width:60px;font:16px monospace">aaaa bbbb cccc</span>',
    "getSelection().collapse(h.firstChild.firstChild,7)"),
  ["<p id=h>hello world</p>", caret(4)],
];

const setup = (markup, select) => `(() => {
  document.activeElement?.blur();
  document.body.innerHTML = ${JSON.stringify(markup)};
  const h = document.getElementById("h");
  h.focus();
  ${select};
})()`;
const state = `(() => {
  const h = document.getElementById("h");
  if (h.selectionStart !== undefined) return JSON.stringify([h.selectionStart, h.selectionEnd,
    h.selectionStart === h.selectionEnd ? "" : h.selectionDirection]);
  const s = getSelection();
  return JSON.stringify([s.anchorNode.textContent, s.anchorOffset, s.focusNode.textContent, s.focusOffset]);
})()`;

test("Control+A and Control+E move and extend as Chromium on macOS does", {
  skip: process.env.OXREACT_GPU_TESTS !== "1" || process.platform !== "darwin", timeout: 120_000,
}, async () => {
  const root = fileURLToPath(new URL("../../../", import.meta.url));
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "paragraph-keys-"));
  let driver;
  let browser;
  try {
    const blank = "<!doctype html><meta charset=utf-8><body></body>";
    fs.writeFileSync(path.join(work, "index.html"), blank);
    const pack = path.join(work, "blank.oxpak");
    execFileSync(process.env.OXREACT_BIN ?? path.join(root, "target/debug/oxreact"),
      ["pack", work, "--html", path.join(work, "index.html"), "--out", pack], { timeout: 15_000 });
    driver = await OxreactDriver.launch({
      binaryPath: process.env.OXREACT_RUNTIME_BIN ?? path.join(root, "target/debug/oxreact-runtime"),
      args: [pack], width: 800, height: 600, gpuAdapter: process.env.OXREACT_GPU_ADAPTER,
    });
    await driver.waitForIdle(3);
    browser = await chromium.launch({ executablePath: findChromiumPath(), ...chromiumRenderOptions() });
    const page = await browser.newPage();
    await page.setContent(blank);
    for (const [markup, select] of cases) {
      for (const [key, shift] of [["a", false], ["e", false], ["a", true], ["e", true]]) {
        await page.evaluate(setup(markup, select));
        await page.keyboard.press(`Control+${shift ? "Shift+" + key.toUpperCase() : key}`);
        await driver.eval(setup(markup, select));
        await driver.waitForIdle(2);
        await driver.press(shift ? key.toUpperCase() : key, { ctrl: true, shift });
        await driver.waitForIdle(2);
        assert.equal(await driver.eval(state), await page.evaluate(state), `${key} ${shift} ${markup} ${select}`);
      }
    }
  } finally {
    await driver?.close();
    await browser?.close();
    fs.rmSync(work, { recursive: true, force: true });
  }
});
