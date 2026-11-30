// SPDX-License-Identifier: MIT
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./App";
import "./debug";
import { INITIAL_FILES } from "./files";
import { loadLanguages } from "./monaco";
import "./styles.css";
import { Workspace } from "./workspace";

const root = document.getElementById("root");
if (!root) {
  throw new Error("Missing #root mount node");
}
const workspace = new Workspace(INITIAL_FILES);
loadLanguages().then(() => {
  createRoot(root).render(
    <StrictMode>
      <App workspace={workspace} />
    </StrictMode>,
  );
});
