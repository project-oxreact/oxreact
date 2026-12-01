// SPDX-License-Identifier: MIT
import "katex/dist/katex.min.css";
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import "./styles.css";

const root = document.getElementById("root");
if (!root) {
  throw new Error("Missing #root mount node");
}
createRoot(root).render(
  <StrictMode>
    <App />
  </StrictMode>,
);
