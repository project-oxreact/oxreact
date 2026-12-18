// SPDX-License-Identifier: MIT
import { useState } from "react";
export function App() {
  const [count, setCount] = useState(0);
  return <button onClick={() => setCount(count + 1)}>{count == 0 ? "zero" : "some"}</button>;
}
