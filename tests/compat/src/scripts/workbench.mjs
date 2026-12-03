// SPDX-License-Identifier: MIT
// Shared interaction script for apps/workbench (runs identically on ChromiumDriver and SquarkDriver).
// Exercises Monaco Editor (typing, a completion provider, a hover provider, the find widget, tabs
// over several models, the Shadow DOM context menu and the diff editor) and xterm.js connected to
// the app's shell (commands, line editing, history and Ctrl+C).

import assert from "node:assert/strict";
import path from "node:path";
import { waitForExpr } from "./library-helpers.mjs";

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

/** Waits for an expression; idle waits alone cannot see Monaco's timers and its worker. */
const waitFor = (driver, expression, what) => waitForExpr(driver, expression, { what, timeoutMs: 15_000, intervalMs: 25 });

/** Lets delayed editor work land (word highlights, hover fade-in) before a checkpoint or screenshot. */
async function settle(driver, ms = 400) {
  await sleep(ms);
  await driver.waitForIdle(3);
}

const APP = `(() => {
  const text = (selector) => document.querySelector(selector)?.textContent.trim() ?? null;
  const root = document.querySelector('[data-testid="workbench"]');
  return {
    active: root.dataset.active,
    view: root.dataset.view,
    tabs: [...document.querySelectorAll('[role="tab"]')].map((tab) => ({
      name: tab.querySelector(".wb-name").textContent,
      path: tab.dataset.path,
      selected: tab.getAttribute("aria-selected") === "true",
      dirty: tab.dataset.dirty === "true",
    })),
    status: {
      cursor: text('[data-testid="status-cursor"]'),
      dirty: text('[data-testid="status-dirty"]'),
      diff: text('[data-testid="status-diff"]'),
      terminal: text('[data-testid="status-terminal"]'),
      language: text('[data-testid="status-language"]'),
    },
  };
})()`;

const EDITOR = "window.__workbench.editor()";

const SUGGESTIONS = `(() => {
  const widget = document.querySelector(".editor-widget.suggest-widget.visible");
  if (!widget) return null;
  return [...widget.querySelectorAll(".monaco-list-row")]
    .sort((a, b) => Number(a.dataset.index) - Number(b.dataset.index))
    .map((row) => ({
      label: row.querySelector(".label-name")?.textContent ?? null,
      detail: row.querySelector(".details-label")?.textContent ?? null,
      focused: row.classList.contains("focused"),
    }));
})()`;

const HOVER = `(() => {
  const hover = [...document.querySelectorAll(".monaco-editor .monaco-resizable-hover .monaco-hover")]
    .find((node) => !node.classList.contains("hidden") && node.textContent.trim() !== "");
  if (!hover) return null;
  return {
    code: hover.querySelector(".monaco-tokenized-source")?.textContent ?? null,
    tokens: hover.querySelectorAll(".monaco-tokenized-source span").length,
    paragraphs: [...hover.querySelectorAll(".rendered-markdown p")].map((p) => p.textContent),
  };
})()`;

const FIND = `(() => {
  const widget = document.querySelector(".editor-widget.find-widget");
  if (!widget) return null;
  return {
    visible: widget.classList.contains("visible"),
    value: widget.querySelector(".monaco-findInput textarea, .monaco-findInput input")?.value ?? null,
    matches: widget.querySelector(".matchesCount")?.textContent ?? null,
  };
})()`;

// Monaco renders the editor's context menu inside a shadow root it attaches to a host element.
const MENU = `(() => {
  const host = [...document.querySelectorAll(".shadow-root-host")]
    .find((node) => node.shadowRoot?.querySelector(".monaco-menu .action-item"));
  if (!host) return null;
  const items = [...host.shadowRoot.querySelectorAll(".monaco-menu .action-item")]
    .filter((item) => !item.classList.contains("disabled"))
    .map((item) => ({
      label: item.querySelector(".action-label")?.textContent ?? null,
      keybinding: item.querySelector(".keybinding")?.textContent || null,
    }));
  return { inShadowRoot: host.shadowRoot.mode, items };
})()`;

