// SPDX-License-Identifier: MIT
// A helper that calls itself.
import { useState } from "react";
function fact(n: number): number {
  return n <= 1 ? 1 : n * fact(n - 1);
}
export function App() {
  const [n, setN] = useState(3);
  return <button onClick={() => setN(n + 1)}>{fact(n)}</button>;
}
