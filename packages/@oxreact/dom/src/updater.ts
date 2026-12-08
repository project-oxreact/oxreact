// SPDX-License-Identifier: MIT

import { DOMException } from "./events.js";

export interface UpdateInfo {
  readonly handle: number;
  readonly currentVersion: string;
  readonly version: string;
  /** Unsigned publication date from the manifest; render as plain text only. */
  readonly pubDate?: string;
  /** Unsigned release notes from the manifest; render as plain text only. */
  readonly notes?: string;
  readonly size: number;
}

export type UpdateProgress =
  | { readonly event: "started"; readonly contentLength?: number }
  | { readonly event: "progress"; readonly chunkLength: number; readonly downloaded: number; readonly total?: number }
  | { readonly event: "finished" };

export interface UpdateCheckOptions {
  timeoutMs?: number;
  headers?: Record<string, string> | readonly (readonly [string, string])[];
}

export interface UpdateInstallOptions {
  relaunch?: boolean;
}

export interface UpdateHandle extends UpdateInfo {
  download(onProgress?: (event: UpdateProgress) => void): Promise<void>;
  install(options?: UpdateInstallOptions): Promise<void>;
  downloadAndInstall(
    onProgress?: (event: UpdateProgress) => void,
    options?: UpdateInstallOptions,
  ): Promise<void>;
  close(): Promise<void>;
}

export interface UpdaterApi {
  check(options?: UpdateCheckOptions): Promise<UpdateHandle | null>;
  download(
    handleOrOnProgress?: number | ((event: UpdateProgress) => void),
    onProgress?: (event: UpdateProgress) => void,
  ): Promise<void>;
  install(
    handleOrOptions?: number | UpdateInstallOptions,
    options?: UpdateInstallOptions,
  ): Promise<void>;
  downloadAndInstall(
    handleOrOnProgress?: number | ((event: UpdateProgress) => void),
    onProgressOrOptions?: ((event: UpdateProgress) => void) | UpdateInstallOptions,
    options?: UpdateInstallOptions,
  ): Promise<void>;
  close(handle?: number): Promise<void>;
}

export interface UpdaterHostBindings {
  updaterCheck(request: number, timeoutMs: number | null, headers: [string, string][]): void;
  updaterDownload(request: number, handle: number): void;
  updaterInstall(request: number, handle: number, relaunch: boolean): void;
  updaterClose(request: number, handle: number): void;
}

type RequestRunner = <T>(send: (id: number) => void) => Promise<T>;
type ProgressListener = (event: UpdateProgress) => void;

const updaters = new WeakMap<object, UpdaterApi>();
const progressListeners = new WeakMap<object, Map<number, ProgressListener>>();
const reporters = new WeakMap<object, (error: unknown) => void>();

function normalizeHeaders(headers: UpdateCheckOptions["headers"]): [string, string][] {
  if (headers === undefined) return [];
  if (Array.isArray(headers)) {
    return headers.map(entry => {
      if (!Array.isArray(entry) || entry.length !== 2) {
        throw new TypeError("Updater header entries must be [name, value] pairs");
      }
      return [String(entry[0]), String(entry[1])];
    });
  }
  if (headers === null || typeof headers !== "object") {
    throw new TypeError("Updater headers must be an object or [name, value] array");
  }
  return Object.entries(headers).map(([name, value]) => [String(name), String(value)]);
}

function normalizeTimeout(timeoutMs: number | undefined): number | null {
  if (timeoutMs === undefined) return null;
  const value = Number(timeoutMs);
  if (!Number.isFinite(value) || value <= 0) {
    throw new RangeError("Updater timeoutMs must be a positive finite number");
  }
  return Math.floor(value);
}

function assertHandle(handle: number | undefined): number {
  if (handle === undefined) {
    throw new DOMException("No pending update; call updater.check() first", "InvalidStateError");
  }
  if (!Number.isSafeInteger(handle) || handle <= 0) {
    throw new RangeError("Invalid updater handle");
  }
  return handle;
}

