// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { OxreactDriver } from "./oxreact-driver.mjs";

test("contentWindow.focus() sends the keyboard into the frame and window.focus() takes it back", {
  skip: process.env.OXREACT_GPU_TESTS !== "1", timeout: 45_000,
}, async () => {
  const root = fileURLToPath(new URL("../../../", import.meta.url));
  const suffix = process.platform === "win32" ? ".exe" : "";
  const fixture = path.join(root, "tests/fixtures/frame-menu");
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "frame-focus-"));
  let driver;
  try {
    const pack = path.join(work, "frame-menu.oxpak");
    execFileSync(process.env.OXREACT_BIN ?? path.join(root, "target/debug/oxreact" + suffix),
      ["pack", fixture, "--html", path.join(fixture, "index.html"), "--out", pack], { timeout: 15_000 });
    driver = await OxreactDriver.launch({
      binaryPath: process.env.OXREACT_RUNTIME_BIN ?? path.join(root, "target/debug/oxreact-runtime" + suffix),
      args: [pack], width: 520, height: 400, gpuAdapter: process.env.OXREACT_GPU_ADAPTER,
    });
    await driver.waitForIdle(3);
    await driver.click("#before");
    await driver.eval(`(() => {
      const frame = document.querySelector("iframe");
      globalThis.seen = [];
      before.addEventListener("blur", () => seen.push("input blur"));
      addEventListener("blur", () => seen.push("window blur"));
      frame.contentWindow.addEventListener("focus", () => seen.push("frame focus"));
      frame.contentWindow.focus();
    })()`);
    const state = () => driver.eval(`[document.activeElement.localName, document.hasFocus(),
      document.querySelector("iframe").contentDocument.hasFocus(), seen.join()]`);
    assert.deepEqual(await state(), ["iframe", true, true, "input blur,window blur,frame focus"]);
    await driver.press("Tab");
    await driver.type("abc");
    const value = "document.querySelector('iframe').contentDocument.querySelector('input').value";
    assert.equal(await driver.eval(value), "abc");
    assert.equal(await driver.eval("before.value"), "");
    // The frame hands the keyboard back to its parent.
    await driver.eval("document.querySelector('iframe').contentWindow.eval('parent.focus()')");
    assert.deepEqual((await state()).slice(0, 3), ["body", true, false]);
    await driver.type("d");
    assert.equal(await driver.eval(value), "abc");
    // The field lost the frame's focus when the parent took over, as in Chromium.
    await driver.eval("document.querySelector('iframe').contentWindow.focus()");
    assert.equal(await driver.eval("document.querySelector('iframe').contentDocument.activeElement.localName"), "body");
  } finally {
    await driver?.close();
    fs.rmSync(work, { recursive: true, force: true });
  }
});
