// SPDX-License-Identifier: MIT

import { Document, fallbackBaseURL, documentServiceBase, installLinkNavigation, openExternal, reflectedEvent, setDocumentURL } from "./document.js";
import { dispatchTrustedEvent, DOMException, Event, EventTarget } from "./events.js";
import { cloneError, transferList } from "./worker.js";
import { MessageEvent } from "./timing.js";
import { makeURL, URLSearchParams } from "./url.js";
import type { ParsedURL, URLHost } from "./url.js";

export type { ParsedURL };

type Host = URLHost & {
  windowPost?(id: string, targetOrigin: string, data: unknown, transfer: ArrayBuffer[]): void;
  windowOpen?(url: string, target: string, noopener: boolean): string | undefined;
  windowAction?(id: string, action: string): boolean | undefined;
  windowInfo?(key: string, name?: string): string | undefined;
  cloneMessage(value: unknown): unknown;
  postTask(task: () => void): void;
  documentBaseChanged?(url: string): void;
  documentURLChanged?(url: string): void;
  navigationWarning(message: string): void;
};

export class HashChangeEvent extends Event {
  readonly oldURL: string;
  readonly newURL: string;
  constructor(type: string, init: { oldURL?: string; newURL?: string } = {}) {
    super(type);
    this.oldURL = String(init.oldURL ?? "");
    this.newURL = String(init.newURL ?? "");
  }
}

export class PopStateEvent extends Event {
  readonly state: unknown;
  constructor(type: string, init: { state?: unknown } = {}) {
    super(type);
    this.state = init.state ?? null;
  }
}

