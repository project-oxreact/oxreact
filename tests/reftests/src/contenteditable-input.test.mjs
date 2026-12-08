// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { PNG } from "pngjs";
import { chromium } from "playwright-core";
import { chromiumRenderOptions, findChromiumPath } from "../../../scripts/chromium-path.mjs";
import { OxreactDriver } from "../../compat/src/oxreact-driver.mjs";
import { nativeBinaries } from "../../wpt/lanes.mjs";
import { chromiumBackend, nativeBackend } from "../../wpt/ui/actions.mjs";

const fixture = new URL("../fixtures/contenteditable.html", import.meta.url);
const viewport = { width: 360, height: 240 };

async function exercise(evaluate, input, capture) {
  const highlighted = async () => {
    const image = PNG.sync.read(await capture());
    for (let offset = 0; offset < image.data.length; offset += 4) {
      if (image.data[offset] === 0x36 && image.data[offset + 1] === 0x59 && image.data[offset + 2] === 0xa4) return true;
    }
    return false;
  };
  const trace = [];
  const record = async label => {
    const selection = await evaluate(`(() => { const s = getSelection();
      const point = n => n.nodeType === 3 ? n.parentElement.id : n.id;
      return [point(s.anchorNode),s.anchorOffset,point(s.focusNode),s.focusOffset,s.direction];
    })()`);
    trace.push([label, selection]);
  };
  const point = (id, offset) => evaluate(`(() => {
    const n = document.getElementById("${id}").firstChild, r = document.createRange();
    r.setStart(n, ${offset}); r.setEnd(n, ${offset + 1});
    const b = r.getBoundingClientRect(); return { x: b.left + 1, y: b.top + b.height / 2 };
  })()`);
  const pointer = (kind, where, buttons) => input.pointer({ kind, ...where, buttons, button: 0,
    modifiers: {}, pointerType: "mouse", pointerId: 1, clickCount: 1 });
  const key = (kind, key, code, modifiers = {}) => input.key({ kind, key, code, modifiers, special: true });
  const chord = async (modifier, modifierCode, flags, arrow) => {
    await key("down", modifier, modifierCode, flags);
    await key("down", arrow, arrow, flags);
    await key("up", arrow, arrow, flags);
    await key("up", modifier, modifierCode);
  };
  const first = await point("first", 1), second = await point("second", 2);
  await pointer("move", first, 0);
  await pointer("down", first, 1);
  await pointer("move", second, 1);
  await pointer("up", second, 0);
  await record("drag across a mark");
  assert.ok(await highlighted(), "drag highlights the selected text");
  await evaluate("getSelection().removeAllRanges()");
  assert.equal(await highlighted(), false, "clear removes the selected background");
  await evaluate('getSelection().collapse(document.getElementById("second").firstChild,2)');
  for (let i = 0; i < 4; i++) {
    await chord("Shift", "ShiftLeft", { shift: true }, "ArrowRight");
    await record(`Shift+Right ${i + 1}`);
  }
  for (const [start, offset, key, direction] of [
    ["second", 3, "ArrowRight", "forward"],
    ["last", 0, "ArrowLeft", "backward"],
  ]) {
    const collapse = `getSelection().collapse(document.getElementById("${start}").firstChild, ${offset})`;
    await evaluate(collapse);
    await chord("Shift", "ShiftLeft", { shift: true }, key);
    await record(`Shift extension ${direction} at the bold boundary`);
    await evaluate(collapse);
    await evaluate(`getSelection().modify("extend", "${direction}", "character")`);
    await record(`script extension ${direction} at the bold boundary`);
  }
  const mac = process.platform === "darwin";
  await chord(mac ? "Alt" : "Control", mac ? "AltLeft" : "ControlLeft", mac ? { alt: true } : { ctrl: true }, "ArrowLeft");
  await record("word backward");
  await evaluate('getSelection().collapse(document.getElementById("last").firstChild,11)');
  await key("down", "ArrowRight", "ArrowRight");
  await key("up", "ArrowRight", "ArrowRight");
  await record("end of editing host");
  for (const name of ["strong", "em"]) {
    await evaluate(`getSelection().collapse(document.getElementById("${name}").firstChild,4);
      getSelection().modify("extend","backward","word")`);
    await record("trimmed word " + name);
  }
  await checkSelectionPixels(evaluate, capture);
  return { trace, colors: await checkInactiveSelection(evaluate, capture) };
}

