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

const select = (anchor, from, focus, to) => `getSelection().setBaseAndExtent(${anchor},${from},${focus},${to})`;
const inHost = (from, to) => "e.focus();" + select("e.firstChild", from, "e.firstChild", to);
const cases = [
  ["c", "<p id=a>Hello <b>bold</b> world</p>", select("a.firstChild", 2, "a.childNodes[1].firstChild", 2)],
  ["x", "<p id=a>Hello world</p>", select("a.firstChild", 0, "a.firstChild", 5)],
  ["c", "<p id=a>Hello</p>", select("a.firstChild", 2, "a.firstChild", 2)],
  ["c", "<p id=a>Hello</p>", "getSelection().removeAllRanges()"],
  ["c", "<p id=a>Hello</p><button id=btn>b</button>", "btn.focus();" + select("a.firstChild", 0, "a.firstChild", 3)],
  ["c", "<div><p id=a>one</p><p id=c>two</p></div>", select("a.firstChild", 1, "c.firstChild", 2)],
  ["c", "<p id=a>Hello</p>", select("a.firstChild", 0, "a.firstChild", 3) +
    ";document.addEventListener('copy',e=>{e.preventDefault();e.clipboardData.setData('text/plain','mine')},{once:true})"],
  ["c", "<p id=a>Hello</p>", select("a.firstChild", 0, "a.firstChild", 3) +
    ";document.addEventListener('copy',e=>e.preventDefault(),{once:true})"],
  ["c", "<p id=a>Hello</p>", select("a.firstChild", 0, "a.firstChild", 3) +
    ";document.addEventListener('copy',e=>e.clipboardData.setData('text/plain','mine'),{once:true})"],
  ["x", "<div contenteditable id=e>alpha <b>two</b> three</div>",
    "e.focus();" + select("e.firstChild", 2, "e.childNodes[1].firstChild", 2)],
  ["x", "<div contenteditable id=e>alpha</div>", inHost(1, 1)],
  ["x", "<div contenteditable id=e>alpha</div>", inHost(1, 3) +
    ";e.addEventListener('beforeinput',x=>x.preventDefault())"],
  ["x", "<div contenteditable id=e>a <b>two</b> c</div>", "e.focus();" + select("e.firstChild", 2, "e.lastChild", 0)],
  ["x", "<div contenteditable id=e>one two three</div>", inHost(4, 7)],
  ["x", "<div contenteditable id=e>one two</div>", inHost(0, 3)],
  ["x", "<div contenteditable id=e>one two</div>", inHost(4, 7)],
  ["x", "<div contenteditable id=e>one</div>", inHost(0, 3)],
  ["x", "<div contenteditable id=e>one<br>two</div>", "e.focus();" + select("e.firstChild", 1, "e.lastChild", 1)],
  ["x", "<div contenteditable id=e><div id=a>one</div><div id=c>two <i>x</i></div></div>",
    "e.focus();" + select("a.firstChild", 1, "c.firstChild", 2)],
  ["x", "<div contenteditable id=e><div id=a>one</div><div id=c>two</div><div>three</div></div>",
    "e.focus();" + select("c.firstChild", 0, "c.firstChild", 3)],
  ["x", "<p id=o>out</p><div contenteditable id=e>alpha</div>", select("o.firstChild", 1, "e.firstChild", 2)],
  ["x", "<p id=o>out</p><input id=i value=abcdef>", "i.focus();i.setSelectionRange(1,3)"],
  ["c", "<div contenteditable id=e>alpha<br>beta</div>", "e.focus();getSelection().selectAllChildren(e)"],
  ["c", "<textarea id=i>x\ny</textarea>", "i.focus();i.select()"],
];

// Chromium's clipboard is read through a field, which ends every line with a
// line feed, so oxreact's text is compared the same way.
const lines = text => text.replace(/\r\n/g, "\n");

// Read raw, the plain text of a copy ends its lines as the platform does. On
// Windows these are the CF_UNICODETEXT contents measured after Ctrl+C in headed
// Chrome for Testing 159.
const eol = process.platform === "win32" ? "\r\n" : "\n";
const raw = [
  ["<div><p id=a>one</p><p id=c>two</p></div>", select("a.firstChild", 1, "c.firstChild", 2), `ne${eol}${eol}tw`],
  ["<div contenteditable id=e>alpha<br>beta</div>", "e.focus();getSelection().selectAllChildren(e)", `alpha${eol}beta`],
  ["<textarea id=i>x\ny</textarea>", "i.focus();i.select()", `x${eol}y`],
];