function withSearch(url: { href: string; hash: string }, value: string): string {
  value = String(value);
  const search = value ? "?" + value.replace(/^\?/, "").replace(/#/g, "%23") : "";
  return url.href.replace(/[?#].*$/, "") + search + url.hash;
}

function withHash(href: string, value: string): string {
  value = String(value);
  return href.replace(/#.*$/, "") + (value ? "#" + value.replace(/^#/, "") : "");
}

type Entry = { url: ParsedURL; state: unknown };

type Send = (receiver: unknown, target: string, data: unknown, buffers: ArrayBuffer[]) => void;

function windowPostMessage(host: URLHost, global: Record<PropertyKey, unknown>, send: Send) {
  return function postMessage(this: unknown, data: unknown, options: unknown = "/", transfer?: unknown) {
    if (arguments.length === 0) throw new TypeError("postMessage requires data");
    let target: string;
    if (typeof options === "object" && options !== null) {
      const init = options as {targetOrigin?: string; transfer?: unknown};
      target = String(init.targetOrigin ?? "/");
      transfer = init.transfer;
    } else target = String(options);
    if (target !== "/" && target !== "*") {
      const url = host.parseURL(target);
      if (!url) throw new DOMException("Invalid target origin", "SyntaxError");
      target = url.origin;
    }
    const buffers = transferList(transfer, "Window", global.MessagePort);
    try { send(this ?? global, target, data, buffers); }
    catch (error) { throw cloneError(error, "Window"); }
  };
}

export function installFrameMessaging(global: Record<PropertyKey, unknown>, document: Document, host: URLHost, send: Send) {
  global.postMessage = windowPostMessage(host, global, send);
  reflectedEvent(global, "message");
  reflectedEvent(global, "messageerror");
  const view = document.defaultView as EventTarget;
  return (type: string, data: unknown, origin: string, source: object) =>
    dispatchTrustedEvent(view, new MessageEvent(type, {data, origin, source}));
}

export function installNavigation(global: Record<PropertyKey, unknown>, document: Document, host: Host) {
  host.documentBaseChanged?.(fallbackBaseURL(document));
  const start = host.parseURL(document.URL);
  if (start === undefined) throw new TypeError("Invalid document URL");
  const effectiveOrigin = host.parseURL(documentServiceBase(document))?.origin ?? start.origin;
  Object.defineProperty(global, "origin", { configurable: true, enumerable: true, get: () => effectiveOrigin });
  const view = document.defaultView as EventTarget;
  const entries: Entry[] = [{ url: start, state: null }];
  let index = 0;
  const current = () => entries[index];
  const secret = Symbol("navigation");

  function resolve(value: string): ParsedURL {
    const base = current().url;
    const url = host.parseURL(value, base.href);
    if (url === undefined || url.origin !== base.origin || url.username !== base.username || url.password !== base.password) {
      throw new DOMException("Navigation requires a same-origin URL", "SecurityError");
    }
    return url;
  }
  function commitURL(url: string): void {
    setDocumentURL(document, url);
    host.documentBaseChanged?.(fallbackBaseURL(document));
    host.documentURLChanged?.(url);
  }
  function set(entry: Entry, replace: boolean): void {
    if (replace) entries[index] = entry;
    else {
      entries.splice(index + 1, entries.length, entry);
      index++;
    }
    commitURL(entry.url.href);
  }
  function isHashChange(old: ParsedURL, url: ParsedURL): boolean {
    return old.hash !== url.hash && old.href.split("#", 1)[0] === url.href.split("#", 1)[0];
  }
  function hashChanged(old: ParsedURL, url: ParsedURL): void {
    if (isHashChange(old, url)) {
      dispatchTrustedEvent(view, new HashChangeEvent("hashchange", { oldURL: old.href, newURL: url.href }));
    }
  }
  function navigate(value: string, replace: boolean): void {
    const old = current().url;
    const url = resolve(value);
    if (old.href === url.href) return;
    set({ url, state: null }, replace);
    host.postTask(() => hashChanged(old, url));
    if (isHashChange(old, url)) {
      dispatchTrustedEvent(view, new PopStateEvent("popstate"));
    }
  }
  function clone(value: unknown): unknown {
    try { return host.cloneMessage(value); }
    catch (error) {
      if ((error as Error).name === "DataCloneError") throw new DOMException((error as Error).message, "DataCloneError");
      throw error;
    }
  }
  function reload(): void { host.navigationWarning("native document reload is unavailable"); }

  class Location {
    constructor(token: typeof secret) { if (token !== secret) throw new TypeError("Illegal constructor"); }
    get href(): string { return current().url.href; }
    set href(value: string) { this.assign(value); }
    get origin(): string { return current().url.origin; }
    get protocol(): string { return current().url.protocol; }
    get host(): string { return current().url.host; }
    get hostname(): string { return current().url.hostname; }
    get port(): string { return current().url.port; }
    get pathname(): string { return current().url.pathname; }
    get search(): string { return current().url.search; }
    set search(value: string) { this.assign(withSearch(this, value)); }
    get hash(): string { return current().url.hash; }
    set hash(value: string) { this.assign(withHash(this.href, value)); }
    assign(value: string): void { navigate(String(value), false); }
    replace(value: string): void { navigate(String(value), true); }
    reload(): void { reload(); }
    toString(): string { return this.href; }
  }

  function writeHistory(data: unknown, url: string | null | undefined, replace: boolean): void {
    const state = clone(data);
    set({ state, url: url == null || url === "" ? current().url : resolve(String(url)) }, replace);
  }

  class History {
    constructor(token: typeof secret) { if (token !== secret) throw new TypeError("Illegal constructor"); }
    get state(): unknown { return current().state; }
    get length(): number { return entries.length; }
    pushState(data: unknown, _unused: string, url?: string | null): void { writeHistory(data, url, false); }
    replaceState(data: unknown, _unused: string, url?: string | null): void { writeHistory(data, url, true); }
    back(): void { this.go(-1); }
    forward(): void { this.go(1); }
    go(delta = 0): void {
      delta = Number(delta) | 0;
      if (delta === 0) {
        reload();
        return;
      }
      host.postTask(() => {
        const next = index + delta;
        if (next < 0 || next >= entries.length) return;
        const old = current().url;
        index = next;
        const { url, state } = current();
        commitURL(url.href);
        dispatchTrustedEvent(view, new PopStateEvent("popstate", { state }));
        hashChanged(old, url);
      });
    }
  }

  const currentId = host.windowInfo?.("current");
  const proxies = new Map<string, WeakRef<object>>();
  const retired = new FinalizationRegistry<string>(id => {
    if (!proxies.get(id)?.deref()) proxies.delete(id);
  });
  function post(id: string) {
    return windowPostMessage(host, global, (_receiver, target, data, buffers) =>
      host.windowPost!(id, target === "/" ? effectiveOrigin : target, data, buffers));
  }
  function proxy(id: string | undefined): object | null {
    if (id === undefined) return null;
    if (id === currentId) return global;
    let value = proxies.get(id)?.deref();
    if (!value) {
      value = Object.assign(Object.create(null), {
        postMessage: post(id),
        focus: () => host.windowAction!(id, "focus"),
        close: () => host.windowAction!(id, "close"),
      }) as object;
      Object.defineProperty(value, "closed", { get: () => host.windowAction!(id, "closed") ?? true });
      proxies.set(id, new WeakRef(value));
      retired.register(value, id);
    }
    return value;
  }
  function follow(value: string, name: string, noopener: boolean): object | null {
    const target = name.toLowerCase();
    const self = ["_self", "_parent", "_top"].includes(target);
    const base = current().url;
    const url = value === "" ? undefined : host.parseURL(value, base.href);
    if (value !== "" && !url) return null;
    if (url && (url.origin !== base.origin || !["http:", "https:"].includes(url.protocol))) {
      if (["http:", "https:", "mailto:", "tel:"].includes(url.protocol)) openExternal(document, url.href);
      return null;
    }
    if (self) {
      if (url) navigate(url.href, false);
      return currentId && !noopener ? global : null;
    }
    if (host.windowOpen) return proxy(host.windowOpen(url?.href ?? "", name || "_blank", noopener));
    if (url) openExternal(document, url.href);
    return null;
  }
  installLinkNavigation(document, (url, target, rel) => {
    const tokens = rel.toLowerCase().split(/\s+/);
    follow(url, target || "_self", tokens.includes("noopener") || tokens.includes("noreferrer")
      || (target.toLowerCase() === "_blank" && !tokens.includes("opener")));
  });
  global.open = (value = "", target = "_blank", features = "") => {
    const flags = new Map(String(features).toLowerCase().split(/[,\s]+/).filter(Boolean)
      .map(token => { const [key, setting] = token.split("="); return [key, setting ?? "yes"] as const; }));
    const enabled = (key: string) => flags.has(key) && !["0", "no", "false"].includes(flags.get(key)!);
    return follow(String(value), String(target), enabled("noopener") || enabled("noreferrer"));
  };
  if (currentId) {
    global.postMessage = post(currentId);
    reflectedEvent(global, "message");
    reflectedEvent(global, "messageerror");
    global.opener = proxy(host.windowInfo!("opener"));
    global.close = () => host.windowAction!(currentId, "close");
    global.focus = () => host.windowAction!(currentId, "focus");
    Object.defineProperty(global, "closed", { configurable: true, get: () => host.windowAction!(currentId, "closed") });
    Object.defineProperty(global, "name", { configurable: true, get: () => host.windowInfo!("name"),
      set: value => host.windowInfo!("name", String(value)) });
  }
  const location = new Location(secret);
  Object.assign(global, { Location, History, history: new History(secret), HashChangeEvent, PopStateEvent, URLSearchParams, URL: makeURL(host) });
  Object.defineProperty(global, "location", {
    configurable: true, enumerable: true, get: () => location, set: value => location.assign(value),
  });
  Object.defineProperty(document, "location", {
    configurable: true, get: () => location, set: value => location.assign(value),
  });
  for (const type of ["hashchange", "popstate"]) reflectedEvent(global, type);
  return (type: string, data: unknown, origin?: string, source?: string) => {
    if (type === "navigate") navigate(String(data), false);
    else dispatchTrustedEvent(view, new MessageEvent(type, {data, origin, source: proxy(source)}));
  };
}
