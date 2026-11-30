// SPDX-License-Identifier: MIT
import { useEffect, useRef } from "react";
import { handles } from "./debug";
import { EDITOR_OPTIONS, monaco } from "./monaco";
import type { Workspace } from "./workspace";

export interface DiffSummary {
  changes: number;
  added: number;
  removed: number;
}

interface Props {
  workspace: Workspace;
  path: string;
  onDiff(summary: DiffSummary): void;
}

function summarize(changes: readonly monaco.editor.ILineChange[]): DiffSummary {
  let added = 0;
  let removed = 0;
  for (const change of changes) {
    if (change.modifiedEndLineNumber >= change.modifiedStartLineNumber) {
      added += change.modifiedEndLineNumber - change.modifiedStartLineNumber + 1;
    }
    if (change.originalEndLineNumber >= change.originalStartLineNumber) {
      removed += change.originalEndLineNumber - change.originalStartLineNumber + 1;
    }
  }
  return { changes: changes.length, added, removed };
}

/** The file's live text beside the text it was last saved with. */
export function DiffView({ workspace, path, onDiff }: Props) {
  const host = useRef<HTMLDivElement>(null);
  const report = useRef(onDiff);
  report.current = onDiff;

  useEffect(() => {
    const diffEditor = monaco.editor.createDiffEditor(host.current!, {
      ...EDITOR_OPTIONS,
      originalEditable: false,
      renderSideBySide: true,
    });
    diffEditor.setModel({ original: workspace.savedModel(path), modified: workspace.model(path) });
    handles.diffEditor = diffEditor;
    const listener = diffEditor.onDidUpdateDiff(() => {
      handles.diffVersion++;
      report.current(summarize(diffEditor.getLineChanges() ?? []));
    });
    return () => {
      listener.dispose();
      handles.diffEditor = null;
      diffEditor.dispose();
    };
  }, [workspace, path]);

  return <div ref={host} className="wb-diff-editor" data-testid="diff-editor" />;
}
