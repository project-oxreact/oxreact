// SPDX-License-Identifier: MIT
// A reducer declared in the component is a new function every render.
import { useReducer } from "react";
export function App() {
  function reducer(s: number) {
    return s + 1;
  }
  const [n, dispatch] = useReducer(reducer, 0);
  return <button onClick={() => dispatch(null)}>{n}</button>;
}
