// SPDX-License-Identifier: MIT
import { useState } from "react";
export function App() {
  const [on, setOn] = useState(false);
  return <div onClick={() => setOn(!on)}>{on ? <p>on {on ? 1 : 0}</p> : <p>off</p>}</div>;
}
