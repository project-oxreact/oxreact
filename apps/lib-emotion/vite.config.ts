// SPDX-License-Identifier: MIT
import react from "@vitejs/plugin-react-swc";
import { defineConfig } from "vite";

// The css prop needs emotion's JSX runtime.
export default defineConfig({
  plugins: [react({ jsxImportSource: "@emotion/react" })],
  esbuild: {
    jsx: "automatic",
    jsxImportSource: "@emotion/react",
  },
});
