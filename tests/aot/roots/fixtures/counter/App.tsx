// SPDX-License-Identifier: MIT
// A closed counter root: functional and snapshot updates, a disabled
// control, conditional children, keyed constant list, attribute bindings.
import { useState } from "react";

const STEPS = [1, 5, 10] as const;

export function Counter() {
  const [count, setCount] = useState(0);
  const [step, setStep] = useState<number>(1);
  const [open, setOpen] = useState(false);
  const label = `Count is ${count}`;
  const parity = count % 2 === 0 ? "even" : "odd";

  function bump(delta: number) {
    setCount((c) => c + delta);
  }

  function reset() {
    setCount(0);
    setOpen(false);
  }

  return (
    <main className="counter">
      <h1 aria-label={label}>Counter</h1>
      <output data-testid="count" className={parity}>
        {count}
      </output>
      <div className="controls">
        <button type="button" data-testid="dec" disabled={count <= 0} onClick={() => bump(-step)}>
          -{step}
        </button>
        <button type="button" data-testid="inc" onClick={() => bump(step)}>
          +{step}
        </button>
        <button
          type="button"
          data-testid="twice-snapshot"
          onClick={() => {
            setCount(count + 1);
            setCount(count + 1);
          }}
        >
          snapshot
        </button>
        <button
          type="button"
          data-testid="twice-queue"
          onClick={() => {
            setCount((c) => c + 1);
            setCount((c) => c + 1);
          }}
        >
          queue
        </button>
        <button
          type="button"
          data-testid="mixed"
          onClick={() => {
            setCount(10);
            setCount((c) => c * 2);
          }}
        >
          mixed
        </button>
        <button type="button" data-testid="same" onClick={() => setCount(count)}>
          same
        </button>
        <button type="button" data-testid="reset" onClick={reset}>
          Reset
        </button>
      </div>
      <div className="steps" role="group" aria-label="Step size">
        {STEPS.map((value) => (
          <button
            key={value}
            type="button"
            className={step === value ? "step active" : "step"}
            data-testid={`step-${value}`}
            aria-pressed={step === value}
            onClick={() => setStep(value)}
          >
            {value}
          </button>
        ))}
      </div>
      <button type="button" data-testid="toggle" aria-expanded={open} onClick={() => setOpen((o) => !o)}>
        {open ? "Hide" : "Show"} details
      </button>
      {open ? (
        <p data-testid="details">
          Step {step}, total {count}
        </p>
      ) : null}
      {count > 5 && <p data-testid="big">That is a big number</p>}
      {count === 0 || <span data-testid="nonzero">non-zero</span>}
      <p data-testid="zero">{count && <em>has a count</em>}</p>
      <p data-testid="ratio">{count / 3}</p>
    </main>
  );
}
