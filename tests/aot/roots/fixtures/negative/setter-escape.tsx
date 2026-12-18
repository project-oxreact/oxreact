// SPDX-License-Identifier: MIT
import { useState } from "react";
export function App() {
  const [count, setCount] = useState(0);
  const handlers = [setCount];
  return <button onClick={() => setCount(count + handlers.length)}>{count}</button>;
}
