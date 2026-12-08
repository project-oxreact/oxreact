// SPDX-License-Identifier: MIT

import { dispatchTrustedEvent, Event, EventTarget } from "./events.js";
import { reflectedEvent } from "./handlers.js";

type Permission = "granted" | "denied" | "default";
type Global = Record<PropertyKey, unknown>;
type Options = {
  body?: unknown; icon?: unknown; tag?: unknown; silent?: unknown;
  actions?: Iterable<unknown>; renotify?: unknown; vibrate?: unknown;
};
type Send = (token: number, options: string | null) => void;

export function installNotifications(global: Global, permission: () => Permission | null,
  request: () => Promise<Permission>, send: Send, focus: () => void, report: (error: unknown) => void) {
  const active = new Map<number, { notification: Notification; shown: boolean; closing: boolean }>();
  let next = 0;

  class Notification extends EventTarget {
    #id: number;
    #title: string;
    #body: string;
    #tag: string;
    #icon = "";
    #silent: boolean;

    constructor(title: unknown, options: Options | null = {}) {
      super();
      if (arguments.length === 0) throw new TypeError("Notification requires a title");
      this.#title = `${title}`;
      if (options != null && typeof options !== "object" && typeof options !== "function") {
        throw new TypeError("Expected Notification options");
      }
      const shim = global.__TAURI_INTERNALS__ as { validateNotificationOptions?(options: Options): void } | undefined;
      if (options) shim?.validateNotificationOptions?.(options);
      const actions = options?.actions;
      if (actions !== undefined && [...actions].length) {
        throw new TypeError("Notification actions require a service worker");
      }
      const body = options?.body;
      this.#body = body === undefined ? "" : `${body}`;
      const rawIcon = options?.icon;
      const icon = rawIcon === undefined ? "" : `${rawIcon}`;
      const renotify = Boolean(options?.renotify);
      this.#silent = Boolean(options?.silent);
      const tag = options?.tag;
      this.#tag = tag === undefined ? "" : `${tag}`;
      if (renotify && !this.#tag) throw new TypeError("renotify requires a tag");
      if (this.#silent && options?.vibrate !== undefined) throw new TypeError("Silent notifications cannot vibrate");
      if (icon) {
        const URL = global.URL as new(input: string, base: string) => { href: string };
        try { this.#icon = new URL(icon, (global.document as { baseURI: string }).baseURI).href; }
        catch { /* Invalid icon URLs are ignored. */ }
      }
      this.#id = ++next;
      if (this.#id > 0xffffffff) throw new RangeError("Notification ID space exhausted");
      active.set(this.#id, { notification: this, shown: false, closing: false });
      try {
        send(this.#id, JSON.stringify({
          title: this.#title.toWellFormed(), body: this.#body.toWellFormed(),
          tag: this.#tag.toWellFormed(), icon: this.#icon, silent: this.#silent,
        }));
      } catch (error) {
        active.delete(this.#id);
        throw error;
      }
    }

    get title() { return this.#title; }
    get body() { return this.#body; }
    get tag() { return this.#tag; }
    get icon() { return this.#icon; }
    get silent() { return this.#silent; }
    static get permission() { return permission() ?? "denied"; }
    static async requestPermission(callback: ((state: Permission) => void) | null = null) {
      if (callback != null && typeof callback !== "function") throw new TypeError("Expected a callback");
      const state = await request();
      try { callback?.(state); } catch (error) { report(error); }
      return state;
    }
    close(): void {
      const entry = active.get(this.#id);
      if (entry && !entry.closing) {
        entry.closing = true;
        if (entry.shown) send(this.#id, null);
      }
    }
  }
  Object.defineProperty(Notification.prototype, Symbol.toStringTag, { value: "Notification", configurable: true });
  for (const kind of ["show", "click", "error", "close"]) reflectedEvent(Notification.prototype, kind);

  function refresh() {
    if (permission() != null) {
      if (!("Notification" in global)) {
        Object.defineProperty(global, "Notification", { value: Notification, configurable: true, writable: true });
      }
    } else if (global.Notification === Notification) {
      delete global.Notification;
    }
  }
  refresh();
  return {
    refresh,
    deliver(id: number, kind: string) {
      const entry = active.get(id);
      if (!entry) return;
      if (kind === "show") {
        entry.shown = true;
        if (entry.closing) send(id, null);
      }
      if (kind === "close" || kind === "error") active.delete(id);
      const uncanceled = dispatchTrustedEvent(entry.notification, new Event(kind, { cancelable: kind === "click" }));
      if (kind === "click" && uncanceled) focus();
    },
  };
}
