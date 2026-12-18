// SPDX-License-Identifier: MIT
import { useState } from "react";
const ITEMS = [{ id: "a" }, { id: "a" }];
export function App() {
  const [on, setOn] = useState(false);
  return <ul onClick={() => setOn(!on)}>{ITEMS.map((item) => <li key={item.id}>{item.id}</li>)}</ul>;
}
