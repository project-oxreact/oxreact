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

const all = "s.selectAllChildren(a)";
const cases = [
  ["<div id=a contenteditable style='width:16ch'>alpha <b>two</b> three four five six<br>x<br>seven eight</div>", all],
  ["<div id=a>  one \n  two   <span> three </span>  \n <b> four</b>  </div>", all],
  ["<div id=a><div>one</div><div>two</div>three<hr>four</div>", all],
  ["<div id=a>x<p>one</p><p style='margin:0'>two</p><h1>y</h1>z</div>", all],
  ["<div id=a><br>a<br><br>b<br></div>", all],
  ["<div id=a>one<br><br></div>", all],
  ["<div id=a><div>one</div><div><br></div><div>three</div></div>", all],
  ["<div id=a><table><tbody><tr><td></td><td>b</td></tr><tr><td>c</td><td></td></tr></tbody></table></div>", all],
  ["<div id=a>a<span style='position:absolute'>b</span>c<span style='float:left'>d</span><span style='display:inline-block'>e</span></div>", all],
  ["<div id=a style='display:flex'><span>a</span><span>b</span></div>", all],
  ["<div id=a>a <span style='display:none'>h</span> b <span style='visibility:hidden'>v</span> c<span style='user-select:none'>n</span></div>", all],
  ["<div id=a>x<textarea>t</textarea>y<input value=q><select><option>o</option></select><button>z</button></div>", all],
  ["<div id=a style='text-transform:uppercase'>straße</div>", all],
  ["<pre id=a>l1\n  l2\n</pre><div>after</div>", "s.selectAllChildren(document.body)"],
  ["<div id=a>one<br></div><div>two</div>", "s.setBaseAndExtent(a.firstChild,0,document.body,1)"],
  ["<div id=a>one<br>two</div>", "s.setBaseAndExtent(a.firstChild,3,a,2)"],
  ["<div id=a>one</div><div id=b>two</div>", "s.setBaseAndExtent(a.firstChild,3,b.firstChild,1)"],
  ["<p id=a>one</p><p id=b>two</p>", "s.setBaseAndExtent(a.firstChild,0,b.firstChild,0)"],
  ["<div id=a>a <b>  b </b> c</div>", "s.setBaseAndExtent(a.firstChild,1,a.lastChild,2)"],
  ["<p id=a>one</p><p id=b>two</p>", "s.setBaseAndExtent(a.firstChild,3,b.firstChild,1)"],
  ["<div id=a><span>aa</span> bb</div><div id=b>after</div>", "s.setBaseAndExtent(a,2,b.firstChild,5)"],
];

test("a selection reads as it does in Chromium", {
  skip: process.env.OXREACT_GPU_TESTS !== "1", timeout: 90_000,
}, async () => {
  const root = fileURLToPath(new URL("../../../", import.meta.url));
  const suffix = process.platform === "win32" ? ".exe" : "";
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "selection-text-"));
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
    for (const [markup, select] of cases) {
      const read = `(() => {
        document.body.innerHTML = ${JSON.stringify(markup)};
        const a = document.getElementById("a"), b = document.getElementById("b"), s = getSelection();
        ${select};
        return s.toString();
      })()`;
      assert.equal(await driver.eval(read), await page.evaluate(read), `${markup} ${select}`);
    }
  } finally {
    await browser?.close();
    await driver?.close();
    fs.rmSync(work, { recursive: true, force: true });
  }
});
