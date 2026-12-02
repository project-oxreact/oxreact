// SPDX-License-Identifier: MIT
import { useCallback, useMemo, useState, useSyncExternalStore } from "react";
import { CodeEditor, type CursorInfo } from "./CodeEditor";
import { DiffView, type DiffSummary } from "./DiffView";
import { TerminalPanel } from "./TerminalPanel";
import type { Workspace } from "./workspace";

const LANGUAGE_NAMES: Record<string, string> = {
  typescript: "TypeScript",
  json: "JSON",
  markdown: "Markdown",
};

interface ExplorerRow {
  kind: "folder" | "file";
  key: string;
  label: string;
  depth: number;
  path?: string;
}

function buildExplorerRows(paths: string[]): ExplorerRow[] {
  const rows: ExplorerRow[] = [];
  const seenFolders = new Set<string>();
  for (const fullPath of paths) {
    const parts = fullPath.split("/");
    let prefix = "";
    for (let i = 0; i < parts.length - 1; i++) {
      prefix = prefix ? `${prefix}/${parts[i]}` : parts[i];
      if (!seenFolders.has(prefix)) {
        seenFolders.add(prefix);
        rows.push({ kind: "folder", key: `dir:${prefix}`, label: parts[i], depth: i });
      }
    }
    rows.push({
      kind: "file",
      key: `file:${fullPath}`,
      label: parts[parts.length - 1],
      depth: parts.length - 1,
      path: fullPath,
    });
  }
  return rows;
}

function basename(path: string): string {
  const slash = path.lastIndexOf("/");
  return slash >= 0 ? path.slice(slash + 1) : path;
}

export function App({ workspace }: { workspace: Workspace }) {
  useSyncExternalStore(workspace.subscribe, workspace.getVersion);
  const [tabs, setTabs] = useState<string[]>(["src/index.ts", "src/router.ts"]);
  const [active, setActive] = useState("src/index.ts");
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
  const explorerRows = useMemo(() => buildExplorerRows(workspace.paths()), [workspace]);

  return (
    <div className="wb-root" data-testid="workbench" data-active={active} data-view={view}>
      <header className="wb-titlebar">
        <span className="wb-app-icon" aria-hidden="true">
          <svg viewBox="0 0 32 32" width="18" height="18" fill="none">
            <rect width="32" height="32" rx="7" fill="#0e639c" />
            <path d="M12 11.5L7.5 16L12 20.5" stroke="#ffffff" strokeWidth="2.4" strokeLinecap="round" strokeLinejoin="round" />
            <path d="M20 11.5L24.5 16L20 20.5" stroke="#ffffff" strokeWidth="2.4" strokeLinecap="round" strokeLinejoin="round" />
            <path d="M17.5 9.5L14.5 22.5" stroke="#7dd3fc" strokeWidth="2.2" strokeLinecap="round" />
          </svg>
        </span>
        <span className="wb-title">Strange Quark Workbench</span>
        <span className="wb-subtitle">beacon · in-memory</span>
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
          <div className="wb-section-title">Explorer · beacon</div>
          <ul>
            {explorerRows.map((row) =>
              row.kind === "folder" ? (
                <li key={row.key}>
                  <div className="wb-folder" style={{ paddingLeft: `${12 + row.depth * 12}px` }}>
                    <span className="wb-chevron" aria-hidden="true">▾</span>
                    <span className="wb-folder-name">{row.label}</span>
                  </div>
                </li>
              ) : (
                <li key={row.key}>
                  <button
                    type="button"
                    className={row.path === active ? "wb-file is-active" : "wb-file"}
                    style={{ paddingLeft: `${20 + row.depth * 12}px` }}
                    data-testid={`file-${row.path}`}
                    title={row.path}
                    onClick={() => open(row.path!)}
                  >
                    <span className={`wb-icon ${workspace.language(row.path!)}`} />
                    <span className="wb-name">{row.label}</span>
                    {workspace.isDirty(row.path!) && <span className="wb-dot" aria-label="modified" />}
                  </button>
                </li>
              ),
            )}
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
                data-path={path}
                data-dirty={workspace.isDirty(path)}
                title={path}
                onClick={() => open(path)}
              >
                <span className={`wb-icon ${workspace.language(path)}`} />
                <span className="wb-name">{basename(path)}</span>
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
            <div className="wb-panel-title">Terminal · demo shell</div>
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
