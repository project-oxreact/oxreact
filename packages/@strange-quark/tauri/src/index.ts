// SPDX-License-Identifier: MIT

// Tauri 2 frontend compatibility. `@tauri-apps/api` and the official plugins
// reach their backend only through `window.__TAURI_INTERNALS__` (`invoke`,
// `transformCallback`, `convertFileSrc`, `metadata`) and
// `window.__TAURI_EVENT_PLUGIN_INTERNALS__`, the same surface the API's own
// `mocks` module replaces. This file provides that surface over a transport:
// Strange Quark native modules in a real app, or canned replies (a fixture) to
// run a frontend with no backend at all.
//
import { shortcutPlugin, type DesktopShortcuts } from "./global-shortcut.js";
import { notificationCommand, validateNotificationOptions, type DesktopNotification } from "./notification.js";
import { Resources } from "./resources.js";
import { trayPlugin, type NativeTray } from "./tray.js";
import { deepLinkCommand, listenForUrls, type NativeActivation } from "./deep-link.js";

/** Where app commands and backend events go. */
export interface TauriTransport {
  /** Run an app command. Rejections carry the command's error value. */
  invoke(command: string, args: Record<string, unknown>): Promise<unknown>;
  /** Receive backend events by name; returns an unsubscribe function. */
  listen(event: string, deliver: (payload: unknown) => void): () => void;
}

/** Window and process operations the plugins need from the host. */
type WindowAction = "title" | "focus" | "close" | "destroy" | {setTitle: string} | {setZoom: number};
type WindowCommand =
  | {op: "list"}
  | {op: "create"; label: string; title?: string; url?: string; width?: number; height?: number; resizable?: boolean}
  | {op: "window"; label: string; action: WindowAction}
  | {op: "windowState"; label: string; action: "save" | "restore"; flags?: number}
  | {op: "windowStateSaveAll"}
  | {op: "emit"; event: string; payload: unknown};

const WINDOW_STATE_SUPPORTED = 1 | 2 | 4 | 32; // size | position | maximized | fullscreen
const WINDOW_STATE_UNSUPPORTED = 8 | 16; // visible | decorations

function windowStateFlags(value: unknown, full: string): number | undefined {
  if (value === undefined || value === null) return undefined;
  const flags = Number(value);
  if (!Number.isInteger(flags) || flags < 0 || flags > 0xffff_ffff) {
    throw new TypeError(full + " requires integer StateFlags");
  }
  if ((flags & WINDOW_STATE_UNSUPPORTED) !== 0 && (flags & WINDOW_STATE_SUPPORTED) === 0) {
    throw new Error(
      full + " supports size, position, maximized and fullscreen only; visibility and decorations are not persisted",
    );
  }
  return flags & WINDOW_STATE_SUPPORTED;
}

/** One available update, as the native updater (`NATIVE_API.updater`) returns it. */
export interface NativeUpdate {
  readonly currentVersion: string;
  readonly version: string;
  readonly pubDate?: string;
  readonly notes?: string;
  download(onProgress?: (event: NativeUpdateProgress) => void): Promise<void>;
  install(options?: { relaunch?: boolean }): Promise<void>;
  close(): Promise<void>;
}

export type NativeUpdateProgress =
  | { readonly event: "started"; readonly contentLength?: number }
  | { readonly event: "progress"; readonly chunkLength: number }
  | { readonly event: "finished" };

/** The native updater; present only when the app's `squark.config` configures one. */
export interface NativeUpdater {
  check(options?: { timeoutMs?: number; headers?: readonly (readonly [string, string])[] }): Promise<NativeUpdate | null>;
}

export interface TauriHost {
  readonly globalShortcut?: DesktopShortcuts;
  readonly tray?: NativeTray;
  readonly activation?: NativeActivation;
  label?: string;
  /** Backs `plugin:updater|*`; without it those commands reject. */
  updater?: NativeUpdater;
  request?(command: WindowCommand): Promise<unknown>;
  listen?(event: string, deliver: (payload: unknown) => void): () => void;
  setZoom?(factor: number): void;
  relaunch?(): void;
  exit?(code: number): void;
  openExternal?(url: string): void;
}

