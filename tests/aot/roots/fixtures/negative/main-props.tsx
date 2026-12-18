// SPDX-License-Identifier: MIT
import { createRoot } from "react-dom/client";
import { App } from "./ok";
createRoot(document.getElementById("root")!).render(<App start={1} />);
