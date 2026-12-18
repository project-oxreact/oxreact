// SPDX-License-Identifier: MIT
import { useState } from "react";
import { motion } from "framer-motion";
export function App() {
  const [on, setOn] = useState(false);
  return <div onClick={() => setOn(!on)}>{on ? "on" : "off"}</div>;
}
