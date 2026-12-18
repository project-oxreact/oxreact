// SPDX-License-Identifier: MIT
import { useState } from "react";
let clicks = 0;
export function App() {
  const [count, setCount] = useState(clicks);
  return <button onClick={() => setCount(count + 1)}>{count}</button>;
}
