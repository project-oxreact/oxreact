// SPDX-License-Identifier: MIT
// Monaco set up the way an application bundles it: the tree-shakeable editor
// entry with every editor feature, the editor worker as a module worker, the
// TypeScript and Markdown definitions (loaded on first use), a small JSON
// tokenizer, and deterministic completion and hover providers.

import * as monaco from "monaco-editor/editor";
import "monaco-editor/features/register.all";
import "monaco-editor/languages/definitions/markdown/register";
import "monaco-editor/languages/definitions/typescript/register";
import EditorWorker from "monaco-editor/editor/editor.worker?worker";

(globalThis as { MonacoEnvironment?: monaco.Environment }).MonacoEnvironment = {
  getWorker: () => new EditorWorker(),
};

monaco.languages.register({ id: "json", extensions: [".json"], aliases: ["JSON", "json"] });
monaco.languages.setLanguageConfiguration("json", {
  brackets: [
    ["{", "}"],
    ["[", "]"],
  ],
  autoClosingPairs: [
    { open: "{", close: "}" },
    { open: "[", close: "]" },
    { open: '"', close: '"', notIn: ["string"] },
  ],
});
monaco.languages.setMonarchTokensProvider("json", {
  tokenPostfix: ".json",
  tokenizer: {
    root: [
      [/"(?:[^"\\]|\\.)*"(?=\s*:)/, "type"],
      [/"(?:[^"\\]|\\.)*"/, "string"],
      [/-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?/, "number"],
      [/\b(?:true|false|null)\b/, "keyword"],
      [/[{}[\],:]/, "delimiter"],
      [/\s+/, "white"],
    ],
  },
});

interface Completion {
  label: string;
  kind: monaco.languages.CompletionItemKind;
  detail: string;
  documentation: string;
  insertText: string;
  snippet: boolean;
}

/** The completions the provider offers, in this order, in every TypeScript file. */
export const COMPLETIONS: readonly Completion[] = [
  {
    label: "createRouter",
    kind: monaco.languages.CompletionItemKind.Function,
    detail: "(): Router",
    documentation: "Creates an in-memory HTTP route table.",
    insertText: "createRouter()",
    snippet: false,
  },
  {
    label: "healthCheck",
    kind: monaco.languages.CompletionItemKind.Function,
    detail: "(service: string): HealthResponse",
    documentation: "Builds the /health readiness payload for a service.",
    insertText: "healthCheck(${1:service})",
    snippet: true,
  },
  {
    label: "formatDuration",
    kind: monaco.languages.CompletionItemKind.Function,
    detail: "(ms: number): string",
    documentation: "Formats a duration in milliseconds or seconds.",
    insertText: "formatDuration(${1:ms})",
    snippet: true,
  },
  {
    label: "describeService",
    kind: monaco.languages.CompletionItemKind.Function,
    detail: "(config: ServiceConfig): string",
    documentation: "Formats the startup summary line for a service.",
    insertText: "describeService(${1:config})",
    snippet: true,
  },
  {
    label: "log",
    kind: monaco.languages.CompletionItemKind.Snippet,
    detail: "console.log(…)",
    documentation: "Logs a value to the console.",
    insertText: "console.log($1);",
    snippet: true,
  },
];

monaco.languages.registerCompletionItemProvider("typescript", {
  provideCompletionItems(model, position) {
    const word = model.getWordUntilPosition(position);
    const range = new monaco.Range(position.lineNumber, word.startColumn, position.lineNumber, word.endColumn);
    return {
      suggestions: COMPLETIONS.map((item, index) => ({
        label: item.label,
        kind: item.kind,
        detail: item.detail,
        documentation: item.documentation,
        insertText: item.insertText,
        insertTextRules: item.snippet ? monaco.languages.CompletionItemInsertTextRule.InsertAsSnippet : undefined,
        sortText: String(index).padStart(2, "0"),
        range,
      })),
    };
  },
});

/** What the hover provider shows for each identifier it knows. */
export const HOVERS: Readonly<Record<string, { signature: string; doc: string }>> = {
  createRouter: {
    signature: "function createRouter(): Router",
    doc: "Creates an in-memory HTTP route table.",
  },
  healthCheck: {
    signature: "function healthCheck(service: string): HealthResponse",
    doc: "Builds the `/health` readiness payload for **service**.",
  },
  formatDuration: {
    signature: "function formatDuration(ms: number): string",
    doc: "Formats a duration in milliseconds or seconds.",
  },
  describeService: {
    signature: "function describeService(config: ServiceConfig): string",
    doc: "Formats the startup summary line for **config**.",
  },
  ServiceConfig: {
    signature: "interface ServiceConfig",
    doc: "Runtime configuration for the beacon service.",
  },
};

monaco.languages.registerHoverProvider("typescript", {
  provideHover(model, position) {
    const word = model.getWordAtPosition(position);
    const entry = word ? HOVERS[word.word] : undefined;
    if (!word || !entry) return null;
    return {
      range: new monaco.Range(position.lineNumber, word.startColumn, position.lineNumber, word.endColumn),
      contents: [{ value: "```typescript\n" + entry.signature + "\n```" }, { value: entry.doc }],
    };
  },
});

/** Options every code editor in the workbench shares. */
export const EDITOR_OPTIONS = {
  theme: "vs-dark",
  fontFamily: "monospace",
  fontSize: 13,
  lineHeight: 19,
  cursorBlinking: "solid",
  automaticLayout: true,
  quickSuggestions: false,
  wordBasedSuggestions: "off",
  scrollBeyondLastLine: false,
} satisfies monaco.editor.IStandaloneEditorConstructionOptions;

/**
 * Resolves once the TypeScript and Markdown tokenizers have loaded, so the
 * first frame already shows highlighted code.
 */
export function loadLanguages(): Promise<unknown> {
  return Promise.all(["typescript", "markdown", "json"].map((id) => monaco.editor.colorize("", id, {})));
}

export { monaco };