const menuItemPoint = (label) => `(() => {
  const host = [...document.querySelectorAll(".shadow-root-host")]
    .find((node) => node.shadowRoot?.querySelector(".monaco-menu .action-item"));
  const item = [...host.shadowRoot.querySelectorAll(".monaco-menu .action-item")]
    .find((node) => node.querySelector(".action-label")?.textContent === ${JSON.stringify(label)});
  const rect = item.querySelector(".action-menu-item").getBoundingClientRect();
  return { x: Math.round(rect.left + 24), y: Math.round(rect.top + rect.height / 2) };
})()`;

const DIFF = "window.__workbench.diff()";
const TERMINAL = "window.__workbench.terminal()";
const TERMINAL_IDLE = "window.__workbench.terminal().pendingWrites === 0";

function line(editor, lineNumber) {
  return editor.value.split("\n")[lineNumber - 1];
}

export async function runWorkbenchScript(driver, { screenshotDir = null } = {}) {
  const screenshots = {};
  const checkpoints = [];
  const snap = async (name) => {
    if (!screenshotDir) return;
    const file = path.join(screenshotDir, `${name}.png`);
    await driver.screenshot(file);
    screenshots[name] = file;
  };
  const record = async (name, expressions) => {
    const state = {};
    for (const [key, expression] of Object.entries(expressions)) state[key] = await driver.eval(expression);
    checkpoints.push({ name, state });
    return state;
  };
  const clientPoint = (lineNumber, column) => driver.eval(`window.__workbench.clientPoint(${lineNumber}, ${column})`);

  await driver.waitForSelector(".monaco-editor .view-lines");
  await driver.waitForSelector(".xterm-rows");
  await waitFor(driver, `${TERMINAL_IDLE} && window.__workbench.terminal().lines.length >= 2`, "shell prompt");
  await settle(driver);

  // 1. The workbench opens src/index.ts and the shell's prompt.
  const ports = `[".monaco-scrollable-element", ".xterm-viewport"].map(selector => {
    const port = document.querySelector(selector);
    return [port.clientWidth, port.clientHeight, port.scrollHeight];
  })`;
  const initial = await record("initial", { app: APP, editor: EDITOR, terminal: TERMINAL, ports });
  assert.equal(initial.app.active, "src/index.ts");
  assert.deepEqual(initial.app.tabs.map((tab) => tab.path), ["src/index.ts", "src/router.ts"]);
  assert.equal(initial.editor.language, "typescript");
  assert.equal(line(initial.editor, 1), 'import { createRouter } from "./router";');
  assert.deepEqual(initial.terminal.lines, [
    "Workbench shell (in-memory files, not a PTY). Type help for commands.",
    "beacon:~$ ",
  ]);
  assert.equal(initial.app.status.cursor, "Ln 1, Col 1");
  await snap("workbench-initial");

  // 2. Typing: a new line after the last statement, with a correction.
  await driver.click(await clientPoint(20, 1));
  await driver.press("End");
  await driver.press("Enter");
  await driver.type("const uptimeMs = 41;");
  await driver.press("Backspace");
  await driver.press("Backspace");
  await driver.type("2;");
  await settle(driver, 100);
  const typed = await record("typed", { app: APP, editor: EDITOR });
  assert.equal(line(typed.editor, 21), "const uptimeMs = 42;");
  assert.deepEqual(typed.editor.position, { lineNumber: 21, column: 21 });
  assert.equal(typed.app.status.cursor, "Ln 21, Col 21");
  assert.equal(typed.app.tabs[0].dirty, true);

  // 3. Completion: the provider's items filtered by a prefix, accepted as a snippet,
  //    then the whole list with keyboard selection.
  await driver.press("Enter");
  await driver.type("he");
  await driver.press(" ", { ctrl: true });
  await waitFor(driver, `(${SUGGESTIONS})?.length > 0`, "filtered suggestions");
  await settle(driver, 100);
  const filtered = await record("completion-filtered", { suggestions: SUGGESTIONS });
  assert.deepEqual(filtered.suggestions.map((row) => row.label), ["healthCheck"]);
  await driver.press("Enter");
  await driver.type("config.name");
  await driver.press("Tab");
  await driver.type(";");
  await settle(driver, 100);
  const accepted = await record("completion-accepted", { editor: EDITOR, suggestions: SUGGESTIONS });
  assert.equal(line(accepted.editor, 22), "healthCheck(config.name);");
  assert.equal(accepted.suggestions, null);

  await driver.press("Enter");
  await driver.press(" ", { ctrl: true });
  await waitFor(driver, `(${SUGGESTIONS})?.length === 5`, "all suggestions");
  await settle(driver);
  const all = await record("completion-all", { suggestions: SUGGESTIONS });
  assert.deepEqual(all.suggestions.map((row) => row.label), [
    "createRouter",
    "healthCheck",
    "formatDuration",
    "describeService",
    "log",
  ]);
  assert.equal(all.suggestions[0].focused, true);
  await snap("workbench-completion");
  for (let i = 0; i < 4; i++) await driver.press("ArrowDown");
  await driver.press("Enter");
  await driver.type("uptimeMs");
  await driver.press("Escape");
  await settle(driver, 100);
  const snippet = await record("completion-snippet", { app: APP, editor: EDITOR });
  assert.equal(line(snippet.editor, 23), "console.log(uptimeMs);");
  assert.equal(snippet.app.status.cursor, "Ln 23, Col 21");

  // 4. Hover: the provider's signature, tokenized as TypeScript, and its documentation.
  const hoverPoint = await clientPoint(1, 12);
  await driver.move(hoverPoint.x, hoverPoint.y);
  await waitFor(driver, `(${HOVER})?.tokens > 0`, "hover with a code block");
  await settle(driver);
  const hover = await record("hover", { hover: HOVER });
  assert.equal(hover.hover.code, "function createRouter(): Router");
  assert.deepEqual(hover.hover.paragraphs, ["Creates an in-memory HTTP route table."]);
  await snap("workbench-hover");
  await driver.move(100, 420);
  await driver.press("Escape");
  await waitFor(driver, `(${HOVER}) === null`, "hover hidden");

  // 5. Find widget: matches, next match, close.
  await driver.press("f", { primary: true });
  await waitFor(driver, `(${FIND})?.visible`, "find widget");
  await driver.type("config");
  await waitFor(driver, `(${FIND})?.matches?.includes(" of ")`, "find matches");
  await settle(driver, 200);
  const find = await record("find", { find: FIND, editor: EDITOR });
  assert.equal(find.find.value, "config");
  assert.match(find.find.matches, /^\d+ of 11$/);
  await driver.press("Enter");
  await settle(driver);
  const findNext = await record("find-next", { find: FIND, editor: EDITOR });
  assert.notDeepEqual(findNext.editor.selection, find.editor.selection);
  await snap("workbench-find");
  await driver.press("Escape");
  await settle(driver, 200);
  const findClosed = await record("find-closed", { find: FIND, editor: EDITOR });
  assert.equal(findClosed.find.visible, false);
  assert.equal(findClosed.editor.focused, true);

  // 6. Context menu in a shadow root: open it on `describeService`, then Change All Occurrences.
  await driver.contextClick(await clientPoint(11, 20));
  await waitFor(driver, `(${MENU})?.items.length > 0`, "context menu");
  await settle(driver);
  const menu = await record("context-menu", { menu: MENU });
  assert.equal(menu.menu.inShadowRoot, "open");
  const changeAllKeybinding = process.platform === "darwin" ? "⌘F2" : "Ctrl+F2";
  assert.deepEqual(menu.menu.items[0], { label: "Change All Occurrences", keybinding: changeAllKeybinding });
  await snap("workbench-context-menu");
  await driver.click(await driver.eval(menuItemPoint("Change All Occurrences")));
  await waitFor(driver, `(${MENU}) === null && window.__workbench.editor().selections === 2`, "all occurrences selected");
  await driver.type("summarizeService");
  await driver.press("Escape");
  await settle(driver, 100);
  const renamed = await record("rename-all", { editor: EDITOR });
  assert.equal(line(renamed.editor, 11), "export function summarizeService(config: ServiceConfig): string {");
  assert.equal(line(renamed.editor, 19), "console.log(summarizeService(config));");
  assert.equal(renamed.editor.selections, 1);

  // 7. Tabs: switch models, open a file from the explorer, and come back to the same cursor.
  await driver.click('[data-testid="tab-src/router.ts"]');
  await settle(driver, 100);
  const router = await record("tab-router", { app: APP, editor: EDITOR });
  assert.equal(router.app.active, "src/router.ts");
  assert.equal(line(router.editor, 1), "export type Handler = () => { status: number; body: Record<string, unknown> };");
  await driver.click('[data-testid="file-package.json"]');
  await settle(driver, 100);
  const pkg = await record("tab-package", { app: APP, editor: EDITOR });
  assert.deepEqual(pkg.app.tabs.map((tab) => tab.path), ["src/index.ts", "src/router.ts", "package.json"]);
  assert.equal(pkg.editor.language, "json");
  assert.equal(pkg.app.status.language, "JSON");
  await driver.click('[data-testid="tab-src/index.ts"]');
  // The word highlighter marks the restored cursor's word 250 ms after the
  // move, and the diff editor below shows the same marks; let it finish.
  await settle(driver, 600);
  const restored = await record("tab-index", { app: APP, editor: EDITOR });
  assert.deepEqual(restored.editor.position, renamed.editor.position);

  // 8. Diff editor: the live file against its saved text, then saved.
  // Leave the cursor on the empty last line first. On a word, the word
  // highlighter would carry its marks into the diff editor or drop them
  // depending on whether a 0 ms timer runs between the button's press and
  // release: it does for a person's click and in Strange Quark, but not for
  // Playwright's, which releases at once.
  await driver.press("End", { primary: true });
  await settle(driver, 600);
  await driver.click('[data-testid="toggle-diff"]');
  await waitFor(
    driver,
    `window.__workbench.diff()?.computed && window.__workbench.diff().changes.length > 0 &&
      document.querySelector('[data-testid="status-diff"]')?.textContent.includes("changes")`,
    "diff computed",
  );
  // The diff editors show their scrollbars as they lay out and fade them a
  // second later; wait until they are gone in both engines.
  await settle(driver, 1500);
  const diff = await record("diff", { app: APP, diff: DIFF });
  assert.equal(diff.app.view, "diff");
  assert.equal(diff.diff.original, "saved:/src/index.ts");
  assert.deepEqual(diff.diff.changes, [
    { original: [11, 11], modified: [11, 11] },
    { original: [19, 19], modified: [19, 19] },
    { original: [20, 0], modified: [21, 23] },
  ]);
  await snap("workbench-diff");
  await driver.click('[data-testid="save"]');
  await waitFor(driver, `window.__workbench.diff()?.changes.length === 0`, "diff after save");
  await settle(driver, 200);
  const saved = await record("diff-saved", { app: APP, diff: DIFF });
  assert.equal(saved.app.status.dirty, "All saved");
  assert.equal(saved.app.status.diff, "0 changes (+0 −0)");
  await driver.click('[data-testid="toggle-diff"]');
  await settle(driver, 200);
  const back = await record("editor-back", { app: APP, editor: EDITOR });
  assert.equal(back.app.view, "editor");

  // 9. Terminal: commands, line editing, history, Ctrl+C, and a file the editor just saved.
  await driver.click('[data-testid="terminal"]');
  for (const command of ["help", "ls", "cat src/format.ts", "echo hello workbench"]) {
    await driver.type(command);
    await driver.press("Enter");
  }
  await waitFor(driver, TERMINAL_IDLE, "terminal output");
  await settle(driver, 100);
  const commands = await record("terminal-commands", { terminal: TERMINAL });
  assert.ok(commands.terminal.lines.includes("hello workbench"));
  assert.ok(commands.terminal.lines.includes("export function formatDuration(ms: number): string {"));

  await driver.type("eco hi");
  for (let i = 0; i < 4; i++) await driver.press("ArrowLeft");
  await driver.type("h");
  await driver.press("End");
  await driver.press("Enter");
  await driver.press("ArrowUp");
  await driver.press("ArrowUp");
  await driver.press("ArrowDown");
  await driver.press("Enter");
  await driver.type("nope");
  await driver.press("c", { ctrl: true });
  await driver.type("cat src/index.ts");
  await driver.press("Enter");
  await waitFor(driver, TERMINAL_IDLE, "terminal output");
  await settle(driver);
  const editing = await record("terminal-editing", { app: APP, terminal: TERMINAL });
  const lines = editing.terminal.lines;
  assert.equal(lines.filter((text) => text === "beacon:~$ echo hi").length, 2);
  assert.equal(lines.filter((text) => text === "hi").length, 2);
  assert.ok(lines.includes("beacon:~$ nope^C"));
  assert.ok(lines.includes("console.log(uptimeMs);"));
  assert.equal(lines.at(-1), "beacon:~$ ");
  await snap("workbench-terminal");

  return { checkpoints, screenshots };
}
