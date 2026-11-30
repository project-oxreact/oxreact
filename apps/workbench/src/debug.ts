// SPDX-License-Identifier: MIT
// `window.__workbench`: read-only views of the editor, the diff editor and the
// terminal as plain JSON, for the compatibility script that drives this app
// in Chromium and in Strange Quark.

import type { Terminal } from "@xterm/xterm";
import { monaco } from "./monaco";

export const handles: {
  editor: monaco.editor.IStandaloneCodeEditor | null;
  diffEditor: monaco.editor.IStandaloneDiffEditor | null;
  terminal: Terminal | null;
  diffVersion: number;
  pendingWrites: number;
} = { editor: null, diffEditor: null, terminal: null, diffVersion: 0, pendingWrites: 0 };

function editorState(editor: monaco.editor.ICodeEditor | null) {
  const model = editor?.getModel();
  if (!editor || !model) return null;
  const position = editor.getPosition();
  const selection = editor.getSelection();
  return {
    uri: model.uri.toString(),
    language: model.getLanguageId(),
    value: model.getValue(),
    position: position && { lineNumber: position.lineNumber, column: position.column },
    selection: selection && {
      startLineNumber: selection.startLineNumber,
      startColumn: selection.startColumn,
      endLineNumber: selection.endLineNumber,
      endColumn: selection.endColumn,
    },
    selections: (editor.getSelections() ?? []).length,
    focused: editor.hasTextFocus(),
  };
}

const api = {
  editor: () => editorState(handles.editor),

  /** Viewport coordinates of the middle of a model position's character in the code editor. */
  clientPoint(lineNumber: number, column: number) {
    const editor = handles.editor;
    const node = editor?.getDomNode();
    const visible = editor?.getScrolledVisiblePosition({ lineNumber, column });
    if (!editor || !node || !visible) return null;
    const rect = node.getBoundingClientRect();
    const fontInfo = editor.getOption(monaco.editor.EditorOption.fontInfo);
    return {
      x: Math.round(rect.left + visible.left + fontInfo.typicalHalfwidthCharacterWidth / 2),
      y: Math.round(rect.top + visible.top + visible.height / 2),
    };
  },

  diff() {
    const diffEditor = handles.diffEditor;
    if (!diffEditor) return null;
    const changes = diffEditor.getLineChanges();
    return {
      version: handles.diffVersion,
      computed: changes !== null,
      changes: (changes ?? []).map((change) => ({
        original: [change.originalStartLineNumber, change.originalEndLineNumber],
        modified: [change.modifiedStartLineNumber, change.modifiedEndLineNumber],
      })),
      original: diffEditor.getOriginalEditor().getModel()?.uri.toString() ?? null,
      modified: editorState(diffEditor.getModifiedEditor()),
    };
  },

  terminal() {
    const terminal = handles.terminal;
    if (!terminal) return null;
    const buffer = terminal.buffer.active;
    const lines: string[] = [];
    for (let i = 0; i < buffer.length; i++) lines.push(buffer.getLine(i)?.translateToString(true) ?? "");
    while (lines.length > 0 && lines[lines.length - 1] === "") lines.pop();
    return {
      cols: terminal.cols,
      rows: terminal.rows,
      cursorX: buffer.cursorX,
      cursorY: buffer.baseY + buffer.cursorY,
      pendingWrites: handles.pendingWrites,
      lines,
    };
  },
};

declare global {
  interface Window {
    __workbench?: typeof api;
  }
}

window.__workbench = api;
