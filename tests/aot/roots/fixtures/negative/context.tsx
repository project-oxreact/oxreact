// SPDX-License-Identifier: MIT
import { createContext, useContext, useState } from "react";
const Theme = createContext("light");
export function App() {
  const theme = useContext(Theme);
  const [on, setOn] = useState(false);
  return <div className={theme} onClick={() => setOn(!on)}>{on ? "on" : "off"}</div>;
}
