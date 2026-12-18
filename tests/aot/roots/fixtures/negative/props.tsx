// SPDX-License-Identifier: MIT
import { useState } from "react";
export function App({ start }: { start: number }) {
  const [count, setCount] = useState(start);
  return <button onClick={() => setCount(count + 1)}>{count}</button>;
}
