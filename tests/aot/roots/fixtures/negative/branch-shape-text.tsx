// SPDX-License-Identifier: MIT
import { useState } from "react";
export function App() {
  const [on, setOn] = useState(false);
  return <div onClick={() => setOn(!on)}>{on ? <p><b>x</b></p> : <p><b>x{on}</b></p>}</div>;
}
