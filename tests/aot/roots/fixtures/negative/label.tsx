// SPDX-License-Identifier: MIT
// A click on the label text also clicks the button: the DOM's label
// activation behavior, which the compiled runtime does not model.
import { useState } from "react";

export function App() {
  const [count, setCount] = useState(0);
  return (
    <label>
      Count {count}
      <button type="button" onClick={() => setCount((c) => c + 1)}>
        add
      </button>
    </label>
  );
}
