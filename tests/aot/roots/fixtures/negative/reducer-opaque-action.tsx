// SPDX-License-Identifier: MIT
// The action's type comes from a list item, so no case can be proven to
// match it, and the default throws.
import { useReducer } from "react";
const KINDS = ["inc", "dec"];
function reducer(state: number, action: { type: string }) {
  switch (action.type) {
    case "inc":
      return state + 1;
    case "dec":
      return state - 1;
    default:
      throw new Error("unknown action");
  }
}
export function App() {
  const [n, dispatch] = useReducer(reducer, 0);
  return (
    <div>
      {KINDS.map((k) => (
        <button key={k} onClick={() => dispatch({ type: k })}>
          {k} {n}
        </button>
      ))}
    </div>
  );
}
