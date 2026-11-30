#!/usr/bin/env node
// SPDX-License-Identifier: MIT
// Writes docs/support.md, the support table, from the code:
//   1. the CSS classes in crates/squark-style/tests/support_table.json, which
//      `cargo test -p squark-style --test support_table` checks against
//      squark-style;
//   2. what squark-dom's build defines on window (src/window.mjs);
//   3. the pinned Chromium's window and CSS properties (data/chromium.json,
//      written by src/chromium.mjs).
//
// Usage: node --experimental-vm-modules tests/support-table/src/generate.mjs [--check]
//   --check  exit 1 if docs/support.md is out of date, without writing it.

import { readFileSync, writeFileSync } from "node:fs";
import { relative, resolve } from "node:path";
import { fileURLToPath } from "node:url";

import { pinnedChromium } from "../../../scripts/chromium-path.mjs";
import { renderPage } from "./render.mjs";
import { readSquarkWindow } from "./window.mjs";

const repoRoot = fileURLToPath(new URL("../../../", import.meta.url));
export const PAGE = resolve(repoRoot, "docs/support.md");
export const CSS_TABLE = resolve(repoRoot, "crates/squark-style/tests/support_table.json");
export const CHROMIUM_DATA = resolve(repoRoot, "tests/support-table/data/chromium.json");

const REGENERATE = "npm run generate --workspace @strange-quark/support-table";

function readJson(path) {
  return JSON.parse(readFileSync(path, "utf8"));
}

/** The page the code describes now. */
export async function expectedPage() {
  const chromium = readJson(CHROMIUM_DATA);
  const pinned = pinnedChromium().browserVersion;
  if (pinned !== null && pinned !== chromium.chromium) {
    throw new Error(
      `${relative(repoRoot, CHROMIUM_DATA)} describes Chromium ${chromium.chromium}, but playwright-core pins ` +
        `${pinned}. Run npm run chromium --workspace @strange-quark/support-table, then ${REGENERATE}.`,
    );
  }
  const css = readJson(CSS_TABLE);
  const squark = await readSquarkWindow(chromium.javascriptBuiltins);
  return renderPage({ css, chromium, squark });
}

/** Null when the committed page is current, or what to do about it. */
export async function checkPage(page = PAGE) {
  const expected = await expectedPage();
  let actual = "";
  try {
    actual = readFileSync(page, "utf8").replace(/\r\n/g, "\n");
  } catch {
    // Missing counts as out of date.
  }
  if (actual === expected) return null;
  return `${relative(repoRoot, page)} is out of date with the code. Run ${REGENERATE} and commit the result.`;
}

async function main() {
  if (process.argv.includes("--check")) {
    const problem = await checkPage();
    if (problem !== null) {
      console.error(problem);
      process.exitCode = 1;
    }
    return;
  }
  writeFileSync(PAGE, await expectedPage());
  console.log(`wrote ${relative(repoRoot, PAGE)}`);
}

if (process.argv[1] && fileURLToPath(import.meta.url) === resolve(process.argv[1])) {
  main().catch((error) => {
    console.error(error.message ?? error);
    process.exitCode = 1;
  });
}
