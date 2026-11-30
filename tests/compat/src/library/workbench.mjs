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
};
