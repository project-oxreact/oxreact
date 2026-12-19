// SPDX-License-Identifier: MIT
// The handler reads its own `step` before declaring it.
import { useState } from "react";
const step = 10;
export function App() {
  const [n, setN] = useState(0);
  return (
    <button
      onClick={() => {
        setN(n + step);
        const step = 2;
      }}
    >
      {n}
    </button>
  );
}
