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

const host = (html, attributes = "contenteditable") => `<div id=h ${attributes}>${html}</div>`;
const plain = text => ({ "text/plain": text });
const rich = html => ({ "text/plain": "x", "text/html": html });
// The markup marks the caret with |, or the selection with [ and ].
const pastes = [
  [host("one |two"), plain("XY")],
  [host("one [tw]o"), plain("XY")],
  [host(""), plain("XY")],
  [host("one|two"), plain(" x  y ")],
  [host("one|"), plain("a  ")],
  [host("|two"), plain("  a")],
  [host("one|two"), plain("a\nb")],
  [host("one|two"), plain("a\r\nb")],
  [host("one|two"), plain("a\n")],
  [host("one|two"), plain("\n")],
  [host("one|two"), plain("a\n\nb")],
  [host("one|two"), plain("a\nb\nc\nd")],
  [host("one|"), plain("a\nb")],
  [host(""), plain("a\nb")],
  [host("<div>first</div><div>sec|ond</div>"), plain("a\nb")],
  [host("<p>pa|ra</p>"), plain("a\nb")],
  [host("<ul><li>it|em</li></ul>"), plain("a\nb")],
  [host("<div>fi[rst</div><div>sec]ond</div>"), plain("X")],
  [host("one|two", "contenteditable=plaintext-only"), { "text/plain": "a\nb", "text/html": "<b>a</b>" }],
  [host("one|two", 'contenteditable style="white-space:pre-wrap"'), plain("a\nb  c")],
  [host("one|two"), rich("<b>bold</b> <i>it</i>")],
  [host("one|two"), rich("<div>A</div>")],
  [host("one|two"), rich("<p>A</p><p>B</p>")],
  [host("one|two"), rich("<p>A</p><p>B</p><p>C</p>")],
  [host("one|two"), rich("A<div>B</div>C")],
  [host("one|two"), rich("<h1>T</h1><p>body</p>")],
  [host("one|two"), rich("<ul><li>A</li><li>B</li></ul>")],
  [host("<div>one|two</div>"), rich("<div>A</div>")],
  [host(""), rich("<p>A</p><p>B</p>")],
  ["<p id=h>one|two</p>", plain("XY")],
  // Chromium on Windows writes these with CR LF, whatever the page wrote.
  [host("", "contenteditable=plaintext-only"), plain("a\r\nb")],
  [host("one|two"), plain("a\r\nb\n")],
  ["<textarea id=h></textarea>", plain("a\nb\r\n")],
  ["<input id=h>", plain("\na\n\nb\n")],
];
const selections = [
  [`<p>before</p>${host("one <b>tw|o</b><div>three</div>")}<p>after</p>`],
  [`<p>before</p>${host("")}<p>after</p>`],
  ["<p>before</p><div id=h>mid</div><p>after</p>"],
  [`${host("a<span contenteditable=false>NO</span>b|<div>c</div>")}`],
];

// Places the marked selection and records the events that follow.
const setup = markup => `(() => {
  document.body.innerHTML = ${JSON.stringify(markup)};
  const marks = {};
  const walk = node => {
    if (node.nodeType !== 3) return [...node.childNodes].forEach(walk);
    for (const mark of "[]|") {
      const at = node.data.indexOf(mark);
      if (at >= 0) { node.data = node.data.slice(0, at) + node.data.slice(at + 1); marks[mark] = [node, at]; }
    }
  };
  walk(document.body);
  document.getElementById("h")?.focus();
  if (marks["|"]) getSelection().collapse(...marks["|"]);
  else if (marks["["]) getSelection().setBaseAndExtent(...marks["["], ...marks["]"]);
  else if (document.activeElement === document.body) getSelection().removeAllRanges();
  if (!globalThis.log) {
    for (const type of ["paste", "beforeinput", "input", "selectstart"]) {
      document.addEventListener(type, event => log.push([type, event.target.nodeName, event.inputType ?? "",
        event.data ?? null, [...(event.dataTransfer ?? event.clipboardData)?.types ?? []]]), true);
    }
  }
  globalThis.log = [];
  if (!globalThis.watching) {
    watching = true;
    document.addEventListener("paste", event => { globalThis.arrived = event.clipboardData.getData("text/plain"); }, true);
  }
})()`;
const pasted = `JSON.stringify({ log, html: document.body.innerHTML,
  values: [...document.querySelectorAll("input, textarea")].map(field => field.value) })`;
