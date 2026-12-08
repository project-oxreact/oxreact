// SPDX-License-Identifier: MIT
// End-to-end headless runtime test for painted in-page drag images (default
// grab-offset element image, movement, disappearance, custom setDragImage,
// detached <canvas> setDragImage) with pinned Chromium comparison.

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
import { OxreactDriver } from "./oxreact-driver.mjs";

const suffix = process.platform === "win32" ? ".exe" : "";
const oxreactBin =
  process.env.OXREACT_BIN ||
  fileURLToPath(new URL(`../../../target/debug/oxreact${suffix}`, import.meta.url));
const runtimeBin =
  process.env.OXREACT_RUNTIME_BIN ||
  fileURLToPath(new URL(`../../../target/debug/oxreact-runtime${suffix}`, import.meta.url));

const FIXTURE_HTML = `<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8">
<style>
  html, body { margin: 0; padding: 0; width: 400px; height: 300px; background: #ffffff; overflow: hidden; }
  #source { position: absolute; left: 20px; top: 20px; width: 80px; height: 40px; background: #0000ff; }
  #custom { position: absolute; left: 20px; top: 220px; width: 60px; height: 30px; background: #ff0000; }
  #target { position: absolute; left: 140px; top: 20px; width: 240px; height: 240px; background: transparent; }
</style>
</head>
<body>
  <div id="source" draggable="true"></div>
  <div id="custom"></div>
  <div id="target"></div>
  <script>
    window.__mode = "default";
    window.__events = [];

    const source = document.getElementById("source");
    const custom = document.getElementById("custom");
    const target = document.getElementById("target");

    const detachedCanvas = document.createElement("canvas");
    detachedCanvas.width = 48;
    detachedCanvas.height = 24;
    const ctx = detachedCanvas.getContext("2d");
    ctx.fillStyle = "#00cc00";
    ctx.fillRect(0, 0, 48, 24);

    source.addEventListener("dragstart", (e) => {
      window.__events.push("dragstart");
      e.dataTransfer.setData("text/plain", "box");
      if (window.__mode === "custom") {
        e.dataTransfer.setDragImage(custom, 10, 10);
      } else if (window.__mode === "detached") {
        e.dataTransfer.setDragImage(detachedCanvas, 5, 5);
      }
    });
    source.addEventListener("dragend", () => window.__events.push("dragend"));

    target.addEventListener("dragenter", (e) => {
      e.preventDefault();
      window.__events.push("dragenter");
    });
    target.addEventListener("dragover", (e) => {
      e.preventDefault();
      if (window.__events[window.__events.length - 1] !== "dragover") {
        window.__events.push("dragover");
      }
    });
    target.addEventListener("drop", (e) => {
      e.preventDefault();
      window.__events.push("drop");
    });
  </script>
</body>
</html>
`;

function pixelAt(png, x, y) {
  const i = (y * png.width + x) * 4;
  return [png.data[i], png.data[i + 1], png.data[i + 2], png.data[i + 3]];
}

async function capturePng(driver) {
  return PNG.sync.read(await driver.screenshot());
}

async function pointer(driver, kind, x, y, buttons = kind === "up" ? 0 : 1) {
  await driver.request("input.pointer", {
    kind,
    x,
    y,
    button: kind === "move" ? 0 : 0,
    buttons,
    modifiers: 0,
    pointerId: 1,
    ...(kind !== "move" ? { clickCount: 1 } : {}),
  });
}