export interface TauriShimOptions {
  transport: TauriTransport;
  host?: TauriHost;
  /** The window and webview label Tauri apps see; Tauri's default is "main". */
  label?: string;
}

/** The private native API squark-dom installs when the pack lists native modules. */
export interface NativeApi {
  readonly globalShortcut?: DesktopShortcuts;
  readonly tray?: NativeTray;
  readonly activation?: NativeActivation;
  readonly modules: readonly string[];
  readonly updater?: NativeUpdater;
  invoke(module: string, command: string, args: unknown): Promise<unknown>;
  listen(event: string, callback: (payload: unknown) => void): () => void;
  readonly window: {
    label?: string;
    request?(command: WindowCommand): Promise<unknown>;
    setZoom(factor: number): void;
    relaunch(): void;
    exit(code?: number): void;
  };
}

export const NATIVE_API = Symbol.for("strange-quark.native");

type EventTarget = { kind: string; label?: string };
// NUL cannot occur in a Tauri event name. Native and JS emitters use this
// private channel to carry the listener target alongside a JSON payload.
const targetedEvent = (event: string) => "\0tauri:" + event;
function accepts(listener: EventTarget, target: EventTarget): boolean {
  if (listener.kind === "Any" || target.kind === "Any") return true;
  return listener.label === target.label &&
    (listener.kind === target.kind || listener.kind === "AnyLabel" || target.kind === "AnyLabel");
}

type Callback = (data: unknown) => unknown;
type Clipboard = { readText(): Promise<string>; writeText(text: string): Promise<void> };
type ShimGlobal = typeof globalThis & {
  __TAURI_INTERNALS__?: Record<string, unknown>;
  __TAURI_EVENT_PLUGIN_INTERNALS__?: Record<string, unknown>;
  addEventListener?(type: "pagehide", listener: (event: {persisted?: boolean}) => void): void;
  Notification?: DesktopNotification;
  isTauri?: boolean;
  navigator?: { clipboard?: Clipboard; platform?: string; userAgent?: string };
  open?: (url: string, target?: string) => unknown;
  crypto?: { getRandomValues<T extends ArrayBufferView>(array: T): T };
};

function unavailable(command: string): Promise<never> {
  return Promise.reject(`${command} is not available in Strange Quark`);
}

function isWindows(global: ShimGlobal): boolean {
  const platform = global.navigator?.platform ?? "";
  return platform.startsWith("Win");
}

/**
 * Install `__TAURI_INTERNALS__` on `global`. Call it before any app module
 * loads, because the official plugins capture nothing but `invoke` itself.
 */
