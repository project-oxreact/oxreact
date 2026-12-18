// SPDX-License-Identifier: MIT
// Private entry point. The Rust side roots only the returned callbacks.
import { installDecimal } from "./decimal.js";
import * as dom from "./index.js";
import { Journal } from "./journal.js";

// A realm-local structured clone for MessageChannel, history and performance.
// Keep the object graph, including shared backing stores and cyclic collections.
function cloneMessage(value, transfers = []) {
  const seen = new Map();
  const detach = new Set();
  const fail = () => { throw new dom.DOMException("Cannot clone this value", "DataCloneError"); };
  for (const buffer of transfers) {
    if (!(buffer instanceof ArrayBuffer) || buffer.detached || detach.has(buffer)) fail();
    detach.add(buffer);
  }
  function copy(input) {
    if (typeof input === "symbol" || typeof input === "function") fail();
    if (input === null || typeof input !== "object") return input;
    if (seen.has(input)) return seen.get(input);
    let result;
    if (input instanceof ArrayBuffer) {
      if (input.detached) fail();
      result = input.slice(0);
    } else if (ArrayBuffer.isView(input)) {
      const buffer = copy(input.buffer);
      result = input instanceof DataView
        ? new DataView(buffer, input.byteOffset, input.byteLength)
        : new input.constructor(buffer, input.byteOffset, input.length);
    } else if (input instanceof Date) result = new Date(input.getTime());
    else if (input instanceof RegExp) result = new RegExp(input.source, input.flags);
    else if (input instanceof Map) {
      result = new Map();
      seen.set(input, result);
      for (const [key, item] of input) result.set(copy(key), copy(item));
    } else if (input instanceof Set) {
      result = new Set();
      seen.set(input, result);
      for (const item of input) result.add(copy(item));
    } else if (input instanceof Error) {
      result = new Error(input.message);
      result.name = input.name;
      result.stack = input.stack;
      seen.set(input, result);
      if ("cause" in input) result.cause = copy(input.cause);
    } else {
      if (input instanceof dom.Node || input instanceof MessagePort ||
          (!Array.isArray(input) && Object.prototype.toString.call(input) !== "[object Object]")) fail();
      result = Array.isArray(input) ? new Array(input.length) : {};
      seen.set(input, result);
      for (const key of Object.keys(input)) {
        Object.defineProperty(result, key, {
          value: copy(input[key]), enumerable: true, writable: true, configurable: true,
        });
      }
    }
    seen.set(input, result);
    return result;
  }
  const result = copy(value);
  for (const buffer of detach) ArrayBuffer.prototype.transfer.call(buffer);
  return result;
}

// QuickJS-ng supplies the frames separately from the error heading. Keep
// user-written stack strings intact and avoid re-entering a message getter.
function installErrors(host) {
  const apply = Reflect.apply;
  const stack = Object.getOwnPropertyDescriptor(Error.prototype, "stack");
  const describe = Error.prototype.toString;
  let formatting = false;
  if (stack?.configurable && stack.get && stack.set) {
    Object.defineProperty(Error.prototype, "stack", {
      ...stack,
      get() {
        const frames = apply(stack.get, this, []);
        if (formatting || typeof frames !== "string" || !frames.startsWith("    at ")) return frames;
        try {
          formatting = true;
          return apply(describe, this, []) + "\n" + frames;
        } catch { return frames; }
        finally { formatting = false; }
      },
    });
  }

  // Like the V8 callListener binding, report errors to the document. A
  // second exception from a user console override must not escape dispatch.
  const log = host.logError;
  host.callListener = (callback, receiver, event) => {
    try { apply(callback, receiver, [event]); }
    catch (error) {
      try { host.reportScriptError(error); }
      catch (secondary) {
        try { log(String(secondary?.stack ?? secondary)); }
        catch { log("Exception while reporting a listener failure"); }
      }
    }
  };
}