const setup = (markup, prepare) => `(() => {
  document.body.innerHTML = ${JSON.stringify(markup)};
  const [a, c, e, i, o, btn] = ["a", "c", "e", "i", "o", "btn"].map(id => document.getElementById(id));
  if (!globalThis.log) {
    const name = node => node.nodeName + (node.id ? "#" + node.id : "");
    for (const type of ["copy", "cut", "beforeinput", "input"]) {
      document.addEventListener(type, event => log.push([type, name(event.target), event.inputType ?? ""]), true);
    }
  }
  globalThis.log = [];
  ${prepare};
})()`;
const state = `(() => {
  const s = getSelection();
  const point = (node, offset) => [node?.nodeName, node?.nodeValue, offset];
  return JSON.stringify({ log, body: document.body.innerHTML,
    selection: s.rangeCount ? [point(s.anchorNode, s.anchorOffset), point(s.focusNode, s.focusOffset)] : null });
})()`;

test("copy and cut take the document selection as Chromium does", {
  skip: process.env.OXREACT_GPU_TESTS !== "1", timeout: 90_000,
}, async () => {
  const root = fileURLToPath(new URL("../../../", import.meta.url));
  const suffix = process.platform === "win32" ? ".exe" : "";
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "selection-copy-"));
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
    browser = await chromium.launch({ executablePath: findChromiumPath(), ...chromiumRenderOptions() });
    const page = await browser.newPage();
    await page.setContent(blank);
    const seed = "SEED";

    async function inChromium(key, markup, prepare) {
      // Chromium's clipboard is read back by pasting into a field.
      await page.evaluate(setup(`<textarea id=i>${seed}</textarea>`, "i.focus();i.select()"));
      await page.keyboard.press("ControlOrMeta+c");
      await page.evaluate(setup(markup, prepare));
      await page.keyboard.press("ControlOrMeta+" + key);
      const result = JSON.parse(await page.evaluate(state));
      await page.evaluate(setup("<textarea id=i></textarea>", "i.focus()"));
      await page.keyboard.press("ControlOrMeta+v");
      return { ...result, text: await page.evaluate("document.querySelector('textarea').value") };
    }

    async function inOxreact(key, markup, prepare) {
      await driver.request("clipboard.write", {
        items: [{ mime: "text/plain", base64: Buffer.from(seed).toString("base64") }],
      });
      await driver.eval(setup(markup, prepare));
      await driver.press(key, { primary: true });
      await driver.waitForIdle(2);
      const result = JSON.parse(await driver.eval(state));
      const { items } = await driver.request("clipboard.read", {});
      const read = mime => Buffer.from(items.find(item => item.mime === mime)?.base64 ?? "", "base64").toString();
      return { ...result, text: read("text/plain"), html: read("text/html") };
    }

    for (const [key, markup, prepare] of cases) {
      const expected = await inChromium(key, markup, prepare);
      const { html, text, ...actual } = await inOxreact(key, markup, prepare);
      assert.deepEqual({ ...actual, text: lines(text) }, expected, `${key} ${markup} ${prepare}`);
    }

    // A frame's selection copies and cuts too.
    const frame = "<iframe srcdoc='<div contenteditable id=e>alpha <b>two</b><br>x</div>'></iframe>";
    const child = "document.querySelector('iframe').contentDocument";
    const inFrame = `${child}.getElementById('e').focus();${child}.getSelection().selectAllChildren(${child}.getElementById('e'))`;
    for (const key of ["c", "x"]) {
      const load = `new Promise(resolve => { document.body.innerHTML = ${JSON.stringify(frame)};
        document.querySelector("iframe").onload = () => resolve(); })`;
      await page.evaluate(load);
      await page.evaluate(inFrame);
      await page.keyboard.press("ControlOrMeta+" + key);
      const content = `${child}.getElementById("e").innerHTML`;
      const expected = await page.evaluate(content);
      await page.evaluate("document.body.innerHTML = '<textarea></textarea>', document.querySelector('textarea').focus()");
      await page.keyboard.press("ControlOrMeta+v");
      const text = await page.evaluate("document.querySelector('textarea').value");

      await driver.eval(`(() => { document.body.innerHTML = ${JSON.stringify(frame)}; })()`);
      await driver.waitForIdle(5);
      await driver.click("iframe");
      await driver.eval(inFrame);
      await driver.press(key, { primary: true });
      await driver.waitForIdle(2);
      const { items } = await driver.request("clipboard.read", {});
      const plain = Buffer.from(items.find(item => item.mime === "text/plain").base64, "base64").toString();
      assert.deepEqual([lines(plain), await driver.eval(content)], [text, expected], `${key} in a frame`);
    }

    for (const [markup, prepare, text] of raw) {
      assert.equal((await inOxreact("c", markup, prepare)).text, text, `raw ${markup}`);
    }

    const copied = await inOxreact("c", "<p id=a>x <b>bold &amp; <i>it</i></b></p>",
      "getSelection().selectAllChildren(a)");
    assert.match(copied.html, /^<span style="[^"]*font-family:[^"]*">x <\/span><b style="[^"]*font-weight: (700|bold)[^"]*">bold &amp; <i>it<\/i><\/b>$/);
  } finally {
    await browser?.close();
    await driver?.close();
    fs.rmSync(work, { recursive: true, force: true });
  }
});