test(
  "painted drag image follows pointer with grab hotspot, setDragImage override, detached canvas, and Chromium parity",
  { skip: process.env.OXREACT_GPU_TESTS !== "1", timeout: 90_000 },
  async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ox-drag-image-"));
    const webDir = path.join(dir, "web");
    fs.mkdirSync(webDir, { recursive: true });
    const htmlPath = path.join(webDir, "index.html");
    fs.writeFileSync(htmlPath, FIXTURE_HTML);

    const oxpak = path.join(dir, "drag-image.oxpak");
    execFileSync(oxreactBin, ["pack", webDir, "--out", oxpak], { timeout: 20_000 });

    const driver = await OxreactDriver.launch({
      binaryPath: runtimeBin,
      args: [oxpak],
      headless: true,
      width: 400,
      height: 300,
      gpuAdapter: process.env.OXREACT_GPU_ADAPTER || "auto",
    });

    let nativeEvents;
    let nativeBaseline;
    try {
      await driver.waitForIdle();
      nativeBaseline = await capturePng(driver);
      assert.deepEqual(pixelAt(nativeBaseline, 40, 30), [0, 0, 255, 255]);
      assert.deepEqual(pixelAt(nativeBaseline, 40, 230), [255, 0, 0, 255]);
      assert.deepEqual(pixelAt(nativeBaseline, 210, 110), [255, 255, 255, 255]);

      // 1. Default drag image: grab #source at (40, 30) -> hotspot (20, 10).
      //    Move to (200, 100) -> drag image covers (180..260, 90..130).
      await pointer(driver, "down", 40, 30, 1);
      await pointer(driver, "move", 200, 100, 1);
      await driver.waitForIdle();
      const firstDrag = await capturePng(driver);
      const blueGhost = pixelAt(firstDrag, 210, 110);
      assert.equal(blueGhost[2], 255);
      assert.equal(blueGhost[3], 255);
      assert.ok(
        blueGhost[0] >= 70 && blueGhost[0] <= 115 && blueGhost[0] === blueGhost[1],
        `expected translucent blue drag image (~[89,89,255,255]), got ${JSON.stringify(blueGhost)}`,
      );
      assert.deepEqual(pixelAt(firstDrag, 178, 110), [255, 255, 255, 255]);
      assert.deepEqual(pixelAt(firstDrag, 262, 110), [255, 255, 255, 255]);

      // 2. Move pointer to (260, 150) -> drag image covers (240..320, 140..180).
      //    Previous site (210, 110) must be clean white again.
      await pointer(driver, "move", 260, 150, 1);
      await driver.waitForIdle();
      const movedDrag = await capturePng(driver);
      assert.deepEqual(pixelAt(movedDrag, 210, 110), [255, 255, 255, 255]);
      assert.deepEqual(pixelAt(movedDrag, 280, 160), blueGhost);

      // 3. Release pointer -> drag image disappears and drop completes.
      await pointer(driver, "up", 260, 150, 0);
      await driver.waitForIdle();
      const afterDrop = await capturePng(driver);
      assert.deepEqual(pixelAt(afterDrop, 280, 160), [255, 255, 255, 255]);
      nativeEvents = await driver.eval("window.__events");
      assert.deepEqual(nativeEvents, ["dragstart", "dragenter", "dragover", "drop", "dragend"]);

      // 4. Custom setDragImage(custom, 10, 10): move to (210, 110) -> (200..260, 100..130).
      await driver.eval('window.__mode = "custom"');
      await pointer(driver, "down", 40, 30, 1);
      await pointer(driver, "move", 210, 110, 1);
      await driver.waitForIdle();
      const customDrag = await capturePng(driver);
      const redGhost = pixelAt(customDrag, 220, 115);
      assert.equal(redGhost[0], 255);
      assert.equal(redGhost[3], 255);
      assert.ok(
        redGhost[1] >= 70 && redGhost[1] <= 115 && redGhost[1] === redGhost[2],
        `expected translucent red drag image (~[255,89,89,255]), got ${JSON.stringify(redGhost)}`,
      );
      assert.deepEqual(pixelAt(customDrag, 198, 115), [255, 255, 255, 255]);
      assert.deepEqual(pixelAt(customDrag, 262, 115), [255, 255, 255, 255]);
      await pointer(driver, "up", 210, 110, 0);
      await driver.waitForIdle();
      const afterCustom = await capturePng(driver);
      assert.deepEqual(pixelAt(afterCustom, 220, 115), [255, 255, 255, 255]);

      // 5. Detached <canvas> setDragImage(detachedCanvas, 5, 5): move to (205, 105) -> (200..248, 100..124).
      await driver.eval('window.__mode = "detached"');
      await pointer(driver, "down", 40, 30, 1);
      await pointer(driver, "move", 205, 105, 1);
      await driver.waitForIdle();
      const detachedDrag = await capturePng(driver);
      const greenGhost = pixelAt(detachedDrag, 220, 112);
      assert.equal(greenGhost[3], 255);
      assert.ok(
        greenGhost[1] > greenGhost[0] + 60 && greenGhost[1] > greenGhost[2] + 60,
        `expected translucent green detached canvas drag image, got ${JSON.stringify(greenGhost)}`,
      );
      assert.deepEqual(pixelAt(detachedDrag, 198, 112), [255, 255, 255, 255]);
      assert.deepEqual(pixelAt(detachedDrag, 250, 112), [255, 255, 255, 255]);
      await pointer(driver, "up", 205, 105, 0);
      await driver.waitForIdle();
      const afterDetached = await capturePng(driver);
      assert.deepEqual(pixelAt(afterDetached, 220, 112), [255, 255, 255, 255]);
    } finally {
      await driver.close();
    }

    // 6. Pinned Chromium comparison: baseline pixels and DOM drag lifecycle match;
    //    if headless Chromium renders a drag ghost in page.screenshot(), verify
    //    its placement and translucency match too.
    const browser = await chromium.launch({
      executablePath: findChromiumPath(),
      ...chromiumRenderOptions(),
    });
    try {
      const page = await browser.newPage({ viewport: { width: 400, height: 300 }, deviceScaleFactor: 1 });
      await page.goto(`file://${htmlPath}`);
      const chromiumBaseline = PNG.sync.read(await page.screenshot());
      assert.deepEqual(pixelAt(chromiumBaseline, 40, 30), pixelAt(nativeBaseline, 40, 30));
      assert.deepEqual(pixelAt(chromiumBaseline, 40, 230), pixelAt(nativeBaseline, 40, 230));
      assert.deepEqual(pixelAt(chromiumBaseline, 210, 110), pixelAt(nativeBaseline, 210, 110));

      await page.mouse.move(40, 30);
      await page.mouse.down();
      await page.mouse.move(200, 100, { steps: 5 });
      const chromiumMidDrag = PNG.sync.read(await page.screenshot());
      const chromiumMidPx = pixelAt(chromiumMidDrag, 210, 110);
      if (chromiumMidPx[0] !== 255 || chromiumMidPx[1] !== 255 || chromiumMidPx[2] !== 255) {
        // When Chromium draws the drag ghost inside the viewport capture, it is translucent blue.
        assert.equal(chromiumMidPx[2], 255);
        assert.ok(chromiumMidPx[0] > 20 && chromiumMidPx[0] < 240);
      }
      await page.mouse.move(260, 150, { steps: 3 });
      await page.mouse.up();
      const chromiumEvents = await page.evaluate(() => window.__events);
      assert.deepEqual(nativeEvents, chromiumEvents);
      await page.close();
    } finally {
      await browser.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  },
);

