// SPDX-License-Identifier: MIT
import { useState } from "react";
export function App() {
  const [x, setX] = useState(0);
  return <button onClick={(event) => setX(event.clientX)}>{x}</button>;
}
