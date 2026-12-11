// SPDX-License-Identifier: MIT

/** Augmented by the app's generated oxreact-native.d.ts. */
export interface NativeCommands {}
export interface NativeEvents {}
export interface NativeErrors {}

type ModuleName = keyof NativeCommands & string;
type CommandName<M extends ModuleName> = keyof NativeCommands[M] & string;
type Arguments<S> = S extends { args: infer A extends unknown[] } ? A : never;
type Result<S> = S extends { result: infer R } ? R : never;

type NativeCall = {
  [M in ModuleName]: {
    [C in CommandName<M>]: [module: M, command: C, ...args: Arguments<NativeCommands[M][C]>]
  }[CommandName<M>]
}[ModuleName];

export interface CrashReport {
  version: 1;
  id: string;
  kind: "panic" | "v8-oom" | "v8-fatal" | "signal" | "exception";
  time: number;
  app: { name: string; identifier: string; version: string | null };
  runtime: { version: string; os: string; arch: string; build_id: string | null };
  process: { pid: number; uptime_ms: number; run_started_at?: number };
  thread: { name: string | null; kind: string };
  message: string;
  location: string | null;
  backtrace: string;
  stack_pending?: boolean;
  window: { id: string; url: string } | null;
  recovered: boolean;
  extra: Record<string, string>;
  minidump: string | null;
}

interface CrashReporter {
  pending(): Promise<CrashReport[]>;
  acknowledge(id: string | string[]): Promise<void>;
  directory(): Promise<string | null>;
  setExtra(key: string, value: string | null): Promise<void>;
}

export const crashReporter: CrashReporter = {
  pending: () => binding().crashReporter.pending(),
  acknowledge: id => binding().crashReporter.acknowledge(id),
  directory: () => binding().crashReporter.directory(),
  setExtra: (key, value) => binding().crashReporter.setExtra(key, value),
};

interface Binding {
  crashReporter: CrashReporter;
  invoke(module: string, command: string, args?: unknown): Promise<unknown>;
  listen(event: string, callback: (payload: unknown) => void): () => void;
}

function binding(): Binding {
  const key = Symbol.for("oxreact.native");
  const api = (globalThis as Record<symbol, Binding | undefined>)[key];
  if (!api) throw new Error("Oxreact native modules are unavailable in this environment");
  return api;
}

export function invoke<M extends ModuleName, C extends CommandName<M>>(
  ...call: [module: M, command: C, ...args: unknown[]] & NativeCall
): Promise<Result<NativeCommands[M][C]>>;
export async function invoke(module: string, command: string, args?: unknown): Promise<unknown> {
  return binding().invoke(module, command, args);
}

export function listen<E extends keyof NativeEvents & string>(
  event: E, callback: (payload: NativeEvents[E]) => void,
): () => void {
  return binding().listen(event, payload => callback(payload as NativeEvents[E]));
}
