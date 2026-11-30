// SPDX-License-Identifier: MIT
import { useCallback, useState, useSyncExternalStore } from "react";
import { CodeEditor, type CursorInfo } from "./CodeEditor";
import { DiffView, type DiffSummary } from "./DiffView";
import { TerminalPanel } from "./TerminalPanel";
import type { Workspace } from "./workspace";

const LANGUAGE_NAMES: Record<string, string> = {
  typescript: "TypeScript",
  json: "JSON",
  markdown: "Markdown",
};

export function App({ workspace }: { workspace: Workspace }) {
  useSyncExternalStore(workspace.subscribe, workspace.getVersion);
  const [tabs, setTabs] = useState<string[]>(["main.ts", "greet.ts"]);
  const [active, setActive] = useState("main.ts");
  const [view, setView] = useState<"editor" | "diff">("editor");
  const [cursor, setCursor] = useState<CursorInfo>({ lineNumber: 1, column: 1, selected: 0 });
  const [diff, setDiff] = useState<DiffSummary | null>(null);
  const [terminalSize, setTerminalSize] = useState({ cols: 0, rows: 0 });

  const open = useCallback((path: string) => {
    setTabs((current) => (current.includes(path) ? current : [...current, path]));
    setActive(path);
    setView("editor");
  }, []);

  const close = (path: string) => {
    const index = tabs.indexOf(path);
    const next = tabs.filter((tab) => tab !== path);
    if (next.length === 0) return;
    setTabs(next);
    if (path === active) setActive(next[Math.min(index, next.length - 1)]);
  };

  const save = useCallback(() => workspace.save(active), [workspace, active]);
  const onTerminalResize = useCallback((cols: number, rows: number) => setTerminalSize({ cols, rows }), []);
  const dirtyCount = workspace.paths().filter((path) => workspace.isDirty(path)).length;

  return (
    <div className="wb-root" data-testid="workbench" data-active={active} data-view={view}>
      <header className="wb-titlebar">
        <span className="wb-title">Workbench</span>
        <span className="wb-subtitle">demo-workspace</span>
        <div className="wb-actions">
          <button type="button" data-testid="save" onClick={save} disabled={!workspace.isDirty(active)}>
            Save
          </button>
          <button
            type="button"
            data-testid="toggle-diff"
            aria-pressed={view === "diff"}
            onClick={() => {
              setDiff(null);
              setView(view === "diff" ? "editor" : "diff");
            }}
          >
            {view === "diff" ? "Back to editor" : "Compare with saved"}
          </button>
        </div>
      </header>
      <div className="wb-body">
        <aside className="wb-explorer">
          <div className="wb-section-title">Explorer</div>
          <ul>
            {workspace.paths().map((path) => (
              <li key={path}>
                <button
                  type="button"
                  className={path === active ? "wb-file is-active" : "wb-file"}
                  data-testid={`file-${path}`}
                  onClick={() => open(path)}
                >
                  <span className={`wb-icon ${workspace.language(path)}`} />
                  <span className="wb-name">{path}</span>
                  {workspace.isDirty(path) && <span className="wb-dot" aria-label="modified" />}
                </button>
              </li>
            ))}
          </ul>
        </aside>
        <main className="wb-main">
          <div className="wb-tabs" role="tablist">
            {tabs.map((path) => (
              <div
                key={path}
                role="tab"
                aria-selected={path === active}
                className={path === active ? "wb-tab is-active" : "wb-tab"}
                data-testid={`tab-${path}`}
                data-dirty={workspace.isDirty(path)}
                onClick={() => open(path)}
              >
                <span className={`wb-icon ${workspace.language(path)}`} />
                <span className="wb-name">{path}</span>
                <button
                  type="button"
                  className="wb-close"
                  aria-label={`Close ${path}`}
                  onClick={(event) => {
                    event.stopPropagation();
                    close(path);
                  }}
                >
                  {workspace.isDirty(path) ? "●" : "×"}
                </button>
              </div>
            ))}
          </div>
          <div className="wb-editor-area">
            <CodeEditor
              workspace={workspace}
              path={active}
              hidden={view === "diff"}
              onCursor={setCursor}
              onSave={save}
            />
            {view === "diff" && <DiffView workspace={workspace} path={active} onDiff={setDiff} />}
          </div>
          <section className="wb-panel">
            <div className="wb-panel-title">Terminal</div>
            <TerminalPanel workspace={workspace} onResize={onTerminalResize} />
          </section>
        </main>
      </div>
      <footer className="wb-statusbar">
        <span data-testid="status-cursor">
          Ln {cursor.lineNumber}, Col {cursor.column}
          {cursor.selected > 0 ? ` (${cursor.selected} selected)` : ""}
        </span>
        <span data-testid="status-dirty">{dirtyCount === 0 ? "All saved" : `${dirtyCount} unsaved`}</span>
        {view === "diff" && (
          <span data-testid="status-diff">
            {diff ? `${diff.changes} changes (+${diff.added} −${diff.removed})` : "Comparing…"}
          </span>
        )}
        <span className="wb-spacer" />
        <span data-testid="status-terminal">
          Terminal {terminalSize.cols}×{terminalSize.rows}
        </span>
        <span>Spaces: 2</span>
        <span>UTF-8</span>
        <span data-testid="status-language">{LANGUAGE_NAMES[workspace.language(active)]}</span>
      </footer>
    </div>
  );
}
