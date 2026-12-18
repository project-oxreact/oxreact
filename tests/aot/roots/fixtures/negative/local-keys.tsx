// SPDX-License-Identifier: MIT
import { useState } from "react";
const ITEMS = [{ id: "a" }, { id: "b" }];
export function App() {
  const [min, setMin] = useState(0);
  const visible = ITEMS.filter((item, i) => i >= min);
  return <ul onClick={() => setMin(min + 1)}>{visible.map((item) => <li key={item.id}>{item.id}</li>)}</ul>;
}
