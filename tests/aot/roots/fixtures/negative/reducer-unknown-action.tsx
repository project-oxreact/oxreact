// SPDX-License-Identifier: MIT
// The default clause throws, and one handler dispatches a type no case
// names: the throw is reachable, so React would unmount the root.
import { useReducer } from "react";
function reducer(state: number, action: { type: string }) {
  switch (action.type) {
    case "inc":
      return state + 1;
    default:
      throw new Error("unknown action");
  }
}
export function App() {
  const [n, dispatch] = useReducer(reducer, 0);
  return (
    <div>
      <button onClick={() => dispatch({ type: "inc" })}>{n}</button>
      <button onClick={() => dispatch({ type: "oops" })}>oops</button>
    </div>
  );
}
