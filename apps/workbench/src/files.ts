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
    path: "src/index.ts",
    language: "typescript",
    content: `import { createRouter } from "./router";
import { healthCheck } from "./routes/health";
import { formatDuration } from "./format";

export interface ServiceConfig {
  name: string;
  port: number;
  region: string;
}

export function describeService(config: ServiceConfig): string {
  return \`\${config.name} listening on :\${config.port} (\${config.region})\`;
}

const config: ServiceConfig = { name: "beacon", port: 8080, region: "eu-west-1" };
const router = createRouter();
router.get("/health", () => healthCheck(config.name));

console.log(describeService(config));
console.log("ready in", formatDuration(42));
`,
  },
  {
    path: "src/router.ts",
    language: "typescript",
    content: `export type Handler = () => { status: number; body: Record<string, unknown> };

export interface Router {
  get(path: string, handler: Handler): void;
  match(path: string): Handler | undefined;
  routes(): string[];
}

export function createRouter(): Router {
  const table = new Map<string, Handler>();
  return {
    get(path, handler) {
      table.set(path, handler);
    },
    match(path) {
      return table.get(path);
    },
    routes() {
      return [...table.keys()];
    },
  };
}
`,
  },
  {
    path: "src/routes/health.ts",
    language: "typescript",
    content: `export interface HealthResponse {
  status: number;
  body: {
    ok: boolean;
    service: string;
    checks: string[];
  };
}

export function healthCheck(service: string): HealthResponse {
  return {
    status: 200,
    body: {
      ok: true,
      service,
      checks: ["router", "storage", "metrics"],
    },
  };
}
`,
  },
  {
    path: "src/format.ts",
    language: "typescript",
    content: `export function formatDuration(ms: number): string {
  if (ms < 1000) return \`\${ms}ms\`;
  return \`\${(ms / 1000).toFixed(2)}s\`;
}

export function formatLog(level: "info" | "warn", message: string): string {
  return \`[\${level.toUpperCase()}] \${message}\`;
}
`,
  },
  {
    path: "tests/router.test.ts",
    language: "typescript",
    content: `import { createRouter } from "../src/router";
import { healthCheck } from "../src/routes/health";

const router = createRouter();
router.get("/health", () => healthCheck("beacon"));

const handler = router.match("/health");
if (!handler) throw new Error("expected /health route");

const response = handler();
if (response.status !== 200) throw new Error("expected HTTP 200");
`,
  },
  {
    path: "package.json",
    language: "json",
    content: `{
  "name": "beacon",
  "version": "1.2.0",
  "private": true,
  "type": "module",
  "scripts": {
    "dev": "tsx watch src/index.ts",
    "test": "node --test tests/*.test.ts"
  }
}
`,
  },
  {
    path: "tsconfig.json",
    language: "json",
    content: `{
  "compilerOptions": {
    "target": "ES2023",
    "module": "ESNext",
    "moduleResolution": "Bundler",
    "strict": true,
    "noEmit": true
  },
  "include": ["src", "tests"]
}
`,
  },
  {
    path: "README.md",
    language: "markdown",
    content: `# beacon

A small in-memory TypeScript service opened by Strange Quark Workbench.

## Layout

- \`src/index.ts\` boots the service and registers routes
- \`src/router.ts\` maps paths to handlers
- \`src/routes/health.ts\` returns the \`/health\` payload
- \`src/format.ts\` formats durations and log lines
- \`tests/router.test.ts\` checks route dispatch

> Files live in memory and the terminal runs an in-process demo shell (not a PTY).
`,
  },
];
