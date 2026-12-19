// SPDX-License-Identifier: MIT
// dispatch used as a value and called during render.
import { useReducer } from "react";
function reducer(s: number) {
  return s + 1;
}
export function App() {
  const [n, dispatch] = useReducer(reducer, 0);
  const send = dispatch;
  const twice = dispatch(null);
  return <button onClick={() => dispatch(null)}>{n}</button>;
}