const IFRAME_FIXTURE_HTML = `<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8">
<style>
  html, body { margin: 0; padding: 0; width: 400px; height: 300px; background: #ffffff; overflow: hidden; }
  #frame {
    position: absolute;
    left: 60px;
    top: 40px;
    border: 4px solid #222222;
    padding: 6px;
    width: 240px;
    height: 150px;
    background: #ffffff;
  }
</style>
</head>
<body>
  <iframe id="frame" srcdoc='<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8">
<style>
  html, body { margin: 0; padding: 0; width: 240px; height: 360px; background: #ffffff; }
  #card { position: absolute; left: 10px; top: 20px; width: 60px; height: 50px; background: #0000ff; }
  #top-strip { position: absolute; left: 0; top: 0; width: 60px; height: 10px; background: #ff0000; }
  #drop { position: absolute; left: 90px; top: 30px; width: 140px; height: 140px; background: transparent; }
</style>
</head>
<body>
  <div id="card" draggable="true"><div id="top-strip"></div></div>
  <div id="drop"></div>
  <script>
    window.__mode = "default";
    window.__events = [];
    const card = document.getElementById("card");
    const drop = document.getElementById("drop");

    const childCanvas = document.createElement("canvas");
    childCanvas.width = 40;
    childCanvas.height = 20;
    const ctx = childCanvas.getContext("2d");
    ctx.fillStyle = "#00cc00";
    ctx.fillRect(0, 0, 40, 20);

    card.addEventListener("dragstart", (e) => {
      window.__events.push("dragstart");
      e.dataTransfer.setData("text/plain", "iframe-card");
      if (window.__mode === "detached-canvas") {
        e.dataTransfer.setDragImage(childCanvas, 10, 10);
      }
    });
    card.addEventListener("dragend", () => window.__events.push("dragend"));
    drop.addEventListener("dragenter", (e) => { e.preventDefault(); window.__events.push("dragenter"); });
    drop.addEventListener("dragover", (e) => {
      e.preventDefault();
      if (window.__events[window.__events.length - 1] !== "dragover") window.__events.push("dragover");
    });
    drop.addEventListener("drop", (e) => { e.preventDefault(); window.__events.push("drop"); });
    window.scrollTo(0, 30);
    window.__ready = true;
  </script>
</body>
</html>'></iframe>
</body>
</html>
`;

