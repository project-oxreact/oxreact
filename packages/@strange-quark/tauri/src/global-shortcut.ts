// SPDX-License-Identifier: MIT
import { channelSink } from "./channel.js";

type ShortcutEvent = {id: string; accelerator: string; state: "pressed" | "released" | "changed" | "closed"};
export interface DesktopShortcuts {
  register(accelerator: string, receive: (e: ShortcutEvent) => void): Promise<unknown>;
  unregister(accelerator: string): Promise<void>;
  isRegistered(accelerator: string): Promise<boolean>;
}
type Binding = {key: string; service: DesktopShortcuts; retire(): void};

function keys(value: unknown): string[] {
  if (!Array.isArray(value) || !value.every(key => typeof key === "string")) {
    throw new TypeError("Expected a list of shortcut strings");
  }
  return value;
}

export function shortcutPlugin(getService: () => DesktopShortcuts | undefined,
  deliver: (id: number, value: unknown) => void, onPageExit: (exit: () => void) => void) {
  const bindings = new Set<Binding>();
  const channels = new Set<ReturnType<typeof channelSink>>();
  let disposed = false;
  let pending: Promise<unknown> = Promise.resolve();

  async function remove(binding: Binding) {
    await binding.service.unregister(binding.key);
    binding.retire();
  }
  async function removeAll(items: Iterable<Binding>) {
    const results = await Promise.allSettled(Array.from(items, remove));
    for (const result of results) if (result.status === "rejected") throw result.reason;
  }

  // The native document owns its grabs and releases them when the host drops
  // it. On pagehide also stop JS delivery and release surviving Channel IDs.
  onPageExit(() => {
    disposed = true;
    for (const channel of channels) channel.end();
    channels.clear();
    void pending.then(async () => {
      const owned = [...bindings];
      for (const binding of owned) binding.retire();
      await removeAll(owned);
    }).catch(() => {});
  });

  async function register(service: DesktopShortcuts, input: unknown, channel: ReturnType<typeof channelSink>) {
    const owned = new Set<Binding>();
    channels.add(channel);
    const end = () => { channels.delete(channel); channel.end(); };
    let registering = true;
    try {
      for (const key of keys(input)) {
        if (disposed) throw new Error("Shortcut document closed");
        const binding: Binding = {key, service, retire() {
          bindings.delete(binding);
          owned.delete(binding);
          if (!registering && !owned.size) end();
        }};
        owned.add(binding);
        bindings.add(binding);
        try {
          await service.register(key, event => {
            if (event.state === "closed") { binding.retire(); return; }
            if (disposed || !bindings.has(binding) || event.state === "changed") return;
            channel.send({shortcut: event.accelerator, id: Number(event.id),
              state: event.state === "pressed" ? "Pressed" : "Released"});
          });
        } catch (error) {
          binding.retire();
          throw error;
        }
      }
      if (disposed) throw new Error("Shortcut document closed");
    } catch (error) {
      end();
      await removeAll(owned);
      throw error;
    } finally {
      registering = false;
      if (!owned.size) end();
    }
  }

  return (command: string, args: Record<string, unknown>) => {
    // Keep unregisterAll ordered with pending registrations from the same guest.
    const result = pending.then(async () => {
      const service = getService();
      if (command === "register") {
        const channel = channelSink(args.handler, deliver);
        if (service && !disposed) return register(service, args.shortcuts, channel);
        channel.end();
      }
      if (!service || disposed) throw new Error("Desktop global shortcuts are unavailable");
      switch (command) {
        case "is_registered":
          if (typeof args.shortcut !== "string") throw new TypeError("Expected a shortcut string");
          return service.isRegistered(args.shortcut);
        case "unregister":
          for (const key of keys(args.shortcuts)) {
            await service.unregister(key);
            // For aliases the native closed event identifies the registration.
            for (const binding of bindings) if (binding.key === key) binding.retire();
          }
          return;
        case "unregister_all": return removeAll(bindings);
        default: throw new Error(`Unsupported Tauri global-shortcut command: ${command}`);
      }
    });
    pending = result.catch(() => {});
    return result;
  };
}
