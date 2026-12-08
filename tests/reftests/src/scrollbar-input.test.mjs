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
import { OxreactDriver } from "../../compat/src/oxreact-driver.mjs";
import { nativeBinaries } from "../../wpt/lanes.mjs";
import { chromiumBackend, nativeBackend } from "../../wpt/ui/actions.mjs";

const fixture = new URL("../fixtures/scrollbars.html", import.meta.url);
const viewport = { width: 400, height: 320 };

async function exercise({ evaluate, screenshot, input, idle }) {
  await evaluate(`(() => {
    const port = document.getElementById("scroller");
    port.className = "custom";
    document.getElementById("content").style.height = "539px";
    port.style.transform = "translateX(20px)";
    const sheet = document.head.appendChild(document.createElement("style"));
    sheet.textContent = ".custom::-webkit-scrollbar-thumb { height:23px; width:23px }" +
      ".buttons::-webkit-scrollbar-button:vertical:increment:end { height:12px; background:orange }";
  })()`);
  await idle();
  const pointer = (kind, x, y, buttons) => input.pointer({
    kind, x, y, buttons, button: 0, modifiers: {}, pointerType: "mouse", pointerId: 1, clickCount: 1,
  });
  const read = () => evaluate('document.getElementById("scroller").scrollTop');
  const color = async (x, y) => {
    await idle();
    const image = PNG.sync.read(await screenshot());
    const i = (image.width * y + x) * 4;
    return image.data.toString("hex", i, i + 3);
  };
  const waitFor = async (predicate, message) => {
    const deadline = Date.now() + 4000;
    do {
      await idle();
      if (await predicate()) return;
    } while (Date.now() < deadline);
    assert.fail(`${message} (scrollTop ${await read()})`);
  };
  assert.deepEqual(await evaluate('(() => { const p = document.getElementById("scroller"); return [p.clientWidth, p.clientHeight] })()'), [97, 109]);
  assert.equal(await color(130, 8), "ff0000");
  await pointer("move", 130, 8, 0);
  assert.equal(await color(130, 8), "00ff00");
  await pointer("down", 130, 8, 1);
  assert.equal(await color(130, 8), "ffff00");
  await pointer("move", 230, 75, 1);
  await idle();
  await pointer("up", 230, 75, 0);
  await waitFor(async () => await read() === 335, "drag did not reach offset 335");
  assert.equal(await color(130, 75), "ff0000");
  assert.equal(await color(130, 8), "0000ff");

  await evaluate('document.getElementById("scroller").scrollTop = 0');
  await idle();
  await pointer("move", 130, 88, 0);
  await pointer("down", 130, 88, 1);
  await pointer("up", 130, 88, 0);
  await waitFor(async () => await read() > 0, "track click did not scroll");
  let pageStep = await read();
  let stableFrames = 0;
  await waitFor(async () => {
    const next = await read();
    stableFrames = next === pageStep ? stableFrames + 1 : 0;
    pageStep = next;
    return stableFrames >= 3;
  }, "track click did not settle");

  await evaluate(`(() => {
    const p = document.getElementById("scroller");
    p.classList.add("buttons");
    p.scrollTop = 0;
    document.getElementById("content").style.height = "245px";
  })()`);
  await idle();
  await pointer("move", 130, 103, 0);
  await pointer("down", 130, 103, 1);
  await waitFor(async () => await read() === 136, "held arrow did not repeat to the end");
  await pointer("up", 130, 103, 0);

  await input.wheel({ x: 40, y: 50, dx: 0, dy: 60, modifiers: {} });
  await waitFor(async () => await evaluate("window.scrollY") === 60, "wheel did not chain to viewport");
  await evaluate(`(() => {
    window.scrollTo(0, 0);
    document.getElementById("content").style.height = "130px";
    const cover = document.body.appendChild(document.createElement("div"));
    cover.style.cssText = "position:absolute;left:117px;top:0;width:23px;height:120px;background:magenta";
  })()`);
  await idle();
  assert.equal(await read(), 21);
  assert.equal(await color(130, 8), "ff00ff");
  await pointer("down", 130, 8, 1);
  await pointer("move", 130, 75, 1);
  await pointer("up", 130, 75, 0);
  await idle();
  assert.equal(await read(), 21);

  // The iframe's viewport has its own local scroll owner. Keep dragging
  // past the iframe boundary and read the presented offset from its window.
  await evaluate(`(() => {
    const iframe = document.createElement("iframe");
    iframe.id = "child";
    iframe.style.cssText = "position:fixed;left:160px;top:45px;width:100px;height:100px;border:0";
    iframe.srcdoc = '<!doctype html><style>*{margin:0}html{overflow-y:scroll}body{height:420px}' +
      'html::-webkit-scrollbar{width:20px}html::-webkit-scrollbar-thumb{background:red;height:20px}</style>';
    document.body.appendChild(iframe);
  })()`);
  await waitFor(() => evaluate('document.getElementById("child").contentDocument?.body?.offsetHeight === 420'),
    "child did not lay out");
  await idle();
  await pointer("move", 250, 53, 0);
  await pointer("down", 250, 53, 1);
  await pointer("move", 250, 220, 1);
  await pointer("up", 250, 220, 0);
  await waitFor(() => evaluate('document.getElementById("child").contentWindow.scrollY === 320'),
    "captured drag did not reach the end of the child viewport");
  assert.deepEqual(await evaluate('[window.scrollY, document.getElementById("scroller").scrollTop]'), [0, 21]);
  return pageStep;
}

test("visible Chromium and the compositor handle the same scrollbar gestures", {
  skip: process.env.OXREACT_GPU_TESTS !== "1", timeout: 90_000,
}, async () => {
  const browser = await chromium.launch({ executablePath: findChromiumPath(), ...chromiumRenderOptions({ visibleScrollbars: true, classicScrollbars: true }) });
  try {
    const page = await browser.newPage({ viewport });
    await page.goto(fixture.href);

    const expected = await exercise({
      evaluate: expr => page.evaluate(expr), screenshot: () => page.screenshot(),
      input: {
        async pointer({kind, x, y}) {
          await page.mouse.move(x, y);
          if (kind === "down") await page.mouse.down();
          if (kind === "up") await page.mouse.up();
        },
        async wheel({x, y, dx, dy}) {
          await page.mouse.move(x, y);
          await page.mouse.wheel(dx, dy);
        },
      },
      idle: () => page.evaluate(() => new Promise(r => requestAnimationFrame(() => requestAnimationFrame(r)))),
    });
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ox-bar-input-"));
    try {
      const { oxreactBin, runtimeBin } = nativeBinaries();
      const pack = path.join(dir, "fixture.oxpak");
      const file = fileURLToPath(fixture);
      execFileSync(oxreactBin, ["pack", path.dirname(file), "--html", file, "--out", pack], { timeout: 15_000 });
      const driver = await OxreactDriver.launch({ binaryPath: runtimeBin, args: [pack], ...viewport,
        env: { OXREACT_VISIBLE_SCROLLBARS: "1", OXREACT_TEST_CLASSIC_SCROLLBARS: "1" }, gpuAdapter: process.env.OXREACT_GPU_ADAPTER });
      try {
        const actual = await exercise({ evaluate: expr => driver.eval(expr), screenshot: () => driver.screenshot(),
          input: nativeBackend(driver), idle: () => driver.waitForIdle(2) });
        assert.equal(actual, expected, "track click offset");
      } finally {
        await driver.close();
      }
    } finally {
      fs.rmSync(dir, { recursive: true, force: true });
    }
  } finally {
    await browser.close();
  }
});
