// SPDX-License-Identifier: MIT

type Registration = { id: string; accelerator: string; triggerDescription: string | null };
type ShortcutEvent = Registration & { state: "pressed" | "released" | "changed" | "closed" };
type Handler = (event: ShortcutEvent) => void;
type Request = (command: Record<string, string>) => Promise<unknown>;

export function installGlobalShortcut(prototype: object, available: () => boolean, request: Request, report: (error: unknown) => void) {
  const handlers = new Map<string, Handler>();
  const api = Object.freeze({
    async register(accelerator: string, handler: Handler, options?: { description?: string }) {
      if (typeof handler !== "function") throw new TypeError("Expected a global shortcut handler");
      const registration = await request({ op: "register", accelerator: String(accelerator),
        description: String(options?.description ?? "") }) as Registration;
      handlers.set(registration.id, handler);
      return Object.freeze(registration);
    },
    async unregister(accelerator: string) {
      await request({ op: "unregister", accelerator: String(accelerator) });
    },
    isRegistered(accelerator: string) {
      return request({ op: "isRegistered", accelerator: String(accelerator) }) as Promise<boolean>;
    },
  });
  function refresh() {
    if (available()) Object.defineProperty(prototype, "globalShortcut", { value: api, configurable: true });
    else Reflect.deleteProperty(prototype, "globalShortcut");
  }
  refresh();
  function deliver(json: string) {
    const event = JSON.parse(json) as ShortcutEvent;
    const handler = handlers.get(event.id);
    if (event.state === "closed") handlers.delete(event.id);
    if (handler) {
      try { handler(Object.freeze(event)); } catch (error) { report(error); }
    }
  }
  return { refresh, deliver };
}
