// SPDX-License-Identifier: MIT
// An own, non-callable toString makes `${badge}` throw a TypeError.
import { useState } from "react";
export function App() {
  const [n, setN] = useState(0);
  const badge = { toString: "x", n };
  return <button onClick={() => setN(n + 1)}>{`${badge}`}</button>;
}