test(
  "painted drag image inside an offset, scrolled, clipped srcdoc iframe tracks window coordinates and child canvas fallback",
  { skip: process.env.OXREACT_GPU_TESTS !== "1", timeout: 90_000 },
  async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ox-drag-iframe-"));
    const webDir = path.join(dir, "web");
    fs.mkdirSync(webDir, { recursive: true });
    fs.writeFileSync(path.join(webDir, "index.html"), IFRAME_FIXTURE_HTML);

    const oxpak = path.join(dir, "drag-iframe.oxpak");
    execFileSync(oxreactBin, ["pack", webDir, "--out", oxpak], { timeout: 20_000 });

    const driver = await OxreactDriver.launch({
      binaryPath: runtimeBin,
      args: [oxpak],
      headless: true,
      width: 400,
      height: 300,
      gpuAdapter: process.env.OXREACT_GPU_ADAPTER || "auto",
    });

    try {
      for (let i = 0; i < 20; i += 1) {
        if (await driver.eval("!!document.getElementById('frame').contentWindow?.__ready")) break;
        await driver.waitForIdle(1);
      }
      await driver.waitForIdle();

      // Iframe content origin is (60 + 4 + 6, 40 + 4 + 6) = (70, 50).
      // Scrolled by y=30: #card (layout x=10..70, y=20..70) is at child viewport (10..70, -10..40).
      // The top 10px red strip is scrolled above the iframe top; the visible 60x40 blue portion
      // sits at window (80..140, 50..90).
      const baseline = await capturePng(driver);
      assert.deepEqual(pixelAt(baseline, 100, 70), [0, 0, 255, 255]);
      assert.deepEqual(pixelAt(baseline, 200, 130), [255, 255, 255, 255]);

      // 1. Grab visible card at window (100, 70) -> child viewport (30, 20).
      //    Adjusted hotspot on clipped 60x40 blue card is (20, 20).
      //    Move to window (200, 130) -> clipped drag image covers (180..240, 110..150).
      await pointer(driver, "down", 100, 70, 1);
      await pointer(driver, "move", 200, 130, 1);
      await driver.waitForIdle();
      const firstDrag = await capturePng(driver);
      const blueGhost = pixelAt(firstDrag, 200, 130);
      assert.equal(blueGhost[2], 255);
      assert.equal(blueGhost[3], 255);
      assert.ok(
        blueGhost[0] >= 70 && blueGhost[0] <= 115 && blueGhost[0] === blueGhost[1],
        `expected translucent blue iframe drag image, got ${JSON.stringify(blueGhost)}`,
      );
      // Area immediately above y=110 must stay clean white (the scrolled-off red strip is clipped).
      assert.deepEqual(pixelAt(firstDrag, 200, 105), [255, 255, 255, 255]);
      assert.deepEqual(pixelAt(firstDrag, 178, 130), [255, 255, 255, 255]);
      assert.deepEqual(pixelAt(firstDrag, 242, 130), [255, 255, 255, 255]);

      // 2. Move inside iframe to window (220, 145) -> drag image shifts to (200..260, 125..165).
      await pointer(driver, "move", 220, 145, 1);
      await driver.waitForIdle();
      const movedDrag = await capturePng(driver);
      assert.deepEqual(pixelAt(movedDrag, 185, 115), [255, 255, 255, 255]);
      assert.deepEqual(pixelAt(movedDrag, 220, 145), blueGhost);

      // 3. Release -> drag image disappears and drop completes inside the iframe.
      await pointer(driver, "up", 220, 145, 0);
      await driver.waitForIdle();
      const afterDrop = await capturePng(driver);
      assert.deepEqual(pixelAt(afterDrop, 220, 145), [255, 255, 255, 255]);
      const events = await driver.eval("document.getElementById('frame').contentWindow.__events");
      assert.deepEqual(events, ["dragstart", "dragenter", "dragover", "drop", "dragend"]);

      // 4. Detached <canvas> setDragImage inside the srcdoc iframe:
      //    hotspot (10, 10), move to window (210, 140) -> green ghost at (200..240, 130..150).
      await driver.eval("document.getElementById('frame').contentWindow.__mode = 'detached-canvas'");
      await pointer(driver, "down", 100, 70, 1);
      await pointer(driver, "move", 210, 140, 1);
      await driver.waitForIdle();
      const canvasDrag = await capturePng(driver);
      const greenGhost = pixelAt(canvasDrag, 220, 140);
      assert.equal(greenGhost[3], 255);
      assert.ok(
        greenGhost[1] > greenGhost[0] + 60 && greenGhost[1] > greenGhost[2] + 60,
        `expected translucent green child-iframe canvas drag image, got ${JSON.stringify(greenGhost)}`,
      );
      assert.deepEqual(pixelAt(canvasDrag, 198, 140), [255, 255, 255, 255]);
      assert.deepEqual(pixelAt(canvasDrag, 242, 140), [255, 255, 255, 255]);
      await pointer(driver, "up", 210, 140, 0);
      await driver.waitForIdle();
      const afterCanvas = await capturePng(driver);
      assert.deepEqual(pixelAt(afterCanvas, 220, 140), [255, 255, 255, 255]);
    } finally {
      await driver.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  },
);
