// SPDX-License-Identifier: MIT
// Records journal taps of two unmodified apps in the real V8 runtime,
// headless, for the UIIR SVG path, CSS declaration and static resource
// measurements (roadmap M6, "then test SVG paths, CSS declarations and static
// paint resources independently").
//
//   excalidraw  vendor/excalidraw (upstream v0.18.1, unchanged). Toolbar,
//               menus and the properties panel are SVG icons; opening a menu
//               or selecting a shape mounts and unmounts them again.
//   workbench   apps/workbench. Monaco and the explorer write inline style
//               declarations on every layout.
//
// usage: node tests/aot/uiir/record-apps.mjs --app excalidraw|workbench
//          --binary <app built with --developer-hooks> --out <file.oxjtap>
//          [--checkpoints <file.json>]

import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { parseArgs } from "node:util";

import { OxreactDriver } from "../../compat/src/oxreact-driver.mjs";
import { NativeExcalidraw } from "../../excalidraw/src/flow/drivers.mjs";

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** Waits for a condition read from the page, with a bound. */
async function until(driver, expression, what, timeoutMs = 20_000) {
  const deadline = Date.now() + timeoutMs;
  for (;;) {
    if (await driver.eval(expression)) return;
    if (Date.now() > deadline) throw new Error(`timed out waiting for ${what}`);
    await sleep(100);
  }
}

const DOM_FACTS = `(() => ({
  svg: document.querySelectorAll("svg").length,
  paths: document.querySelectorAll("path").length,
  styled: document.querySelectorAll("[style]").length,
  images: document.querySelectorAll("img").length,
  elements: document.getElementsByTagName("*").length,
  dialogs: document.querySelectorAll('[role="dialog"], [role="menu"]').length,
}))()`;

async function excalidraw(binary) {
  const driver = await NativeExcalidraw.launch({ binaryPath: binary, headless: true, timeoutMs: 60_000 });
  const checkpoints = [];
  const mark = async (name) => {
    const facts = await driver.eval(DOM_FACTS);
    const state = await driver.state();
    checkpoints.push({
      name,
      ...facts,
      elementsInScene: state.scene?.elementCount ?? null,
      theme: state.scene?.appState?.theme ?? null,
    });
  };
  try {
    await until(
      driver,
      `!!document.querySelector('[data-testid="main-menu-trigger"]') && document.querySelectorAll('[data-testid^="toolbar-"]').length >= 5`,
      "the Excalidraw toolbar",
      60_000,
    );
    await sleep(1500);
    await mark("empty-scene");

    // Menus mount their SVG icons on open and unmount them on close.
    for (let round = 0; round < 2; round++) {
      await driver.mainMenu();
      await until(driver, `!!document.querySelector('[data-testid="image-export-button"]')`, "the main menu");
      await mark(`menu-open-${round}`);
      await driver.closeDialogs();
      await sleep(300);
    }

    // Selecting a shape mounts the properties panel; Escape unmounts it.
    const shapes = [
      ["rectangle", { x: 0.32, y: 0.35 }, { x: 0.46, y: 0.55 }],
      ["ellipse", { x: 0.5, y: 0.33 }, { x: 0.64, y: 0.53 }],
      ["diamond", { x: 0.3, y: 0.62 }, { x: 0.42, y: 0.8 }],
    ];
    for (const [tool, from, to] of shapes) {
      await driver.selectTool(tool);
      await driver.dragOnCanvas(from, to);
      await until(driver, `!!document.querySelector(".App-menu__left, .properties-content, .selected-shape-actions")`, "the properties panel");
      await mark(`selected-${tool}`);
      await driver.press("Escape");
      await sleep(400);
    }

    // The help dialog is a large static tree of text and key labels.
    await driver.press("?", { shift: true });
    await until(driver, `!!document.querySelector(".HelpDialog, [role='dialog']")`, "the help dialog");
    await mark("help-open");
    await driver.closeDialogs();
    await sleep(300);

    // Theme changes rewrite classes and inline styles across the UI.
    await driver.press("d", { shift: true, alt: true });
    await sleep(800);
    await mark("dark");
    await driver.press("d", { shift: true, alt: true });
    await sleep(800);
    await mark("light");

    // Every tool once, then back to selection.
    for (const key of ["r", "d", "o", "a", "l", "p", "t", "x", "e", "1"]) {
      await driver.press(key);
      await sleep(150);
    }
    await sleep(500);
    await mark("tools");
    const last = checkpoints.at(-1);
    assert.equal(last.elementsInScene, 3, "three shapes were drawn");
  } finally {
    await driver.close();
  }
  return checkpoints;
}

async function workbench(binary, out) {
  const driver = await OxreactDriver.launch({
    binaryPath: binary,
    args: ["--record-journal", out],
    width: 1280,
    height: 800,
    headless: true,
    timeoutMs: 60_000,
  });
  const checkpoints = [];
  const mark = async (name) => checkpoints.push({ name, ...(await driver.eval(DOM_FACTS)) });
  try {
    await driver.waitForSelector('[data-testid="workbench"]', 60_000);
    await until(driver, `!!document.querySelector(".monaco-editor .view-lines")`, "the editor", 60_000);
    await sleep(1000);
    await mark("start");
    const files = await driver.eval(
      `Array.from(document.querySelectorAll('[data-testid^="file-"]')).map((e) => e.getAttribute("data-testid"))`,
    );
    assert.ok(files.length >= 3, "the explorer lists files");
    for (const file of files.slice(0, 6)) {
      await driver.click(`[data-testid="${file}"]`);
      await sleep(400);
    }
    await mark("files-opened");

    // Typing relays out the edited lines.
    await driver.click(".monaco-editor .view-lines");
    await driver.press("End");
    await driver.type("\n// uiir trace: inline styles\n");
    await sleep(600);
    await mark("typed");

    await driver.click('[data-testid="toggle-diff"]');
    await sleep(1200);
    await mark("diff");
    await driver.click('[data-testid="toggle-diff"]');
    await sleep(800);
    await mark("editor-again");

    // Revisit the opened files.
    for (const file of files.slice(0, 6).reverse()) {
      await driver.click(`[data-testid="${file}"]`);
      await sleep(300);
    }
    await mark("revisited");
  } finally {
    await driver.close();
  }
  return checkpoints;
}

async function main() {
  const { values } = parseArgs({
    options: {
      app: { type: "string" },
      binary: { type: "string" },
      out: { type: "string" },
      checkpoints: { type: "string" },
    },
  });
  assert.ok(values.app && values.binary && values.out, "--app, --binary and --out are required");
  const out = path.resolve(values.out);
  fs.mkdirSync(path.dirname(out), { recursive: true });
  let checkpoints;
  if (values.app === "excalidraw") {
    // NativeExcalidraw takes no extra arguments; the runtime reads the same
    // switch from the environment.
    process.env.OXREACT_RECORD_JOURNAL = out;
    checkpoints = await excalidraw(path.resolve(values.binary));
  } else if (values.app === "workbench") {
    checkpoints = await workbench(path.resolve(values.binary), out);
  } else {
    throw new Error(`unknown app ${values.app}`);
  }
  const summary = { app: values.app, tap: out, checkpoints };
  if (values.checkpoints) fs.writeFileSync(values.checkpoints, JSON.stringify(summary, null, 2));
  console.log(JSON.stringify({ tap: out, checkpoints: checkpoints.map((c) => [c.name, c.elements, c.paths, c.styled]) }));
}

if (import.meta.url === `file://${process.argv[1]}`) {
  await main();
}
