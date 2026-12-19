// SPDX-License-Identifier: MIT
// `label` in the first line is the component's own `label`, still in its
// temporal dead zone (a ReferenceError), not the module constant.
import { useState } from "react";
const label = "module";
export function App() {
  const [n, setN] = useState(0);
  const text = label + n;
  const label = "local";
  return <button onClick={() => setN(n + 1)}>{text}</button>;
}
