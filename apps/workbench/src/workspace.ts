// SPDX-License-Identifier: MIT
// The open project: one Monaco model per file holding its live text, and one
// read-only model per file holding the text last saved, which the diff
// editor compares against.

import type { WorkspaceFile } from "./files";
import { monaco } from "./monaco";

interface Entry {
  language: string;
  model: monaco.editor.ITextModel;
  saved: monaco.editor.ITextModel;
}

export class Workspace {
  readonly #entries = new Map<string, Entry>();
  readonly #listeners = new Set<() => void>();
  #version = 0;

  constructor(files: readonly WorkspaceFile[]) {
    for (const file of files) {
      const model = monaco.editor.createModel(file.content, file.language, monaco.Uri.file(`/workspace/${file.path}`));
      const saved = monaco.editor.createModel(file.content, file.language, monaco.Uri.from({ scheme: "saved", path: `/${file.path}` }));
      model.onDidChangeContent(() => this.#emit());
      this.#entries.set(file.path, { language: file.language, model, saved });
    }
  }

  paths(): string[] {
    return [...this.#entries.keys()];
  }

  has(path: string): boolean {
    return this.#entries.has(path);
  }

  model(path: string): monaco.editor.ITextModel {
    return this.#entry(path).model;
  }

  savedModel(path: string): monaco.editor.ITextModel {
    return this.#entry(path).saved;
  }

  language(path: string): string {
    return this.#entry(path).language;
  }

  read(path: string): string | undefined {
    return this.#entries.get(path)?.model.getValue();
  }

  isDirty(path: string): boolean {
    const entry = this.#entry(path);
    return entry.model.getValue() !== entry.saved.getValue();
  }

  save(path: string): void {
    const entry = this.#entry(path);
    entry.saved.setValue(entry.model.getValue());
    this.#emit();
  }

  /** For useSyncExternalStore: bumps on every edit and save. */
  subscribe = (listener: () => void): (() => void) => {
    this.#listeners.add(listener);
    return () => this.#listeners.delete(listener);
  };

  getVersion = (): number => this.#version;

  #entry(path: string): Entry {
    const entry = this.#entries.get(path);
    if (!entry) throw new Error(`no file ${path}`);
    return entry;
  }

  #emit(): void {
    this.#version++;
    for (const listener of this.#listeners) listener();
  }
}
