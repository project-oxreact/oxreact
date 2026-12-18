// SPDX-License-Identifier: MIT
import { useRef, useState } from "react";
export function App() {
  const [count, setCount] = useState(0);
  const box = useRef(null);
  return <div ref={box} onClick={() => setCount(count + 1)}>{count}</div>;
}
