// SPDX-License-Identifier: MIT
import { useState, type FormEvent } from "react";
import { Provider } from "react-redux";
import { NetworkPanel } from "./network";
import {
  added,
  importBroken,
  importSamples,
  removed,
  selectCounts,
  selectFilter,
  selectVisibleTasks,
  setFilter,
  store,
  toggled,
  useAppDispatch,
  useAppSelector,
  useProjectsQuery,
  type Filter,
} from "./store";

const FILTERS: Array<[Filter, string]> = [
  ["all", "All"],
  ["active", "Active"],
  ["done", "Done"],
];

function Tasks() {
  const dispatch = useAppDispatch();
  const visible = useAppSelector(selectVisibleTasks);
  const counts = useAppSelector(selectCounts);
  const filter = useAppSelector(selectFilter);
  const [title, setTitle] = useState("");

  function submit(event: FormEvent) {
    event.preventDefault();
    const text = title.trim();
    if (text === "") return;
    dispatch(added(text));
    setTitle("");
  }

  return (
    <section className="panel">
      <h2 className="panel-title">Tasks</h2>
      <form className="form" onSubmit={submit}>
        <input
          className="input"
          data-testid="new-task"
          placeholder="What needs doing?"
          value={title}
          onChange={(event) => setTitle(event.target.value)}
        />
        <button type="submit" className="btn" data-testid="add-task">
          Add
        </button>
      </form>
      <div className="filters" role="group" aria-label="Filter">
        {FILTERS.map(([value, label]) => (
          <button
            key={value}
            type="button"
            className="chip"
            data-testid={`filter-${value}`}
            aria-pressed={filter === value}
            onClick={() => dispatch(setFilter(value))}
          >
            {label}
          </button>
        ))}
      </div>
      {visible.length === 0 ? (
        <p className="placeholder">No tasks.</p>
      ) : (
        <ul className="list" data-testid="tasks">
          {visible.map((task) => (
            <li key={task.id} className={task.done ? "item done" : "item"} data-testid="task" data-id={task.id}>
              <button
                type="button"
                className="check"
                data-testid="toggle"
                aria-pressed={task.done}
                aria-label={`Done: ${task.title}`}
                onClick={() => dispatch(toggled(task.id))}
              />
              <span className="task-title">{task.title}</span>
              <button type="button" className="link" data-testid="remove" onClick={() => dispatch(removed(task.id))}>
                Remove
              </button>
            </li>
          ))}
        </ul>
      )}
      <div className="summary" data-testid="counts" data-open={counts.open} data-done={counts.done}>
        {counts.open} open · {counts.done} done
      </div>
      <div className="summary" data-testid="recomputations">
        Visible list computed {selectVisibleTasks.recomputations()} times
      </div>
    </section>
  );
}

function Import() {
  const dispatch = useAppDispatch();
  const status = useAppSelector((state) => state.tasks.importStatus);
  const message = useAppSelector((state) => state.tasks.importMessage);
  const log = useAppSelector((state) => state.log);
  return (
    <section className="panel">
      <h2 className="panel-title">Import</h2>
      <div className="status" data-testid="import-status" data-state={status}>
        import: {status}
        {message === "" ? "" : ` · ${message}`}
      </div>
      <div className="actions">
        <button
          type="button"
          className="btn secondary"
          data-testid="import"
          disabled={status === "loading"}
          onClick={() => dispatch(importSamples())}
        >
          Import samples
        </button>
        <button
          type="button"
          className="btn secondary"
          data-testid="import-broken"
          disabled={status === "loading"}
          onClick={() => dispatch(importBroken())}
        >
          Import broken file
        </button>
      </div>
      <ol className="log" data-testid="log">
        {log.map((type, index) => (
          <li key={index} data-testid="log-entry">
            {type}
          </li>
        ))}
      </ol>
    </section>
  );
}

function Projects() {
  const projects = useProjectsQuery();
  const state = projects.isLoading
    ? "loading"
    : projects.isFetching
      ? "fetching"
      : projects.isError
        ? "error"
        : "ready";
  return (
    <section className="panel">
      <h2 className="panel-title">Projects (RTK Query)</h2>
      <div className="status" data-testid="projects-status" data-state={state}>
        projects: {state}
      </div>
      {projects.data === undefined ? (
        <p className="placeholder">Loading projects…</p>
      ) : (
        <ul className="list">
          {projects.data.map((project) => (
            <li key={project.id} className="line" data-testid="project">
              <span>{project.name}</span>
              <span className="tag">{project.open} open</span>
            </li>
          ))}
        </ul>
      )}
    </section>
  );
}

export function App() {
  return (
    <Provider store={store}>
      <main className="app">
        <header className="header">
          <h1 className="title">Redux Toolkit</h1>
          <span className="subtitle">slices, selectors, thunks, RTK Query</span>
        </header>
        <div className="panels">
          <Tasks />
          <div className="stack">
            <Import />
            <Projects />
          </div>
        </div>
        <NetworkPanel />
      </main>
    </Provider>
  );
}
