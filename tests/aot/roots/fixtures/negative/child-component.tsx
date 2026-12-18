// SPDX-License-Identifier: MIT
import { useState } from "react";
function Badge() {
  return <span>badge</span>;
}
export function App() {
  const [on, setOn] = useState(false);
  return <div onClick={() => setOn(!on)}>{on && <Badge />}</div>;
}
