// SPDX-License-Identifier: MIT
// An inline reducer that reads component state: React calls the reducer of
// the rendering pass, whose closure changes with every render.
import { useReducer, useState } from "react";
export function App() {
  const [step, setStep] = useState(1);
  const [n, dispatch] = useReducer((s: number) => s + step, 0);
  return (
    <div>
      <button onClick={() => setStep(step + 1)}>step {step}</button>
      <button onClick={() => dispatch(undefined)}>{n}</button>
    </div>
  );
}
