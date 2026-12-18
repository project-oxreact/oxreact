// SPDX-License-Identifier: MIT
// Keyed lists: a filtered, reorderable list over module constants (keys
// proven distinct at build time) and an append-only log with index keys.
import { useState } from "react";

const ITEMS = [
  { id: "a", label: "Alpha", level: 1 },
  { id: "b", label: "Beta", level: 2 },
  { id: "c", label: "Gamma", level: 3 },
  { id: "d", label: "Delta", level: 2 },
  { id: "e", label: "Epsilon", level: 1 },
];

const REVERSED = [
  { id: "e", label: "Epsilon", level: 1 },
  { id: "d", label: "Delta", level: 2 },
  { id: "c", label: "Gamma", level: 3 },
  { id: "b", label: "Beta", level: 2 },
  { id: "a", label: "Alpha", level: 1 },
];

export default function List() {
  const [min, setMin] = useState(1);
  const [desc, setDesc] = useState(false);
  const [log, setLog] = useState<string[]>([]);
  const [selected, setSelected] = useState<string | null>(null);
  const visible = (desc ? REVERSED : ITEMS).filter((item) => item.level >= min);

  return (
    <section className="list">
      <header>
        <button data-testid="raise" onClick={() => setMin((m) => (m >= 3 ? 1 : m + 1))}>
          min {min}
        </button>
        <button data-testid="order" onClick={() => setDesc((d) => !d)}>
          {desc ? "descending" : "ascending"}
        </button>
        <button data-testid="log" onClick={() => setLog((l) => [...l, `min=${min} desc=${desc}`])}>
          log
        </button>
        <button data-testid="clear" onClick={() => setLog([])}>
          clear
        </button>
      </header>
      <ul data-testid="items">
        {(desc ? REVERSED : ITEMS)
          .filter((item) => item.level >= min)
          .map((item) => (
            <li
              key={item.id}
              data-testid={`item-${item.id}`}
              className={selected === item.id ? "item selected" : "item"}
              onClick={() => setSelected(item.id)}
            >
              {item.label}
              {item.level > 1 && <small> level {item.level}</small>}
            </li>
          ))}
      </ul>
      <p data-testid="count">
        {visible.length} of {ITEMS.length} visible
      </p>
      <p data-testid="selection">{selected !== null ? `Selected ${selected}` : "Nothing selected"}</p>
      {desc ? <p className="hint">Newest first</p> : <p className="hint">Oldest first</p>}
      <ol data-testid="log-list">
        {log.map((entry, i) => (
          <li key={i}>
            {i + 1}. {entry}
          </li>
        ))}
      </ol>
      {log.length === 0 && <em>log is empty</em>}
    </section>
  );
}
