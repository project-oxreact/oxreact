// SPDX-License-Identifier: MIT
// apps/workbench: Monaco Editor and xterm.js in one small code workbench.

import { runWorkbenchScript } from "../scripts/workbench.mjs";

export default {
  name: "workbench",
  dir: "apps/workbench",
  libraries: ["monaco-editor", "@xterm/xterm"],
  script: runWorkbenchScript,
  width: 1280,
  height: 800,
  timeoutMs: 60_000,
  // Every DOM checkpoint matches Chromium; glyph pixels do not yet. Inline
  // text items are not rounded to 1/64 px as Chromium's are, so token spans
  // in a code line drift, and xterm measures its cells from a DOM span
  // because there is no OffscreenCanvas (7.8125 px against Chromium's 7.8).
  screenshotsReportOnly:
    "Glyph positions differ: inline text widths are not rounded to 1/64 px, and xterm sizes cells without OffscreenCanvas.",
};
