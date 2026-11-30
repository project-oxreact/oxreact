// SPDX-License-Identifier: MIT
import react from "@vitejs/plugin-react-swc";
import { defineConfig } from "vite";

export default defineConfig({
  plugins: [react()],
  esbuild: {
    jsx: "automatic",
  },
  // Monaco's editor worker is an ES module, so it runs as a module worker.
  worker: {
    format: "es",
  },
  // Monaco with every editor feature is a 4.7 MB chunk by design.
  build: {
    chunkSizeWarningLimit: 6000,
  },
});
