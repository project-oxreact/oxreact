// SPDX-License-Identifier: MIT
// useReducer: a release checklist whose state is one object that a module
// reducer replaces. The reducer switches on `action.type` with grouped and
// fall-through clauses, a conditional `break`, an early return of the same
// state (React bails out) and a default that throws. The compiler must
// prove that throw unreachable for every action the component dispatches.
import { useReducer, useState } from "react";

type Filter = "all" | "open" | "done";
type State = { done: string[]; filter: Filter; history: string[][]; note: string };
type Action =
  | { type: "toggle"; id: string }
  | { type: "filter"; filter: Filter }
  | { type: "complete-all" }
  | { type: "finish" }
  | { type: "undo" }
  | { type: "reset" };

const TASKS = [
  { id: "build", label: "Build artifacts" },
  { id: "sign", label: "Sign binaries" },
  { id: "notes", label: "Write release notes" },
  { id: "tag", label: "Tag the release" },
  { id: "announce", label: "Announce it" },
];

const FILTERS: Filter[] = ["all", "open", "done"];

const INITIAL: State = { done: [], filter: "all", history: [], note: "Nothing done yet" };

function has(list: string[], id: string) {
  return list.filter((x) => x === id).length > 0;
}

function matches(filter: Filter, isDone: boolean) {
  if (filter === "open") return !isDone;
  if (filter === "done") return isDone;
  return true;
}

function percent(count: number) {
  if (count === 0) {
    return "none";
  }
  return `${(count * 100) / TASKS.length}%`;
}

function init(seed: State): State {
  return { ...seed, note: `${TASKS.length} tasks to go` };
}

function reducer(state: State, action: Action): State {
  switch (action.type) {
    case "toggle": {
      const done = has(state.done, action.id)
        ? state.done.filter((id) => id !== action.id)
        : [...state.done, action.id];
      return { ...state, done, history: [...state.history, state.done], note: `Toggled ${action.id}` };
    }
    case "filter":
      if (action.filter === state.filter) {
        return state;
      }
      return { ...state, filter: action.filter };
    case "complete-all":
    case "finish": {
      if (state.done.length === TASKS.length) break;
      return {
        ...state,
        done: TASKS.map((t) => t.id),
        history: [...state.history, state.done],
        note: action.type === "finish" ? "Finished" : "Completed all",
      };
    }
    case "undo": {
      const n = state.history.length;
      if (n === 0) return state;
      return {
        ...state,
        done: state.history[n - 1],
        history: state.history.filter((_, i) => i < n - 1),
        note: "Undone",
      };
    }
    case "reset":
      return INITIAL;
    default:
      throw new Error(`Unknown action ${(action as { type: string }).type}`);
  }
  return { ...state, note: "Already complete" };
}

export function Checklist() {
  const [state, dispatch] = useReducer(reducer, INITIAL, init);
  const [expanded, setExpanded] = useState(() => {
    const first = TASKS[0];
    return first.id;
  });
  const count = state.done.length;
  const visible = TASKS.filter((t) => matches(state.filter, has(state.done, t.id)));

  return (
    <main className="checklist">
      <header>
        <h1>Release checklist</h1>
        <output data-testid="progress">
          {count} of {TASKS.length} done ({percent(count)})
        </output>
      </header>
      <nav>
        {FILTERS.map((f) => (
          <button
            key={f}
            data-testid={`filter-${f}`}
            className={state.filter === f ? "tab active" : "tab"}
            aria-pressed={state.filter === f}
            onClick={() => dispatch({ type: "filter", filter: f })}
          >
            {f}
          </button>
        ))}
      </nav>
      <ul data-testid="tasks">
        {TASKS.filter((t) => matches(state.filter, has(state.done, t.id))).map((t) => (
          <li
            key={t.id}
            data-testid={`task-${t.id}`}
            className={has(state.done, t.id) ? "task done" : "task"}
            onClick={() => setExpanded(t.id)}
          >
            <button
              data-testid={`toggle-${t.id}`}
              aria-pressed={has(state.done, t.id)}
              onClick={() => dispatch({ type: "toggle", id: t.id })}
            >
              {has(state.done, t.id) ? "Reopen" : "Done"}
            </button>
            <span>{t.label}</span>
            {expanded === t.id && <small> (selected)</small>}
          </li>
        ))}
      </ul>
      {visible.length === 0 && <p className="empty">No tasks here</p>}
      <footer>
        <button data-testid="complete-all" onClick={() => dispatch({ type: "complete-all" })}>
          Complete all
        </button>
        <button data-testid="finish" disabled={count === TASKS.length} onClick={() => dispatch({ type: "finish" })}>
          Finish
        </button>
        <button
          data-testid="toggle-last-two"
          onClick={() => {
            dispatch({ type: "toggle", id: "tag" });
            dispatch({ type: "toggle", id: "announce" });
          }}
        >
          Toggle last two
        </button>
        <button data-testid="undo" disabled={state.history.length === 0} onClick={() => dispatch({ type: "undo" })}>
          Undo
        </button>
        <button data-testid="reset" onClick={() => dispatch({ type: "reset" })}>
          Reset
        </button>
      </footer>
      <p data-testid="note">{state.note}</p>
    </main>
  );
}
