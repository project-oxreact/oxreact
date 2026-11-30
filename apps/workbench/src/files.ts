// SPDX-License-Identifier: MIT
// The in-memory project the workbench opens. Every run starts from the same
// files, so the editor, the diff and the terminal show the same text in every
// engine.

export interface WorkspaceFile {
  path: string;
  language: "typescript" | "json" | "markdown";
  content: string;
}

export const INITIAL_FILES: readonly WorkspaceFile[] = [
  {
    path: "main.ts",
    language: "typescript",
    content: `import { greet } from "./greet";
import config from "./config.json";

interface Workspace {
  name: string;
  files: string[];
}

export function describe(workspace: Workspace): string {
  const count = workspace.files.length;
  return \`\${workspace.name} has \${count} files\`;
}

const workspace: Workspace = { name: config.name, files: ["main.ts", "greet.ts"] };
console.log(greet("Ada"));
console.log(describe(workspace));
`,
  },
  {
    path: "greet.ts",
    language: "typescript",
    content: `export function greet(name: string): string {
  return \`Hello, \${name}!\`;
}

export function farewell(name: string): string {
  return \`Goodbye, \${name}.\`;
}
`,
  },
  {
    path: "config.json",
    language: "json",
    content: `{
  "name": "demo-workspace",
  "version": "1.0.0",
  "private": true,
  "editor": { "tabSize": 2, "wordWrap": false }
}
`,
  },
  {
    path: "README.md",
    language: "markdown",
    content: `# Demo workspace

A small in-memory project for the workbench app.

- \`main.ts\` prints a greeting
- \`greet.ts\` exports \`greet\` and \`farewell\`
- \`config.json\` names the workspace
`,
  },
];
