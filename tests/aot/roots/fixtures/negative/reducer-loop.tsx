// SPDX-License-Identifier: MIT
// Loops are not lowered.
import { useReducer } from "react";
function reducer(state: number, action: { times: number }) {
  for (const _ of [1, 2, 3]) {
    if (action.times < 0) return state;
  }
  return state + action.times;
}
export function App() {
  const [n, dispatch] = useReducer(reducer, 0);
  return <button onClick={() => dispatch({ times: 2 })}>{n}</button>;
}
