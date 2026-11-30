#!/usr/bin/env node
// SPDX-License-Identifier: MIT
// Writes data/chromium.json, the reference the support table compares
// against: what the pinned Chromium (scripts/chromium-path.mjs) defines on
// the window of a secure page, and the CSS properties it supports.
//
// Usage: node tests/support-table/src/chromium.mjs
// Run it when the pinned Chromium changes, then regenerate the page
// (src/generate.mjs). The page check fails until both are done.

import { writeFileSync } from "node:fs";
import { createRequire } from "node:module";
import { fileURLToPath } from "node:url";

import { chromiumVersion, findChromiumPath, pinnedChromium } from "../../../scripts/chromium-path.mjs";
import { javascriptBuiltins, readWindow } from "./window.mjs";

export const CHROMIUM_DATA = fileURLToPath(new URL("../data/chromium.json", import.meta.url));

/** The CSS property names a page's CSSOM exposes that `CSS.supports` accepts. */
function readCssProperties() {
  const candidates = new Set(["float"]);
  // Chromium exposes each property as a camel-cased named property.
  for (const name of Object.getOwnPropertyNames(document.documentElement.style)) {
    candidates.add(name
      .replace(/^(webkit|epub)(?=[A-Z])/, "-$1")
      .replace(/[A-Z]/g, (letter) => `-${letter.toLowerCase()}`));
  }
  const computed = getComputedStyle(document.documentElement);
  for (let index = 0; index < computed.length; index++) candidates.add(computed[index]);
  return [...candidates].filter((name) => CSS.supports(name, "inherit")).sort();
}

async function main() {
  const require = createRequire(import.meta.url);
  const { chromium } = require("playwright-core");
  const executablePath = findChromiumPath({ allowSystem: false });
  const browser = await chromium.launch({ executablePath, headless: true });
  let window;
  let css;
  try {
    const page = await browser.newPage();
    // A secure origin, as an app's, so [SecureContext] APIs count.
    await page.route("**/*", (route) =>
      route.fulfill({ contentType: "text/html", body: "<!doctype html><title>window</title>" }));
    await page.goto("https://app.invalid/");
    if (!(await page.evaluate(() => isSecureContext))) throw new Error("the reference page is not a secure context");
    window = await page.evaluate(`(${readWindow})(window)`);
    css = await page.evaluate(readCssProperties);
  } finally {
    await browser.close();
  }
  // ECMAScript's globals come from V8 on both sides, so neither counts them.
  // The list is kept with the data so the page does not depend on the V8
  // of the Node that checks it.
  const builtins = javascriptBuiltins();
  const kinds = { interface: [], function: [], object: [] };
  for (const [name, kind] of Object.entries(window)) {
    if (!builtins.includes(name)) kinds[kind].push(name);
  }
  const data = {
    chromium: pinnedChromium().browserVersion,
    version: chromiumVersion(executablePath),
    javascriptBuiltins: builtins,
    interfaces: kinds.interface.sort(),
    functions: kinds.function.sort(),
    objects: kinds.object.sort(),
    cssProperties: css,
  };
  writeFileSync(CHROMIUM_DATA, `${JSON.stringify(data, null, 1)}\n`);
  console.log(
    `${CHROMIUM_DATA}: ${data.version}, ${data.interfaces.length} interfaces, ` +
      `${data.functions.length} functions, ${data.objects.length} objects, ${css.length} CSS properties`,
  );
}

if (process.argv[1] && fileURLToPath(import.meta.url) === process.argv[1]) {
  main().catch((error) => {
    console.error(error);
    process.exitCode = 1;
  });
}
