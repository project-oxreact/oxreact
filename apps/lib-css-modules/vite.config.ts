// SPDX-License-Identifier: MIT
import react from "@vitejs/plugin-react-swc";
import { defineConfig } from "vite";

// CSS Modules use Vite's defaults: `*.module.css` files compile to hashed,
// locally scoped class names.
export default defineConfig({
  plugins: [react()],
  esbuild: {
    jsx: "automatic",
  },
});
