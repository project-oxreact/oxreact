// SPDX-License-Identifier: MIT
// A reducer that mutates the state object: React may call a reducer more
// than once (StrictMode) and keeps the previous state for bailouts.
import { useReducer } from "react";
const START = { count: 0 };
function reducer(state: { count: number }) {
  state.count += 1;
  return state;
}
export function App() {
  const [s, dispatch] = useReducer(reducer, START);
  return <button onClick={() => dispatch(null)}>{s.count}</button>;
}
