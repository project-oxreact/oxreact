// SPDX-License-Identifier: MIT
import { useState } from "react";
export function App() {
  const [count, setCount] = useState(0);
  return <button onClick={() => setTimeout(() => setCount((c) => c + 1), 10)}>{count}</button>;
}
