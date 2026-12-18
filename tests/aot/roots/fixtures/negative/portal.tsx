// SPDX-License-Identifier: MIT
import { useState } from "react";
import { createPortal } from "react-dom";
export function App() {
  const [on, setOn] = useState(false);
  return <div onClick={() => setOn(!on)}>{on ? "on" : "off"}</div>;
}
