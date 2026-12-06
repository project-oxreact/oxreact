// SPDX-License-Identifier: MIT

/** Augmented by the app's generated squark-native.d.ts. */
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

interface Binding {
  invoke(module: string, command: string, args?: unknown): Promise<unknown>;
  listen(event: string, callback: (payload: unknown) => void): () => void;
}

function binding(): Binding {
  const key = Symbol.for("strange-quark.native");
  const api = (globalThis as Record<symbol, Binding | undefined>)[key];
  if (!api) throw new Error("Strange Quark native modules are unavailable in this environment");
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
