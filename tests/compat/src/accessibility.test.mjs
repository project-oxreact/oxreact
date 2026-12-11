// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright-core";
import { findChromiumPath, chromiumRenderOptions } from "../../../scripts/chromium-path.mjs";
import { OxreactDriver } from "./oxreact-driver.mjs";

const root = fileURLToPath(new URL("../../../", import.meta.url));
const fixture = path.join(root, "tests/a11y/basic.html");
const bin = name => path.join(root, "target/debug", name + (process.platform === "win32" ? ".exe" : ""));

test("the window accessibility tree follows finalized layout, control state and focus", {
  skip: process.env.OXREACT_GPU_TESTS !== "1", timeout: 90_000,
}, async () => {
  const work = await fs.mkdtemp(path.join(os.tmpdir(), "oxreact-a11y-"));
  let driver, browser;
  try {
    const pack = path.join(work, "fixture.oxpak");
    execFileSync(process.env.OXREACT_BIN ?? bin("oxreact"),
      ["pack", path.dirname(fixture), "--html", fixture, "--out", pack], { timeout: 15_000 });
    driver = await OxreactDriver.launch({ binaryPath: process.env.OXREACT_RUNTIME_BIN ?? bin("oxreact-runtime"),
      args: [pack], width: 800, height: 600, gpuAdapter: process.env.OXREACT_GPU_ADAPTER });
    browser = await chromium.launch({ executablePath: findChromiumPath(), ...chromiumRenderOptions() });
    const page = await browser.newPage({ viewport: { width: 800, height: 600 } });
    await page.setContent(await fs.readFile(fixture, "utf8"));
    const cdp = await page.context().newCDPSession(page);
    await cdp.send("Accessibility.enable");
    for (const mutation of [
      "document.getElementById('save').focus()",
      "document.getElementById('save').setAttribute('aria-label','Apply'); document.getElementById('drink').selectedIndex=1; document.getElementById('notify').checked=false; document.getElementById('notify').focus()",
    ]) {
      await page.evaluate(mutation);
      await driver.eval(mutation);
      const tree = await driver.accessibilityTree();
      const { nodes } = await cdp.send("Accessibility.getFullAXTree");
      for (const [id, role] of Object.entries({ heading: "Heading", save: "Button", disabled: "Button", notify: "CheckBox" })) {
        const actual = tree.nodes.find(n => n.authorId === id);
        const expected = nodes.find(n => !n.ignored && n.role.value === role.toLowerCase() && n.name.value === actual?.name);
        assert.ok(expected, JSON.stringify(actual));
        assert.equal(actual.role, role);
        const props = Object.fromEntries(expected.properties.map(p => [p.name, p.value.value]));
        assert.equal(actual.id === tree.focus, !!props.focused, id);
        assert.equal(actual.disabled, !!props.disabled, id);
        if (id === "notify") assert.equal(actual.checked.toLowerCase(), props.checked);
        if (id === "heading") assert.equal(actual.level, props.level);
      }
      const byAuthor = id => tree.nodes.find(n => n.authorId === id);
      for (const [id, role] of [["named","heading"],["email","textbox"],["notes","textbox"],["self","button"],["decorated","button"],["range","slider"]]) {
        const actual = byAuthor(id);
        const expected = nodes.find(n => !n.ignored && n.role.value === role && n.name.value === actual.name);
        assert.ok(expected, id + " AX name: " + actual.name);
        assert.equal(actual.description ?? "", expected.description?.value ?? "", id);
      }
      const drink = nodes.find(n => n.role.value === "combobox" && n.name.value === "Drink");
      assert.equal(byAuthor("drink").value, drink.value.value);
      assert.equal(byAuthor("tea").selected, drink.value.value === "Tea");
      assert.equal(byAuthor("notes").value, "one\ntwo");
      assert.equal(byAuthor("range").numericValue, 2);
      assert.equal(byAuthor("range").value, "Medium");
      assert.deepEqual(byAuthor("choices").controls, [byAuthor("status").id]);
      assert.ok(byAuthor("choices").children.includes(byAuthor("opt").id));
      assert.equal(byAuthor("choices").activeDescendant, byAuthor("opt").id);
      assert.equal(byAuthor("status").live, "Polite");
      assert.equal(byAuthor("status").busy, true);
      assert.equal(byAuthor("status").relevant, "removals");
      assert.ok(!tree.nodes.some(n => n.authorId === "hidden"));
      assert.ok(!JSON.stringify(tree).includes("private123"));
      const actual = tree.nodes.find(n => n.authorId === "save").bounds;
      const rect = await page.locator("#save").boundingBox();
      for (const key of Object.keys(rect)) assert.ok(Math.abs(actual[key] - rect[key]) <= 1, key);
    }
  } finally {
    await driver?.close();
    await browser?.close();
    await fs.rm(work, { force: true, recursive: true });
  }
});
