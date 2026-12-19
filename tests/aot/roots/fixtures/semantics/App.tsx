// SPDX-License-Identifier: MIT
// Edge semantics of compiled pure functions, checked against React: switch
// clause selection with the default in the middle, fall-through, nested
// switches and conditional breaks; missing arguments and falling off the
// end; lazy initial state with const lines; helpers in updaters and keys;
// and reducer bailouts that depend on object identity.
import { useReducer, useState } from "react";

const NUMBERS = [0, 1, 2, 3, 4, 5, 6, 7];
const SEED = { level: 1, label: "seed" };

function classify(n: number) {
  switch (n % 4) {
    case 0:
      return "zero";
    default:
    case 1: {
      if (n > 4) break;
      return n === 1 ? "one" : "default-or-one";
    }
    case 2:
      switch (n) {
        case 2:
          return "two";
        case 6:
          break;
      }
    // falls through
    case 3:
      return `three-ish ${n}`;
  }
  return `after ${n}`;
}

function maybe(a: number, b?: number) {
  if (b === undefined) return a;
}

function keyOf(n: number) {
  return `n${n}`;
}

function clamp(n: number) {
  return n > 7 ? 0 : n;
}

function levels(state: { level: number; label: string }, action: { type: "up" } | { type: "seed" } | { type: "same" }) {
  switch (action.type) {
    case "up":
      return { level: state.level + 1, label: `level ${state.level + 1}` };
    case "seed":
      return SEED;
    case "same":
      return state;
  }
  return state;
}

export function App() {
  const [n, setN] = useState(() => {
    const start = NUMBERS[3];
    const twice = start * 2;
    return twice - start;
  });
  const [s, dispatch] = useReducer(levels, SEED, (seed: { level: number; label: string }) => seed);
  return (
    <main>
      <p data-testid="value">
        {n}: {classify(n)} / {maybe(n)} / {`${maybe(n, 1)}`}
      </p>
      <button data-testid="next" onClick={() => setN((v) => clamp(v + 1))}>
        next
      </button>
      <button data-testid="jump" onClick={() => setN((v) => clamp(v + 5))}>
        jump
      </button>
      <ul>
        {NUMBERS.filter((x) => x <= n).map((x) => (
          <li key={keyOf(x)}>{classify(x)}</li>
        ))}
      </ul>
      <p data-testid="level">
        {s.label} {s === SEED ? "(seed)" : "(derived)"}
      </p>
      <button data-testid="up" onClick={() => dispatch({ type: "up" })}>
        up
      </button>
      <button data-testid="seed" onClick={() => dispatch({ type: "seed" })}>
        seed
      </button>
      <button data-testid="same" onClick={() => dispatch({ type: "same" })}>
        same
      </button>
    </main>
  );
}
