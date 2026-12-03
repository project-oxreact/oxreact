// SPDX-License-Identifier: MIT

// Related same-origin windows share wrapper backing records. Constructors,
// globals and the engine selected by each document stay local to its realm.
type Tables = Record<string, unknown>;
let tables: Tables = Object.create(null);

export function installRelatedRealms(shared: Tables): void { tables = shared; }

export function shared<T>(name: string, create: () => T): T {
  return (tables[name] ??= create()) as T;
}

export function sharedSymbol(name: string): symbol {
  return shared(name, () => Symbol(name));
}
