<!-- SPDX-License-Identifier: MIT -->
# Workbench

A code workbench, written as an ordinary React 19 + Vite app, that shows
Strange Quark running [Monaco Editor](https://github.com/microsoft/monaco-editor)
and [xterm.js](https://xtermjs.org) natively. It is the open-source evidence
for what the README says about both libraries.

- **Explorer and tabs** over an in-memory TypeScript project (`beacon`:
  `src/index.ts`, `src/router.ts`, `src/routes/health.ts`, `src/format.ts`,
  `tests/router.test.ts`, `package.json`, `tsconfig.json`, `README.md`), one
  Monaco model per file. Switching tabs swaps the editor's model and restores
  the cursor.
- **Monaco** from `monaco-editor`'s tree-shakeable ESM entry with every
  editor feature, bundled by Vite. Its editor worker is a module worker
  (`?worker` import, `worker.format: "es"`); there is no CDN loader.
  The app registers a completion provider and a hover provider with fixed
  answers, so runs are deterministic. Ctrl+Space completes, Ctrl+F finds,
  the context menu (which Monaco renders in a shadow root) offers Change
  All Occurrences, Ctrl+S saves, and **Compare with saved** opens the diff
  editor between the file and its last saved text.
- **xterm.js** with the fit addon, connected to an in-process demo shell
  written in TypeScript (`src/shell.ts`), **not a real PTY**, over the
  in-memory files so the exact same app runs in both Strange Quark and
  Chromium: `help`, `ls [dir]`, `cat <file>` (the editor's live text),
  `echo`, `history`, `clear`, line editing with Left/Right/Home/End,
  history with Up/Down, and Ctrl+C.
- **A status bar** with the cursor position, unsaved files, the diff's
  change count, the terminal's size and the language.

`window.__workbench` exposes the editor, diff and terminal state as JSON
for the compatibility script in `tests/compat/src/scripts/workbench.mjs`,
which `tests/compat/src/library/workbench.mjs` registers as a library app.

## Run it

From the repository root, after `npm install`:

```bash
# A native binary with the app packed in
squark build apps/workbench
./apps/workbench/dist/app-workbench

# The Vite dev server in a native window, with hot reload
squark dev apps/workbench

# The same app in a browser, for comparison
npm run dev --workspace @strange-quark/app-workbench
```

Use `cargo run -p squark-cli --` in place of `squark` in a checkout without
the CLI installed. To compare it with Chromium:

```bash
node tests/compat/src/compare-apps.mjs --apps workbench --report-only
```
