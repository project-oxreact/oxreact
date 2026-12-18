// SPDX-License-Identifier: MIT
import { useState } from "react";
export function App() {
  const [text, setText] = useState("");
  return <input value={text} onChange={() => setText("x")} />;
}
