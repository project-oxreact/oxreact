// SPDX-License-Identifier: MIT
// A throw guarded by state: the proof treats state as unknown.
import { useReducer } from "react";
function reducer(state: number, action: { type: "dec" }) {
  if (action.type === "dec" && state === 0) throw new Error("below zero");
  return state - 1;
}
export function App() {
  const [n, dispatch] = useReducer(reducer, 2);
  return <button onClick={() => dispatch({ type: "dec" })}>{n}</button>;
}