export function installTauri(global: ShimGlobal, options: TauriShimOptions): void {
  const { transport, host = {} } = options;
  const label = host.label ?? options.label ?? "main";
  const callbacks = new Map<number, Callback>();
  // eventId → [event, unsubscribe]; frontend-emitted events go to `local`.
  const listeners = new Map<number, [string, () => void]>();
  const local = new Map<string, Set<(payload: unknown) => void>>();
  let nextEvent = 1;

  // Capture the native clipboard before the app can replace navigator.clipboard
  // with calls to the clipboard plugin, which lands back here.
  const nativeClipboard = global.navigator?.clipboard;
  const clipboard: Clipboard | undefined = nativeClipboard
    ? {
        readText: nativeClipboard.readText.bind(nativeClipboard),
        writeText: nativeClipboard.writeText.bind(nativeClipboard),
      }
    : undefined;
  const openExternal =
    host.openExternal ?? ((url: string) => void global.open?.(url, "_blank"));

  const randomId = () => {
    let id = 0;
    do {
      id = global.crypto ? global.crypto.getRandomValues(new Uint32Array(1))[0]! : Math.floor(Math.random() * 0xffffffff);
    } while (id === 0 || callbacks.has(id));
    return id;
  };
  const transformCallback = (callback?: Callback, once = false): number => {
    const id = randomId();
    callbacks.set(id, data => {
      if (once) callbacks.delete(id);
      return callback?.(data);
    });
    return id;
  };
  const unregisterCallback = (id: number) => void callbacks.delete(id);
  const runCallback = (id: number, data: unknown) => {
    const callback = callbacks.get(id);
    if (callback) callback(data);
  };

  // Every plugin's resource ids come from one table, as in Tauri, so an id
  // names one thing across plugins and `plugin:resources|close` reaches it.
  const resources = new Resources();
  // Tauri's updater plugin addresses an update, and the bytes it downloaded,
  // by resource id. Both ids map to the native update's handle object.
  const updates = new Map<number, { update: NativeUpdate; bytesOf?: number }>();
  const downloads = new Map<number, number>();
  const channelId = (value: unknown): number | undefined => {
    if (typeof value === "string") {
      const match = /^__CHANNEL__:(\d+)$/.exec(value);
      return match ? Number(match[1]) : undefined;
    }
    const id = (value as { id?: unknown } | null)?.id;
    return typeof id === "number" ? id : undefined;
  };
  // Tauri's Channel orders messages by index and unregisters its callback on
  // the `end` message, so each download numbers its own messages.
  const progressChannel = (value: unknown) => {
    const id = channelId(value);
    if (id === undefined) return { send(_: NativeUpdateProgress) {}, end() {} };
    let index = 0;
    return {
      send(event: NativeUpdateProgress) {
        const data = event.event === "started"
          ? { event: "Started", data: event.contentLength === undefined ? {} : { contentLength: event.contentLength } }
          : event.event === "progress"
            ? { event: "Progress", data: { chunkLength: event.chunkLength } }
            : { event: "Finished" };
        runCallback(id, { index: index++, message: data });
      },
      end() {
        runCallback(id, { end: true, index });
      },
    };
  };
  const failure = (error: unknown): Promise<never> =>
    Promise.reject(typeof error === "object" && error !== null && "message" in error ? String(error.message) : error);
  const resource = (rid: unknown) => {
    const entry = updates.get(Number(rid));
    if (!entry) throw `resource id ${String(rid)} is invalid`;
    return entry;
  };
  const refuse = (args: Record<string, unknown>, ...names: string[]) => {
    for (const name of names) {
      const value = args[name];
      if (Array.isArray(value) ? value.length > 0 : Boolean(value)) {
        throw `plugin:updater option "${name}" is not supported in Strange Quark`;
      }
    }
  };
  const updaterPlugin = async (command: string, args: Record<string, unknown>): Promise<unknown> => {
    const updater = host.updater;
    if (!updater) throw "the updater is not configured: set `updater` in squark.config";
    switch (command) {
      case "check": {
        // The signed manifest alone decides the target and the direction of
        // an update; a page cannot override either.
        refuse(args, "allowDowngrades", "target", "proxy");
        const timeout = Number(args.timeout);
        const headers = (args.headers ?? []) as [string, string][];
        const update = await updater.check({
          ...(timeout > 0 ? { timeoutMs: timeout } : {}),
          headers,
        }).catch(failure);
        if (!update) return null;
        const rid: number = resources.add(() => closeUpdate(rid));
        updates.set(rid, { update });
        return {
          rid,
          currentVersion: update.currentVersion,
          version: update.version,
          date: update.pubDate,
          body: update.notes,
          rawJson: { version: update.version, pub_date: update.pubDate, notes: update.notes },
        };
      }
      case "download":
      case "download_and_install": {
        refuse(args, "headers");
        const entry = resource(args.rid);
        const channel = progressChannel(args.onEvent);
        try {
          await entry.update.download(channel.send);
        } catch (error) {
          return failure(error);
        } finally {
          channel.end();
        }
        if (command === "download_and_install") {
          // Tauri leaves the restart to the app (`plugin-process`).
          await entry.update.install({ relaunch: false }).catch(failure);
          return undefined;
        }
        if (entry.bytesOf !== undefined) await resources.close(entry.bytesOf);
        const bytes: number = resources.add(async () => closeDownload(bytes));
        entry.bytesOf = bytes;
        downloads.set(bytes, Number(args.rid));
        return bytes;
      }
      case "install": {
        const entry = resource(args.updateRid);
        if (entry.bytesOf === undefined || entry.bytesOf !== Number(args.bytesRid)) throw `resource id ${String(args.bytesRid)} is invalid`;
        await entry.update.install({ relaunch: false }).catch(failure);
        await resources.close(entry.bytesOf);
        return undefined;
      }
    }
    return unavailable(`plugin:updater|${command}`);
  };
  const closeDownload = (bytes: number): void => {
    const owner = downloads.get(bytes);
    downloads.delete(bytes);
    const entry = owner === undefined ? undefined : updates.get(owner);
    if (entry?.bytesOf === bytes) entry.bytesOf = undefined;
  };
  const closeUpdate = async (rid: number): Promise<void> => {
    const entry = updates.get(rid);
    if (!entry) return;
    updates.delete(rid);
    if (entry.bytesOf !== undefined) await resources.close(entry.bytesOf);
    await entry.update.close().catch(failure);
  };
  const shortcuts = shortcutPlugin(() => host.globalShortcut, runCallback, exit => {
    global.addEventListener?.("pagehide", event => { if (!event.persisted) exit(); });
  });
  const tray = trayPlugin(host, resources, runCallback, randomId);

  const unlisten = (eventId: number) => {
    const entry = listeners.get(eventId);
    if (!entry) return;
    listeners.delete(eventId);
    entry[1]();
  };
  const subscribe = (event: string, deliver: (payload: unknown) => void) => {
    const offUrls = event === "deep-link://new-url" ? listenForUrls(host.activation, deliver) : undefined;
    const unsubscribeBackend = transport.listen(event, deliver);
    const unsubscribeHost = host.listen?.(event, deliver);
    let set = local.get(event);
    if (!set) local.set(event, (set = new Set()));
    set.add(deliver);
    return () => {
      offUrls?.();
      unsubscribeBackend();
      unsubscribeHost?.();
      set.delete(deliver);
      if (set.size === 0) local.delete(event);
    };
  };
  const listen = (event: string, handler: number, target: EventTarget): number => {
    const eventId = nextEvent++;
    const deliver = (payload: unknown) => runCallback(handler, { event, id: eventId, payload });
    let off: () => void;
    try { off = subscribe(event, deliver); } catch (error) { unregisterCallback(handler); throw error; }
    const offTargeted = subscribe(targetedEvent(event), value => {
      const [destination, payload] = value as [EventTarget, unknown];
      if (accepts(target, destination)) deliver(payload);
    });
    listeners.set(eventId, [event, () => { off(); offTargeted(); unregisterCallback(handler); }]);
    return eventId;
  };
  const emitLocal = (event: string, payload: unknown) => {
    for (const deliver of [...(local.get(event) ?? [])]) deliver(payload);
  };

  const plugin = (name: string, command: string, args: Record<string, unknown>): Promise<unknown> => {
    const full = `plugin:${name}|${command}`;
    const targetLabel = String(args.label ?? label);
    const windowAction = (action: WindowAction) => host.request?.({ op: "window", label: targetLabel, action }) ?? unavailable(full);
    const list = async () => host.request ? await host.request({op: "list"}) as string[] : [label];
    switch (name) {
      case "global-shortcut": return shortcuts(command, args);
      case "notification": return notificationCommand(global.Notification, command, args, runCallback);
      case "resources": if (command === "close") return resources.close(Number(args.rid)); break;
      case "tray": return tray(command, args);
      case "deep-link": return deepLinkCommand(host.activation, command);
      case "event":
        switch (command) {
          case "listen":
            return Promise.resolve(listen(String(args.event), Number(args.handler), args.target as EventTarget ?? {kind: "Any"}));
          case "unlisten":
            unlisten(Number(args.eventId));
            return Promise.resolve();
          case "emit":
          case "emit_to": {
            const target = args.target as EventTarget | undefined;
            const scoped = target && target.kind !== "Any";
            const event = scoped ? targetedEvent(String(args.event)) : String(args.event);
            const payload = scoped ? [target, args.payload ?? null] : args.payload ?? null;
            if (host.request) return host.request({op: "emit", event, payload});
            emitLocal(event, payload);
            return Promise.resolve();
          }
        }
        break;
      case "clipboard-manager":
        if (!clipboard) return unavailable(full);
        switch (command) {
          case "read_text":
            return clipboard.readText();
          case "write_text":
            return clipboard.writeText(String(args.text ?? ""));
          case "write_html":
            return clipboard.writeText(String(args.altText ?? args.html ?? ""));
          case "clear":
            return clipboard.writeText("");
        }
        break;
      case "opener":
        if (command === "open_url") {
          openExternal(String(args.url));
          return Promise.resolve();
        }
        break;
      case "window-state":
        switch (command) {
          case "save_window_state": {
            try {
              windowStateFlags(args.flags, full);
            } catch (error) {
              return Promise.reject(error);
            }
            return host.request ? host.request({op: "windowStateSaveAll"}) : unavailable(full);
          }
          case "restore_state": {
            let flags: number | undefined;
            try {
              flags = windowStateFlags(args.flags, full);
            } catch (error) {
              return Promise.reject(error);
            }
            if (!host.request) return unavailable(full);
            return host.request({
              op: "windowState",
              label: String(args.label ?? targetLabel),
              action: "restore",
              ...(flags === undefined ? {} : {flags}),
            });
          }
          case "filename":
            return Promise.reject(
              "window-state|filename is not available: Strange Quark stores one file per window label",
            );
        }
        break;
      case "window":
        switch (command) {
          case "get_all_windows": return list();
          case "title": return windowAction("title");
          case "set_title": return windowAction({setTitle: String(args.value)});
          case "set_focus": return windowAction("focus");
          case "close": return windowAction("close");
          case "destroy": return windowAction("destroy");
        }
        break;
      case "webview":
        if (command === "create_webview_window" && host.request) {
          const options = args.options as Extract<WindowCommand, {op: "create"}>;
          if (!options.label || /[^\p{Alphabetic}\p{Number}_:/-]/u.test(options.label)) return Promise.reject("invalid window label");
          // Tauri accepts fractional logical pixels. The native host stores
          // the initial size in whole logical pixels.
          const size = (n: number | undefined) => n === undefined ? undefined : Math.round(n);
          return host.request({...options, op: "create", width: size(options.width), height: size(options.height)});
        }
        if (command === "get_all_webviews") return list().then(labels => labels.map(label => ({label, windowLabel: label})));
        if (command === "set_webview_zoom" && host.request) return windowAction({setZoom: Number(args.value)});
        if (command === "set_webview_zoom" && targetLabel === label && host.setZoom) {
          host.setZoom(Number(args.value));
          return Promise.resolve();
        }
        break;
      case "updater":
        return updaterPlugin(command, args);
      case "process":
        if (command === "restart" && host.relaunch) {
          host.relaunch();
          return new Promise(() => {});
        }
        if (command === "exit" && host.exit) {
          host.exit(Number(args.code ?? 0));
          return new Promise(() => {});
        }
        break;
    }
    return unavailable(full);
  };

  const invoke = (command: string, args: unknown = {}, _options?: unknown): Promise<unknown> => {
    const record = (args ?? {}) as Record<string, unknown>;
    const match = /^plugin:([^|]+)\|(.+)$/.exec(command);
    if (match) return plugin(match[1]!, match[2]!, record);
    try {
      return transport.invoke(command, record);
    } catch (error) {
      return Promise.reject(error);
    }
  };

  const convertFileSrc = (filePath: string, protocol = "asset"): string => {
    const path = encodeURIComponent(filePath);
    return isWindows(global) ? `http://${protocol}.localhost/${path}` : `${protocol}://localhost/${path}`;
  };

  const windows = isWindows(global);
  global.__TAURI_INTERNALS__ = {
    invoke,
    transformCallback,
    unregisterCallback,
    runCallback,
    callbacks,
    convertFileSrc,
    metadata: {
      currentWindow: { label },
      currentWebview: { windowLabel: label, label },
    },
    validateNotificationOptions,
    plugins: { path: { sep: windows ? "\\" : "/", delimiter: windows ? ";" : ":" } },
  };
  global.__TAURI_EVENT_PLUGIN_INTERNALS__ = {
    unregisterListener: (_event: string, eventId: number) => unlisten(eventId),
  };
  global.isTauri = true;
}

