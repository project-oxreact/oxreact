// SPDX-License-Identifier: MIT
import { useState } from "react";
export function App() {
  const [on, setOn] = useState(false);
  return <div style={{ color: on ? "red" : "blue" }} onClick={() => setOn(!on)}>x</div>;
}
