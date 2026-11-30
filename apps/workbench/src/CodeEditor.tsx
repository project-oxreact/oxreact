// SPDX-License-Identifier: MIT
import { useEffect, useRef } from "react";
import { handles } from "./debug";
import { EDITOR_OPTIONS, monaco } from "./monaco";
import type { Workspace } from "./workspace";

export interface CursorInfo {
  lineNumber: number;
  column: number;
  selected: number;
}

interface Props {
  workspace: Workspace;
  path: string;
  hidden: boolean;
  onCursor(cursor: CursorInfo): void;
  onSave(): void;
}

/**
 * One code editor for every tab: switching tabs swaps the editor's model and
 * restores the cursor and scroll position the tab had.
 */
export function CodeEditor({ workspace, path, hidden, onCursor, onSave }: Props) {
  const host = useRef<HTMLDivElement>(null);
  const editorRef = useRef<monaco.editor.IStandaloneCodeEditor | null>(null);
  const viewStates = useRef(new Map<string, monaco.editor.ICodeEditorViewState | null>());
  const shownPath = useRef(path);
  const callbacks = useRef({ onCursor, onSave });
  callbacks.current = { onCursor, onSave };

  useEffect(() => {
    const editor = monaco.editor.create(host.current!, {
      ...EDITOR_OPTIONS,
      model: workspace.model(shownPath.current),
    });
    editorRef.current = editor;
    handles.editor = editor;
    const report = () => {
      const selection = editor.getSelection();
      const model = editor.getModel();
      if (!selection || !model) return;
      callbacks.current.onCursor({
        lineNumber: selection.positionLineNumber,
        column: selection.positionColumn,
        selected: model.getValueLengthInRange(selection),
      });
    };
    const cursorListener = editor.onDidChangeCursorSelection(report);
    editor.addCommand(monaco.KeyMod.CtrlCmd | monaco.KeyCode.KeyS, () => callbacks.current.onSave());
    report();
    return () => {
      cursorListener.dispose();
      handles.editor = null;
      editorRef.current = null;
      editor.dispose();
    };
  }, [workspace]);

  useEffect(() => {
    const editor = editorRef.current;
    if (!editor || shownPath.current === path) return;
    viewStates.current.set(shownPath.current, editor.saveViewState());
    shownPath.current = path;
    editor.setModel(workspace.model(path));
    const state = viewStates.current.get(path);
    if (state) editor.restoreViewState(state);
    editor.focus();
  }, [workspace, path]);

  return <div ref={host} className="wb-code-editor" data-testid="code-editor" hidden={hidden} />;
}
