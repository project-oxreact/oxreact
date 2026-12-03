// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import path from "node:path";

export async function runFramePreviewScript(driver, { screenshotDir = null } = {}) {
  const checkpoints = [], screenshots = {};
  const frame = "document.querySelector('iframe')";
  const child = frame + ".contentDocument";
  async function expectStatus(value) {
    for (let i = 0; i < 60; i++) {
      await driver.waitForIdle(2);
      const state = await driver.queryText("#status");
      if (state === value) {
        checkpoints.push({ name: value, state });
        return;
      }
    }
    assert.fail(`Expected ${value}, got ${await driver.queryText("#status")}`);
  }
  async function clickChild(selector) {
    const point = await driver.eval(`(() => {
      const frame = ${frame}, box = frame.getBoundingClientRect();
      const target = frame.contentDocument.querySelector(${JSON.stringify(selector)}).getBoundingClientRect();
      return { x: box.x + frame.clientLeft + target.x + target.width / 2,
               y: box.y + frame.clientTop + target.y + target.height / 2 };
    })()`);
    await driver.click(point);
  }
  await driver.waitForSelector("#update");
  await expectStatus("Draft");
  await clickChild("#draft");
  await expectStatus("Draft selected");
  await driver.eval(`window.initialPreview = ${frame}.contentWindow; true`);
  await driver.click("#update");
  await expectStatus("Proof 1");
  await driver.click("#update");
  await expectStatus("Proof 2");
  await clickChild("#annotation");
  await driver.type("Ready");
  await driver.press("Tab");
  assert.equal(await driver.eval(child + ".activeElement.id"), "send");
  await driver.press("Enter");
  await expectStatus("Ready");
  const box = await driver.queryRect("iframe");
  await driver.wheel(box.x + 100, box.y + 90, 0, 90);
  for (let i = 0; i < 24 && !(await driver.eval(frame + ".contentWindow.scrollY > 0")); i++) {
    await driver.waitForIdle(2);
  }
  const scrolled = await driver.eval(`[${frame}.contentWindow.scrollY > 0, window.scrollY === 0]`);
  assert.deepEqual(scrolled, [true, true]);
  checkpoints.push({name: "Child scrolled", state: scrolled});
  await driver.click("#file");
  await expectStatus("File opened");
  const sameWindow = await driver.eval(frame + ".contentWindow === initialPreview");
  assert.equal(sameWindow, true);
  checkpoints.push({name: "Window identity", state: sameWindow});
  if (screenshotDir) {
    screenshots.packaged = path.join(screenshotDir, "packaged.png");
    await driver.screenshot(screenshots.packaged);
  }
  await driver.click("#close");
  await expectStatus("Closed");
  assert.equal(await driver.queryCount("iframe"), 0);
  return { checkpoints, screenshots };
}