/** Called by installPlatform when the pack configures an updater. */
export function registerUpdater(
  global: object,
  request: RequestRunner,
  host: UpdaterHostBindings,
  report?: (error: unknown) => void,
): void {
  const listeners = new Map<number, ProgressListener>();
  progressListeners.set(global, listeners);
  if (report !== undefined) reporters.set(global, report);

  let latestHandle: number | undefined;

  const downloadHandle = (handle: number, onProgress?: ProgressListener): Promise<void> => {
    let validHandle: number;
    try {
      validHandle = assertHandle(handle);
    } catch (error) {
      return Promise.reject(error);
    }
    if (onProgress !== undefined && typeof onProgress !== "function") {
      return Promise.reject(new TypeError("Updater progress callback must be a function"));
    }
    let requestId = 0;
    return request<void>(id => {
      requestId = id;
      if (onProgress !== undefined) listeners.set(id, onProgress);
      host.updaterDownload(id, validHandle);
    }).finally(() => {
      if (requestId !== 0) listeners.delete(requestId);
    });
  };

  const installHandle = (handle: number, options?: UpdateInstallOptions): Promise<void> => {
    let validHandle: number;
    try {
      validHandle = assertHandle(handle);
    } catch (error) {
      return Promise.reject(error);
    }
    const relaunch = options?.relaunch ?? true;
    return request<void>(id => host.updaterInstall(id, validHandle, Boolean(relaunch))).then(() => {
      if (latestHandle === validHandle) latestHandle = undefined;
    });
  };

  const closeHandle = (handle: number): Promise<void> => {
    let validHandle: number;
    try {
      validHandle = assertHandle(handle);
    } catch (error) {
      return Promise.reject(error);
    }
    return request<void>(id => host.updaterClose(id, validHandle)).then(() => {
      if (latestHandle === validHandle) latestHandle = undefined;
    });
  };

  const makeHandle = (raw: UpdateInfo): UpdateHandle => {
    const info: UpdateInfo = {
      handle: raw.handle,
      currentVersion: raw.currentVersion,
      version: raw.version,
      ...(raw.pubDate !== undefined ? { pubDate: raw.pubDate } : {}),
      ...(raw.notes !== undefined ? { notes: raw.notes } : {}),
      size: raw.size,
    };
    return Object.freeze({
      ...info,
      download: (onProgress?: ProgressListener) => downloadHandle(info.handle, onProgress),
      install: (options?: UpdateInstallOptions) => installHandle(info.handle, options),
      downloadAndInstall: async (onProgress?: ProgressListener, options?: UpdateInstallOptions) => {
        await downloadHandle(info.handle, onProgress);
        await installHandle(info.handle, options);
      },
      close: () => closeHandle(info.handle),
    });
  };

  const api: UpdaterApi = Object.freeze({
    async check(options?: UpdateCheckOptions): Promise<UpdateHandle | null> {
      const timeoutMs = normalizeTimeout(options?.timeoutMs);
      const headers = normalizeHeaders(options?.headers);
      const raw = await request<UpdateInfo | null>(id => host.updaterCheck(id, timeoutMs, headers));
      if (raw === null || raw === undefined) return null;
      latestHandle = raw.handle;
      return makeHandle(raw);
    },
    download(
      handleOrOnProgress?: number | ProgressListener,
      onProgress?: ProgressListener,
    ): Promise<void> {
      if (typeof handleOrOnProgress === "number") {
        return downloadHandle(handleOrOnProgress, onProgress);
      }
      if (latestHandle === undefined) {
        return Promise.reject(
          new DOMException("No pending update; call updater.check() first", "InvalidStateError"),
        );
      }
      return downloadHandle(latestHandle, handleOrOnProgress);
    },
    install(
      handleOrOptions?: number | UpdateInstallOptions,
      options?: UpdateInstallOptions,
    ): Promise<void> {
      if (typeof handleOrOptions === "number") {
        return installHandle(handleOrOptions, options);
      }
      if (latestHandle === undefined) {
        return Promise.reject(
          new DOMException("No pending update; call updater.check() first", "InvalidStateError"),
        );
      }
      return installHandle(latestHandle, handleOrOptions);
    },
    async downloadAndInstall(
      handleOrOnProgress?: number | ProgressListener,
      onProgressOrOptions?: ProgressListener | UpdateInstallOptions,
      options?: UpdateInstallOptions,
    ): Promise<void> {
      if (typeof handleOrOnProgress === "number") {
        await downloadHandle(handleOrOnProgress, onProgressOrOptions as ProgressListener | undefined);
        await installHandle(handleOrOnProgress, options);
        return;
      }
      if (latestHandle === undefined) {
        throw new DOMException("No pending update; call updater.check() first", "InvalidStateError");
      }
      const handle = latestHandle;
      await downloadHandle(handle, handleOrOnProgress);
      await installHandle(handle, onProgressOrOptions as UpdateInstallOptions | undefined);
    },
    close(handle?: number): Promise<void> {
      const target = handle ?? latestHandle;
      if (target === undefined) return Promise.resolve();
      return closeHandle(target);
    },
  });

  updaters.set(global, api);
}

/** Used by installNative to attach NATIVE_API.updater only when configured. */
export function getRegisteredUpdater(global: object): UpdaterApi | undefined {
  return updaters.get(global);
}

/** Dispatches a host streaming progress event to the active download callback. */
export function dispatchUpdaterEvent(global: object, requestId: number, event: UpdateProgress): void {
  const listener = progressListeners.get(global)?.get(requestId);
  if (listener === undefined) return;
  try {
    listener(Object.freeze({ ...event }));
  } catch (error) {
    reporters.get(global)?.(error);
  }
}