/** Commands go to one native module; its events arrive through the native API. */
export function nativeTransport(global: object, module: string): TauriTransport {
  const api = (global as Record<symbol, NativeApi | undefined>)[NATIVE_API];
  if (!api) {
    const missing = () => Promise.reject(`native module "${module}" is not available: this runtime has no native modules`);
    return { invoke: missing, listen: () => () => {} };
  }
  return {
    invoke: (command, args) => api.invoke(module, command, args),
    listen: (event, deliver) => api.listen(event, deliver),
  };
}

/** Host operations backed by the native API's window object, when present. */
export function nativeHost(global: object): TauriHost {
  const api = (global as Record<symbol, NativeApi | undefined>)[NATIVE_API];
  if (!api) return {};
  return {
    get globalShortcut() { return api.globalShortcut; },
    get tray() { return api.tray; },
    get activation() { return api.activation; },
    label: api.window.label,
    request: api.window.request,
    updater: api.updater,
    setZoom: factor => api.window.setZoom(factor),
    relaunch: () => api.window.relaunch(),
    exit: code => api.window.exit(code),
  };
}

export type FixtureHandler = (args: Record<string, unknown>) => unknown;

export interface FixtureTransport extends TauriTransport {
  /** Deliver a backend event to frontend listeners, as the backend would. */
  emit(event: string, payload: unknown): void;
}

