// SPDX-License-Identifier: MIT
import { useState } from "react";
export function App() {
  const [list, setList] = useState<number[]>([]);
  function add() {
    list.push(1);
    setList(list);
  }
  return <button onClick={add}>{list.length}</button>;
}
