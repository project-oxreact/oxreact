// SPDX-License-Identifier: MIT
import { useState } from "react";
export function App() {
  const [n, setN] = useState(0);
  return <div onClick={() => setN(n + 1)}>{n > 1 ? <><b>a</b><i>b</i></> : null}</div>;
}
