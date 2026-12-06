// SPDX-License-Identifier: MIT

type Options = { icon?: string | null; tooltip?: string; menu?: unknown };
type Listener = (event: string) => void;
type Click = (item: Record<string, unknown>) => void;
type Callbacks = Map<string, [Click, Record<string, unknown>]>;
type PrepareMenu = (items: unknown, clicks: Callbacks) => unknown[];
type Command = (command: Record<string, unknown>) => Promise<unknown>;

function subscribe(listeners: Set<Listener>, callback: Listener) {
  if (typeof callback !== "function") throw new TypeError("Expected a tray listener");
  const listener: Listener = value => callback(value);
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

function options(input: Options, callbacks: Callbacks, menu: PrepareMenu) {
  return {
    ...(input.icon !== undefined && { icon: input.icon === null ? "" : String(input.icon) }),
    ...(input.tooltip !== undefined && { tooltip: String(input.tooltip) }),
    ...(input.menu !== undefined && { menu: input.menu === null ? [] : menu(input.menu, callbacks) }),
  };
}

export function installTray(available: () => boolean, request: Command, menu: PrepareMenu, report: (error: unknown) => void) {
  type State = { clicks: Set<Listener>; commands: Set<Listener>; menus: Map<number, Callbacks> };
  const items = new Map<string, State>();
  // Keep previously obtained native API and item handles valid across panel restarts.
  const prototype = Object.create(Object.prototype);
  const tray = Object.freeze({
    async create(input: Options & { id: string }) {
      if (typeof input?.id !== "string" || !input.id) throw new TypeError("Expected a tray item id");
      const id = input.id;
      const callbacks: Callbacks = new Map();
      const handle = await request({ op: "create", id, ...options(input, callbacks, menu)}) as string;
      const state: State = { clicks: new Set(), commands: new Set(), menus: new Map([[1, callbacks]]) };
      items.set(handle, state);
      let revision = 1;
      let tail: Promise<void> = Promise.resolve();
      const enqueue = (op: () => Promise<void>) => {
        const result = tail.then(op);
        tail = result.catch(() => {});
        return result;
      };
      return Object.freeze({
        id,
        onClick: (callback: Listener) => subscribe(state.clicks, callback),
        onMenu: (callback: Listener) => subscribe(state.commands, callback),
        async update(patch: Options) {
          const next: Callbacks = new Map();
          const changes = options(patch, next, menu);
          return enqueue(async () => {
            if (!items.has(handle)) throw new Error("Tray item was removed");
            if (changes.menu !== undefined) state.menus.set(revision + 1, next);
            try {
              await request({ op: "update", handle, ...changes });
            } catch (error) {
              state.menus.delete(revision + 1);
              throw error;
            }
            if (changes.menu !== undefined) {
              state.menus.delete(revision);
              revision++;
            }
          });
        },
        remove: () => enqueue(async () => {
          if (!items.has(handle)) return;
          await request({ op: "remove", handle });
          items.delete(handle);
          state.menus.clear();
          state.clicks.clear();
          state.commands.clear();
        }),
      });
    },
  });
  function refresh() {
    if (available()) Object.defineProperty(prototype, "tray", { value: tray, configurable: true });
    else delete prototype.tray;
  }
  refresh();
  function deliver(json: string) {
    const event = JSON.parse(json) as {handle: string; kind: string; command: string; revision: number};
    const state = items.get(event.handle);
    if (!state) return;
    if (event.kind === "menu") {
      const entries = state.menus.get(event.revision);
      if (!entries) return;
      const entry = entries.get(event.command);
      if (entry) {
        try { entry[0](entry[1]); } catch (error) { report(error); }
      }
    }
    const listeners = event.kind === "menu" ? state.commands : state.clicks;
    for (const listener of [...listeners]) {
      try { listener(event.kind === "menu" ? event.command : event.kind); } catch (error) { report(error); }
    }
  }
  return { prototype, refresh, deliver };
}
