// SPDX-License-Identifier: MIT
// A clause reads a const declared in an earlier clause of the same switch:
// one scope, so `delta` is in its dead zone when "dec" is selected
// directly, and never the module constant.
import { useReducer } from "react";
const delta = 100;
function reducer(state: number, action: { type: "inc" | "dec" }) {
  switch (action.type) {
    case "inc":
      const delta = 1;
      return state + delta;
    case "dec":
      return state - delta;
  }
  return state;
}
export function App() {
  const [n, dispatch] = useReducer(reducer, 0);
  return (
    <div>
      <button onClick={() => dispatch({ type: "inc" })}>{n}</button>
      <button onClick={() => dispatch({ type: "dec" })}>dec</button>
    </div>
  );
}
