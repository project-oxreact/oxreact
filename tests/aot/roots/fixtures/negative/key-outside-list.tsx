// SPDX-License-Identifier: MIT
import { useState } from "react";
export function App() {
  const [n, setN] = useState(0);
  return <div onClick={() => setN(n + 1)}><p key={n}>{n}</p></div>;
}
