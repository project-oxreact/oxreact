// SPDX-License-Identifier: MIT
import { buildSync } from "esbuild";
import { fileURLToPath } from "node:url";

// Resolve the same relative imports as the published ES module.
export function toClassicScript(source) {
  const { outputFiles } = buildSync({
    stdin: {
      contents: source + "\ninstallTauriFromConfig(globalThis);",
      resolveDir: fileURLToPath(new URL("../dist/", import.meta.url)),
      sourcefile: "index.js",
    },
    bundle: true,
    format: "iife",
    target: "es2024",
    write: false,
    banner: { js: "// SPDX-License-Identifier: MIT" },
  });
  return outputFiles[0].text;
}
