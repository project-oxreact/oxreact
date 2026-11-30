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
    label: "greet",
    kind: monaco.languages.CompletionItemKind.Function,
    detail: "(name: string): string",
    documentation: "Returns a greeting for name.",
    insertText: "greet(${1:name})",
    snippet: true,
  },
  {
    label: "farewell",
    kind: monaco.languages.CompletionItemKind.Function,
    detail: "(name: string): string",
    documentation: "Returns a farewell for name.",
    insertText: "farewell(${1:name})",
    snippet: true,
  },
  {
    label: "describe",
    kind: monaco.languages.CompletionItemKind.Function,
    detail: "(workspace: Workspace): string",
    documentation: "Summarises a workspace in one line.",
    insertText: "describe(${1:workspace})",
    snippet: true,
  },
  {
    label: "workspace",
    kind: monaco.languages.CompletionItemKind.Variable,
    detail: "const workspace: Workspace",
    documentation: "The workspace main.ts describes.",
    insertText: "workspace",
    snippet: false,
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
  greet: { signature: "function greet(name: string): string", doc: "Returns a greeting for **name**." },
  farewell: { signature: "function farewell(name: string): string", doc: "Returns a farewell for **name**." },
  describe: { signature: "function describe(workspace: Workspace): string", doc: "Summarises a workspace in one line." },
  Workspace: { signature: "interface Workspace", doc: "A named set of files." },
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
