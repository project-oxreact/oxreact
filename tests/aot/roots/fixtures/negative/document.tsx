// SPDX-License-Identifier: MIT
import { useState } from "react";
export function App() {
  const [count, setCount] = useState(0);
  return <button onClick={() => setCount(document.body.childElementCount)}>{count}</button>;
}
