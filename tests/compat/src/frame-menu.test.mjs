// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { OxreactDriver } from "./oxreact-driver.mjs";

test("the preview gets first refusal on its window's Save accelerator", {
  skip: process.env.OXREACT_GPU_TESTS !== "1", timeout: 45_000,
}, async () => {
  const root = fileURLToPath(new URL("../../../", import.meta.url));
  const suffix = process.platform === "win32" ? ".exe" : "";
  const fixture = path.join(root, "tests/fixtures/frame-menu");
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "frame-menu-"));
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
    await driver.press("Tab");
    await driver.type("abc");
    const value = "document.querySelector('iframe').contentDocument.querySelector('input').value";
    assert.equal(await driver.eval(value), "abc");
    await driver.press("Tab");
    assert.equal(await driver.eval("document.activeElement.id"), "after");
    await driver.press("Tab", { shift: true });
    await driver.press("s", { primary: true });
    const counts = () => driver.eval("document.getElementById('counts').textContent");
    await driver.waitForIdle(3);
    assert.equal(await counts(), "Preview saves: 1 / Menu saves: 0");
    await driver.request("menu.activate", { id: "save" });
    await driver.click("#after");
    await driver.press("s", { primary: true });
    await driver.waitForIdle(3);
    assert.equal(await counts(), "Preview saves: 1 / Menu saves: 2");
    assert.equal(await driver.eval(value), "abc");
  } finally {
    await driver?.close();
    fs.rmSync(work, { recursive: true, force: true });
  }
});
