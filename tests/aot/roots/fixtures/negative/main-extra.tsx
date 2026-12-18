// SPDX-License-Identifier: MIT
import { createRoot } from "react-dom/client";
import { App } from "./ok";
window.addEventListener("resize", () => {});
createRoot(document.getElementById("root")!).render(<App />);