async function checkSelectionPixels(evaluate, capture) {
  const boxes = await evaluate(`(() => {
    document.body.innerHTML = '<div id="prose"><b>alpha</b> <i>bravo</i></div><div id="empty" contenteditable></div>';
    const sheet = document.head.appendChild(document.createElement("style"));
    sheet.textContent = "#prose {width:8ch} #prose ::selection {background:#8236de;color:#f5d518} " +
      "#empty {min-height:28px;caret-color:#ea1542;outline:none}";
    const prose = document.getElementById("prose");
    const a = prose.firstChild.firstChild, b = prose.lastChild.firstChild;
    getSelection().setBaseAndExtent(a, 0, b, b.length);
    return [a,b].map(node => {
      const r = document.createRange(); r.selectNodeContents(node);
      const {x,y,width,height} = r.getBoundingClientRect();
      return { x,y,width,height };
    });
  })()`);
  assert.ok(boxes[1].y > boxes[0].y, "selection spans a wrap");
  const count = (image, rect, color) => {
    let pixels = 0;
    for (let y = Math.max(0, Math.floor(rect.y)); y < Math.min(image.height, Math.ceil(rect.y + rect.height)); y++) {
      for (let x = Math.max(0, Math.floor(rect.x)); x < Math.min(image.width, Math.ceil(rect.x + rect.width)); x++) {
        const offset = 4 * (y * image.width + x);
        if (image.data.readUIntBE(offset, 3) === color) pixels++;
      }
    }
    return pixels;
  };
  const selected = PNG.sync.read(await capture());
  for (const box of boxes) {
    assert.ok(count(selected, box, 0x8236de) > 0, "selected background on each line");
    assert.ok(count(selected, box, 0xf5d518) > 0, "selected glyph ink on each line");
  }
  const emptyBox = await evaluate(`(() => {
    const host = document.getElementById("empty");
    host.focus(); getSelection().collapse(host, 0);
    const {x,y,width,height} = host.getBoundingClientRect();
    return {x,y,width,height};
  })()`);
  const collapsed = PNG.sync.read(await capture());
  for (const box of boxes) assert.equal(count(collapsed, box, 0x8236de), 0, "previous highlight is cleared");
  assert.ok(count(collapsed, emptyBox, 0xea1542) > 0, "empty editing host has its authored caret");
}

async function checkInactiveSelection(evaluate, capture) {
  await evaluate(`(() => {
    document.body.innerHTML = '<iframe id="sample"></iframe><button id="other">Other</button>';
    const frame = document.getElementById("sample");
    frame.style.cssText = 'position:absolute;left:0;top:0;width:300px;height:60px;border:none';
    document.getElementById("other").style.cssText = 'position:absolute;top:70px';
    const doc = frame.contentDocument;
    doc.body.style.margin = '0';
    doc.body.innerHTML = '<div id="sampleText" contenteditable>Alpha Bravo Charlie</div>';
    doc.getElementById("sampleText").style.cssText = 'color:#081724;font:bold 24px/32px monospace;outline:none';
  })()`);
  const results = [];
  for (const authored of [false, true]) {
    const [x, y, width, height] = await evaluate(`(() => {
      const doc = document.getElementById("sample").contentDocument;
      if (${authored}) doc.head.appendChild(doc.createElement("style")).textContent =
        "::selection {background:#8236de;color:#f5d518}";
      const host = doc.getElementById("sampleText"), node = host.firstChild;
      host.focus();
      const s = doc.getSelection();
      s.setBaseAndExtent(node, 0, node, 12);
      const r = s.getRangeAt(0).getBoundingClientRect();
      return [r.x, r.y, r.width, r.height];
    })()`);
    for (const active of [true, false]) {
      if (!active) await evaluate('document.getElementById("other").focus()');
      const image = PNG.sync.read(await capture());
      // Crop inside the selection, away from the box edges. The two most
      // frequent solid colors are the highlight background and bold glyph ink.
      const histogram = new Map();
      for (let row = Math.ceil(y + height / 4); row < y + height * 3 / 4; row++) {
        for (let col = Math.ceil(x + 2); col < x + width - 2; col++) {
          const color = image.data.readUIntBE((row * image.width + col) * 4, 3);
          histogram.set(color, (histogram.get(color) ?? 0) + 1);
        }
      }
      const pair = [...histogram].sort((a,b) => b[1] - a[1]).slice(0,2).map(([color]) => color);
      assert.equal(pair.length, 2, "visible child selection has ink and background");
      if (authored) assert.deepEqual(pair, [0x8236de, 0xf5d518]);
      results.push([authored ? "authored" : "default", active ? "active" : "inactive", pair]);
    }
  }
  assert.notDeepEqual(results[0][2], results[1][2], "default highlight follows document focus");
  return results;
}

test("packed editing host matches the Chromium selection after pointer and keyboard input", {
  skip: process.env.OXREACT_GPU_TESTS !== "1", timeout: 90_000,
}, async () => {
  const browser = await chromium.launch({ executablePath: findChromiumPath(), ...chromiumRenderOptions() });
  let expected;
  try {
    const page = await browser.newPage({ viewport });
    await page.goto(fixture.href);
    const input = chromiumBackend(page, await page.context().newCDPSession(page));
    expected = await exercise(expr => page.evaluate(expr), {
      key: input.key,
      async pointer({ kind, x, y }) {
        if (kind === "down") await page.mouse.down();
        else if (kind === "up") await page.mouse.up();
        else await page.mouse.move(x, y, { steps: 3 });
      },
    }, () => page.screenshot({ caret: "initial" }));
  } finally { await browser.close(); }
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ox-editing-input-"));
  try {
    const { oxreactBin, runtimeBin } = nativeBinaries();
    const pack = path.join(dir, "editing.oxpak");
    const file = fileURLToPath(fixture);
    execFileSync(oxreactBin, ["pack", path.dirname(file), "--html", file, "--out", pack], { timeout: 15_000 });
    const driver = await OxreactDriver.launch({ binaryPath: runtimeBin, args: [pack], ...viewport, gpuAdapter: process.env.OXREACT_GPU_ADAPTER });
    try {
      const actual = await exercise(expr => driver.eval(expr), nativeBackend(driver), async () => {
        await driver.waitForIdle(2);
        return driver.screenshot();
      });
      assert.deepEqual(actual, expected);
    } finally { await driver.close(); }
  } finally { fs.rmSync(dir, { recursive: true, force: true }); }
});
