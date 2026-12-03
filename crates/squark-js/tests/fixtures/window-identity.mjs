// SPDX-License-Identifier: MIT
// Run the iframe navigation reference in the project's pinned Chromium.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { chromium } from "playwright-core";
import { playwrightChromiumPath } from "../../../../scripts/chromium-path.mjs";

const sample = await readFile(new URL("./window-identity.js", import.meta.url), "utf8");
const executablePath = playwrightChromiumPath();
assert.ok(executablePath, "Install the Playwright-pinned Chromium");
const browser = await chromium.launch({ executablePath });
try {
  const page = await browser.newPage();
  await page.route("http://frames.test/**", route => route.fulfill({
    contentType: "text/html",
    body: `<!doctype html><script>window.sample = ${sample}</script>`,
  }));
  await page.goto("http://frames.test/parent");
  const checks = await page.evaluate(async sample => {
    const iframe = document.createElement("iframe");
    const loaded = () => new Promise(resolve => iframe.addEventListener("load", resolve, { once: true }));
    const firstLoad = loaded();
    iframe.src = "/first";
    document.body.append(iframe);
    const saved = iframe.contentWindow;
    const blank = saved.eval(sample);
    saved.blankMarker = 1;
    const sameWindow = state => [state.scriptThis, state.implicitThis, state.window,
      state.globalThis, state.document.defaultView].every(value => value === saved);
    const results = {
      sameOriginBlank: saved.parent === window && blank.array !== Array && sameWindow(blank),
    };
    await firstLoad;
    const first = saved.sample;
    results.initialWindowReuse = sameWindow(first) && first.document !== blank.document &&
      first.array === blank.array && saved.blankMarker === 1 && blank.readDocument() === first.document;
    let previous = first;
    for (const path of ["/second", "/third"]) {
      const nextLoad = loaded();
      iframe.src = path;
      await nextLoad;
      const current = saved.sample;
      results[path] = saved === iframe.contentWindow && sameWindow(current) &&
        current.document === iframe.contentDocument && current.document !== previous.document &&
        current.array !== previous.array && saved.blankMarker === undefined &&
        previous.readDocument() === previous.document && first.readDocument() === first.document &&
        (0, previous.readThis)() === saved;
      previous = current;
    }
    iframe.remove();
    results.removal = iframe.contentWindow === null && iframe.contentDocument === null &&
      first.readDocument() === first.document;
    return results;
  }, sample);
  for (const [name, passed] of Object.entries(checks)) assert.equal(passed, true, name);
  console.log(`Chromium ${browser.version()}: ${Object.keys(checks).join(", ")} passed`);
} finally {
  await browser.close();
}