const selected = "JSON.stringify({ log, text: getSelection().toString() })";

test("paste and select all in editing hosts match Chromium", {
  skip: process.env.OXREACT_GPU_TESTS !== "1", timeout: 120_000,
}, async () => {
  const root = fileURLToPath(new URL("../../../", import.meta.url));
  const suffix = process.platform === "win32" ? ".exe" : "";
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "editing-paste-"));
  let driver;
  let browser;
  try {
    const blank = "<!doctype html><meta charset=utf-8><body></body>";
    fs.writeFileSync(path.join(work, "index.html"), blank);
    const pack = path.join(work, "blank.oxpak");
    execFileSync(process.env.OXREACT_BIN ?? path.join(root, "target/debug/oxreact" + suffix),
      ["pack", work, "--html", path.join(work, "index.html"), "--out", pack], { timeout: 15_000 });
    driver = await OxreactDriver.launch({
      binaryPath: process.env.OXREACT_RUNTIME_BIN ?? path.join(root, "target/debug/oxreact-runtime" + suffix),
      args: [pack], width: 800, height: 600, gpuAdapter: process.env.OXREACT_GPU_ADAPTER,
    });
    await driver.waitForIdle(3);
    // Headless Chromium keeps its own clipboard, and only a secure page reaches it.
    browser = await chromium.launch({ executablePath: findChromiumPath(), ...chromiumRenderOptions() });
    const context = await browser.newContext({ permissions: ["clipboard-read", "clipboard-write"] });
    const page = await context.newPage();
    await page.route("https://paste.test/", route => route.fulfill({ contentType: "text/html", body: blank }));
    await page.goto("https://paste.test/");

    const write = entries => `navigator.clipboard.write([new ClipboardItem(Object.fromEntries(
      Object.entries(${JSON.stringify(entries)}).map(([type, value]) => [type, new Blob([value], { type })])))])`;
    const settle = () => new Promise(resolve => setTimeout(resolve, 80));
    // Where headless Chromium uses the system clipboard, another program may
    // write it between our write and the paste, so a paste of other text is
    // tried again.
    const lines = value => value.replace(/\r\n?/g, "\n");
    async function inChromium(markup, entries, key, state) {
      for (let attempt = 1; ; attempt++) {
        await page.evaluate(setup(markup));
        if (entries) await page.evaluate(write(entries));
        await page.keyboard.press((process.platform === "darwin" ? "Meta+" : "Control+") + key);
        await settle();
        const arrived = entries ? await page.evaluate("globalThis.arrived") : null;
        if (!entries || lines(arrived ?? "") === lines(entries["text/plain"])) return JSON.parse(await page.evaluate(state));
        assert.ok(attempt < 3, `the clipboard held ${JSON.stringify(arrived)}`);
      }
    }
    async function inOxreact(markup, entries, key, state) {
      await driver.eval(setup(markup));
      if (entries) {
        await driver.eval(`(() => { ${write(entries)}; })()`);
        await settle();
      }
      await driver.press(key, { primary: true });
      await settle();
      return JSON.parse(await driver.eval(state));
    }

    for (const [markup, entries] of pastes) {
      const label = `${markup} ${JSON.stringify(entries)}`;
      assert.deepEqual(await inOxreact(markup, entries, "v", pasted), await inChromium(markup, entries, "v", pasted), label);
    }
    for (const [markup] of selections) {
      assert.deepEqual(await inOxreact(markup, null, "a", selected), await inChromium(markup, null, "a", selected), markup);
    }
    // A script runs Select All without a user gesture.
    const command = `JSON.stringify([document.queryCommandSupported("selectAll"), document.queryCommandEnabled("selectAll"),
      document.execCommand("selectAll"), getSelection().toString(), document.activeElement.id,
      document.activeElement.selectionStart ?? null, document.activeElement.selectionEnd ?? null,
      log.map(entry => entry.slice(0, 2))])`;
    for (const markup of [...selections.map(([markup]) => markup), "<input id=h value=abc>", "<textarea id=h>abc</textarea>"]) {
      await page.evaluate(setup(markup));
      await driver.eval(setup(markup));
      assert.equal(await driver.eval(command), await page.evaluate(command), markup);
    }
  } finally {
    await driver?.close();
    await browser?.close();
    fs.rmSync(work, { recursive: true, force: true });
  }
});
