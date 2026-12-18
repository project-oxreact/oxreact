// SPDX-License-Identifier: MIT
import { useEffect, useState } from "react";
export function App() {
  const [count, setCount] = useState(0);
  useEffect(() => { document.title = String(count); });
  return <button onClick={() => setCount((c) => c + 1)}>{count}</button>;
}