export function start(id, quirks, batches, url, links) {
  const host = globalThis.__oxreact;
  installErrors(host);
  const tasks = [];
  let timer = null, dispatchRejection;
  host.setRejectionDispatcher = callback => { dispatchRejection = callback; };
  host.queueMicrotask = globalThis.queueMicrotask;
  host.postTask = (callback, afterMicrotasks) => {
    if (typeof callback !== "function") throw new TypeError("postTask requires a callback");
    tasks.push({ callback, afterMicrotasks });
  };
  host.armTimer = deadline => { timer = deadline; };
  host.cloneMessage = cloneMessage;
  const document = dom.bootstrapDocument(new Journal(host.flush), id, quirks, batches);
  dom.installDOM(globalThis, document, { url });
  dom.installDocumentBindings(globalThis, document, host);
  dom.installCSSOM(document, host, links);
  const scroll = dom.installScroll(globalThis, document);
  const media = dom.installMedia(globalThis, host);
  const observers = dom.installObservers(globalThis, host);
  host.bindInput(dom.installInput(document, host));
  const timing = dom.installTiming(globalThis, host);
  dom.installNavigation(globalThis, document, host);
  const network = host.networkDrain ? dom.installNetworking(globalThis, document, host) : undefined;
  dom.installConsole(globalThis, host);
  if (network) dom.installFiles(globalThis, host);
  if (host.cryptoDigest) dom.installCrypto(globalThis, host);
  if (network) dom.installFormData(globalThis, host);
  dom.installCSSNamespace(globalThis, host);
  const drainIndexedDB = host.idbRead ? dom.installIndexedDB(globalThis, host) : undefined;
  const platform = dom.installPlatform(globalThis, document, host);
  installDecimal(globalThis, host);
  const dispatchWorker = dom.installWorkers(globalThis, document, host);
  const native = dom.installNative(globalThis, host);
  const fonts = dom.installFonts(globalThis, document, host);
  dom.installCanvas(globalThis, document, host);
  host.bindDelivery(dom, document, { scroll, media, observers, fonts, network, native, platform });

  const reported = new WeakSet();
  let lastTimer = false, lastWorker = false;
  return {
    finish: () => dom.finishDocumentStartup(document),
    resize: () => dom.notifyWindowResize(globalThis),
    flush: () => dom.flushDocument(document),
    deliver() {
      dom.flushDocument(document);
      host.deliver();
      dom.runFocusFixup(document);
    },
    rejection(promise, reason, handled) {
      if (handled && !reported.delete(promise)) return;
      if (!handled) reported.add(promise);
      let text = "Uncaught (in promise)";
      try { text += " " + String(reason); } catch {}
      dispatchRejection(handled ? "rejectionhandled" : "unhandledrejection", promise, reason, text);
    },
    task() {
      const due = timer !== null && timer <= host.now();
      if (dispatchWorker && (!lastWorker || !(due || tasks.length)) && host.workerTask(dispatchWorker)) {
        lastWorker = true;
        return true;
      }
      lastWorker = false;
      if (due && (!lastTimer || !tasks.length)) {
        lastTimer = true;
        timing.fireTimer();
      } else if (tasks.length) {
        lastTimer = false;
        const { callback, afterMicrotasks } = tasks.shift();
        callback();
        if (typeof afterMicrotasks === "function") return afterMicrotasks;
      } else return false;
      return true;
    },
    wake() {
      if (tasks.length || timing.hasAnimationCallbacks()) return 0;
      const deadline = Math.min(timer ?? Infinity, timing.idleWakeup() ?? Infinity);
      const wait = Math.min(host.workerWake?.() ?? Infinity, Math.max(0, deadline - host.now()));
      return wait === Infinity ? null : wait;
    },
    beginFrame() {
      timing.beginFrame();
      return host.now();
    },
    animation(time) {
      const callback = timing.nextAnimation();
      if (!callback) return false;
      callback(time);
      return true;
    },
    beginIdle: () => timing.beginIdle(host.now() + 4),
    idle() {
      const callback = timing.nextIdle();
      if (!callback) return false;
      callback();
      return true;
    },
    shutdown() {
      host.workerShutdown?.();
      dom.dispatchWindowState(document, false, false);
      globalThis.dispatchEvent(new dom.Event("pagehide"));
      globalThis.dispatchEvent(new dom.Event("unload"));
      drainIndexedDB?.();
      if (network && host.storageFlush && !network.flushLocalStorage()) throw new Error("localStorage flush failed");
      tasks.length = 0;
    },
  };
}