/**
 * Canned replies for running a frontend with no backend. A command without a
 * handler resolves with `undefined`; a handler that throws rejects the call.
 */
export function fixtureTransport(handlers: Record<string, FixtureHandler | unknown> = {}): FixtureTransport {
  const events = new Map<string, Set<(payload: unknown) => void>>();
  return {
    invoke(command, args) {
      if (!Object.hasOwn(handlers, command)) return Promise.resolve(undefined);
      const handler = handlers[command];
      try {
        return Promise.resolve(typeof handler === "function" ? (handler as FixtureHandler)(args) : handler);
      } catch (error) {
        return Promise.reject(error);
      }
    },
    listen(event, deliver) {
      let set = events.get(event);
      if (!set) events.set(event, (set = new Set()));
      set.add(deliver);
      return () => void set.delete(deliver);
    },
    emit(event, payload) {
      for (const deliver of [...(events.get(event) ?? [])]) deliver(payload);
    },
  };
}

/** Configuration `squark build` and `squark dev` write before the classic script. */
export interface TauriConfig {
  /** The native module app commands go to. */
  module?: string;
  /** Use `globalThis.__STRANGE_QUARK_TAURI_FIXTURE__` replies instead of native modules. */
  fixture?: boolean;
  label?: string;
}

/** Entry point of the classic script: read the injected config and install. */
export function installTauriFromConfig(global: ShimGlobal & Record<string, unknown>): void {
  const config = (global.__STRANGE_QUARK_TAURI__ ?? {}) as TauriConfig;
  let transport: TauriTransport;
  if (config.fixture) {
    const fixture = fixtureTransport((global.__STRANGE_QUARK_TAURI_FIXTURE__ ?? {}) as Record<string, unknown>);
    global.__STRANGE_QUARK_TAURI_EMIT__ = fixture.emit;
    transport = fixture;
  } else {
    transport = nativeTransport(global, config.module ?? "app");
  }
  const host = nativeHost(global);
  if (config.fixture && host.request) {
    // Fixture replies use their own event source. Labeled window events still
    // arrive through the document's native event sink.
    host.listen = nativeTransport(global, config.module ?? "app").listen;
  }
  installTauri(global, { transport, host, label: config.label });
}
