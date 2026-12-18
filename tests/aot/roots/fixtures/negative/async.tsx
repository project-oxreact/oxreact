// SPDX-License-Identifier: MIT
import { useState } from "react";
export function App() {
  const [n, setN] = useState(0);
  return <button onClick={async () => setN(n + 1)}>{n}</button>;
}
