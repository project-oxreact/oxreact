// SPDX-License-Identifier: MIT
import { useState } from "react";
export function App() {
  const [items, setItems] = useState([{ id: 1, label: "one" }]);
  return (
    <ul onClick={() => setItems((list) => [...list, { id: list.length, label: "more" }])}>
      {items.map((item) => <li key={item.id}>{item.label}</li>)}
    </ul>
  );
}
