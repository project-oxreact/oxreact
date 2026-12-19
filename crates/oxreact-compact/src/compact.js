// SPDX-License-Identifier: MIT
// Private entry point. The Rust side roots only the returned callbacks.
import { installDecimal } from "./decimal.js";
import * as dom from "./index.js";
import { reflectedEvent } from "./handlers.js";
import { Journal } from "./journal.js";

// A realm-local structured clone for MessageChannel, history and performance.
// Keep the object graph, including shared backing stores and cyclic collections.
const tagOf = Function.call.bind(Object.prototype.toString);
const arrayBufferLength = Function.call.bind(Object.getOwnPropertyDescriptor(ArrayBuffer.prototype, "byteLength").get);
function isBuffer(value) {
  try { arrayBufferLength(value); return true; } catch { return false; }
}
const views = new Map([Int8Array, Uint8Array, Uint8ClampedArray, Int16Array, Uint16Array,
  Int32Array, Uint32Array, Float32Array, Float64Array, BigInt64Array, BigUint64Array]
  .map(type => ["[object " + type.name + "]", type]));

function cloneMessage(value, transfers = []) {
  const seen = new Map();
  const detach = new Set();
  const fail = () => { throw new dom.DOMException("Cannot clone this value", "DataCloneError"); };
  for (const buffer of transfers) {
    if (!isBuffer(buffer) || buffer.detached || detach.has(buffer)) fail();
    detach.add(buffer);
  }
  function copy(input) {
    if (typeof input === "symbol" || typeof input === "function") fail();
    if (input === null || typeof input !== "object") return input;
    if (seen.has(input)) return seen.get(input);
    let result;
    if (isBuffer(input)) {
      if (input.detached) fail();
      result = new ArrayBuffer(arrayBufferLength(input));
      new Uint8Array(result).set(new Uint8Array(input));
    } else if (ArrayBuffer.isView(input)) {
      const buffer = copy(input.buffer);
      result = tagOf(input) === "[object DataView]"
        ? new DataView(buffer, input.byteOffset, input.byteLength)
        : new (views.get(tagOf(input)))(buffer, input.byteOffset, input.length);
    } else if (tagOf(input) === "[object Date]") result = new Date(input.getTime());
    else if (tagOf(input) === "[object RegExp]") result = new RegExp(input.source, input.flags);
    else if (tagOf(input) === "[object Map]") {
      result = new Map();
      seen.set(input, result);
      for (const [key, item] of input) result.set(copy(key), copy(item));
    } else if (tagOf(input) === "[object Set]") {
      result = new Set();
      seen.set(input, result);
      for (const item of input) result.add(copy(item));
    } else if (tagOf(input) === "[object Error]") {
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

// A browsing context keeps one external WindowProxy across navigations.
// Opaque contexts have no reachable inner global, including through reflection.
function browsingContext(parent) {
  let inner;
  function current() {
    if (!inner) throw new dom.DOMException("Blocked access to a cross-origin frame", "SecurityError");
    return inner;
  }
  const view = new Proxy(Object.create(null), {
    get(_, key) {
      if (!inner) {
        if (key === "window" || key === "self" || key === "frames") return view;
        if (key === "parent") return parent;
        if (key === "top") return parent.top;
        if (key === "length") return 0;
        if (key === "closed") return false;
      }
      return Reflect.get(current(), key);
    },
    set: (_, key, value) => Reflect.set(current(), key, value),
    has: (_, key) => Reflect.has(current(), key),
    ownKeys: () => Reflect.ownKeys(current()),
    getOwnPropertyDescriptor(_, key) {
      const d = Reflect.getOwnPropertyDescriptor(current(), key);
      return d && { ...d, configurable: true };
    },
    defineProperty: (_, key, desc) => Reflect.defineProperty(current(), key, desc),
    deleteProperty: (_, key) => Reflect.deleteProperty(current(), key),
    getPrototypeOf: () => inner ? Reflect.getPrototypeOf(inner) : null,
    setPrototypeOf: (_, proto) => Reflect.setPrototypeOf(current(), proto),
    preventExtensions: () => false,
  });
  return { view, select(global) { inner = global; } };
}

// QuickJS runs jobs for all contexts on a single runtime queue. Its native
// promise hook only brackets thenable resolution, not reaction callbacks.
// Retain the entered window for child callbacks without introducing a job
// or another promise, and discard callbacks queued by a retired document.
const enqueueMicrotask = globalThis.queueMicrotask;
const then = Promise.prototype.then;
const apply = Reflect.apply;

export function start(id, quirks, batches, url, links, frame, raw = globalThis) {
  const opaque = frame?.opaque;
  const view = frame && !opaque ? frame.slot.view : raw;
  if (frame) {
    frame.slot.select(opaque ? null : raw);
    raw.globalThis = view;
  }
  const group = frame?.group ?? { active: view, windows: new WeakMap(), reporters: new WeakMap() };
  const enter = () => { group.active = view; };
  let live = true;
  let retired = false;
  function entered(callback) {
    if (typeof callback !== "function") return callback;
    return function (...args) {
      if (!live) return;
      const previous = group.active;
      enter();
      try { return apply(callback, this, args); }
      finally { group.active = previous; }
    };
  }
  const host = raw.__oxreact;
  // A reference saved before navigation can outlive the native document.
  // Guard the callee, including the initial about:blank realm on reuse.
  if (frame) {
    for (const key of Object.keys(host)) {
      const binding = host[key];
      if (typeof binding !== "function") continue;
      host[key] = function (...args) {
        if (retired) throw new TypeError("Frame document has been removed");
        return apply(binding, this, args);
      };
    }
  }
  const { createFrame, removeFrame } = host;
  delete host.createFrame;
  delete host.removeFrame;
  if (frame) {
    host.flushParents = frame.flushParents;
    for (const name of ["runClassicScript", "runFrameModule"]) {
      host[name] = entered(host[name]);
    }
    const methods = {
      then(fulfilled, rejected) {
        return apply(then, this, [entered(fulfilled), entered(rejected)]);
      },
    };
    Object.defineProperty(Promise.prototype, "then", { value: methods.then });
  }
  installErrors(host);
  const tasks = [];
  // Like realm::TaskQueue, compare the first posted task's ready time with
  // the head timer's deadline. Equal clock readings use enqueue order, and
  // rearming an unchanged deadline must preserve its place in that order.
  let order = 0, timer = null, timerOrder, dispatchRejection;
  host.setRejectionDispatcher = callback => { dispatchRejection = callback; };
  function invoke(callback, ...args) {
    try { callback(...args); return true; }
    catch (error) {
      if (live) host.reportScriptError(error);
      return false;
    }
  }
  host.queueMicrotask = frame ? callback => {
    if (typeof callback !== "function") throw new TypeError("queueMicrotask requires a callback");
    enqueueMicrotask(entered(() => invoke(callback)));
  } : enqueueMicrotask;
  host.postTask = (callback, afterMicrotasks) => {
    if (typeof callback !== "function") throw new TypeError("postTask requires a callback");
    tasks.push({ callback, afterMicrotasks, ready: host.now(), order: order++ });
  };
  host.armTimer = deadline => {
    if (timer === deadline) return;
    timer = deadline;
    if (timer !== null) timerOrder = order++;
  };
  host.cloneMessage = cloneMessage;
  const document = dom.bootstrapDocument(new Journal(host.flush), id, quirks, batches);
  dom.installDOM(view, document, frame ? {
    url, fallbackBase: frame.base, parent: frame.parent, top: frame.parent.top, frameElement: frame.element,
  } : { url });
  reflectedEvent(view, "resize");
  dom.installDocumentBindings(globalThis, document, host);
  dom.installCSSOM(document, host, links);
  const scroll = dom.installScroll(globalThis, document);
  const media = dom.installMedia(globalThis, host);
  // An observer can be constructed in one frame with a callback created
  // in another. Its exception belongs to the callback's global, even if
  // the thrown value came from a third frame.
  const prototype = raw.Function.prototype;
  const report = error => { if (live) host.reportScriptError(error); };
  group.reporters.set(prototype, report);
  const observers = dom.installObservers(globalThis, host, (callback, error) => {
    let handler;
    try {
      let proto = Object.getPrototypeOf(callback);
      for (let depth = 0; proto && depth < 16; depth++) {
        handler = group.reporters.get(proto);
        if (handler) break;
        proto = Object.getPrototypeOf(proto);
      }
    } catch { /* a proxy can reject prototype lookups */ }
    (handler ?? report)(error);
  });
  const deliverResize = observers.deliverResize;
  observers.deliverResize = entries => {
    deliverResize(entries);
    // Promise jobs from this broadcast can invalidate layout before the
    // next depth is gathered. A callback may also detach its own context.
    if (live) host.microtaskCheckpoint();
  };
  let resizeSkipped = false;
  observers.reportResizeLoopError = () => {
    resizeSkipped = true;
    const message = "ResizeObserver loop completed with undelivered notifications.";
    host.reportScriptError(new Error(message), "", 0, 0, message);
    if (live) host.microtaskCheckpoint();
  };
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

  const slots = new Map();
  const flushParents = () => {
    frame?.flushParents();
    dom.flushDocument(document);
  };
  function attach(node, element, base, url, quirks, opaque, reuse) {
    if (!live) throw new TypeError("Detached frame owner");
    const slot = slots.get(node) ?? browsingContext(view);
    flushParents();
    const content = createFrame(node, {element, base, url, quirks, opaque, reuse, slot, group, parent: view, flushParents});
    // A refused attachment never reaches detach. Publish only after the
    // child acquired a slot and bootstrapped successfully.
    slots.set(node, slot);
    return content;
  }
  function detach(node) {
    slots.delete(node);
    removeFrame(node);
  }

  if (!opaque) {
    const dispatch = dom.installFrameMessaging(view, document, host, (target, origin, data, transfers) => {
      const receiver = group.windows.get(target);
      if (receiver === undefined) throw new TypeError("postMessage requires a Window receiver");
      const source = group.active;
      if (!group.windows.get(source)?.live()) return;
      // A saved WindowProxy remains a valid target after removal. Serialize
      // the message and transfers synchronously, but never deliver them.
      if (receiver === null) cloneMessage(data, transfers);
      else receiver.enqueue(source, origin, data, transfers);
    });
    // Serialize synchronously into the receiving realm. Getters may cause a
    // navigation. Delivery belongs to this generation, never its successor.
    const origin = view.origin;
    group.windows.set(view, {
      live: () => live,
      enqueue(source, target, data, transfers) {
        const copy = cloneMessage(data, transfers);
        if (!live || (target !== "*" && target !== "/" && target !== origin)) return;
        host.postTask(() => { if (live) dispatch("message", copy, origin, source); });
      },
    });
    dom.installFrames(view, document, attach, detach, frame ? host.frameDimension : undefined);
  }
  let content;
  if (frame) {
    content = { window: frame.slot.view };
    if (url === "about:blank" || url === "about:blank#blocked") dom.finishDocumentStartup(document);
    else if (!opaque) content.write = dom.frameWriter(document);
  }

  function close() {
    if (!live) return;
    live = false;
    if (!opaque) group.windows.set(view, null);
    group.reporters.delete(prototype);
    tasks.length = 0;
    slots.clear();
    host.workerShutdown?.();
    drainIndexedDB?.();
    if (network && host.storageFlush && !network.flushLocalStorage()) throw new Error("localStorage flush failed");
  }
  let lastWorker = false;
  return {
    document, content, restart: start, enter,
    captures: host.capturesPointer,
    boundary(target, related, fields) {
      host.dispatchInput({
        id: 0, target, related, time: host.now(), type: "pointermove", cancelable: false,
        fields: { ...fields,
          pointerType: "mouse", isPrimary: true, samples: [], button: -1, boundaryUpdate: true },
      });
    },
    focused: () => dom.focusedFrameDocument(document),
    retire() {
      try {
        try { dom.retireFrameDocument(document); }
        finally { close(); }
      } finally {
        retired = true;
        // Pending async continuations can still reference their old global.
        // Sever its links to the parent and any replacement inner window.
        for (const key of ["window", "self", "globalThis", "top", "parent", "frameElement"]) {
          if (Object.getOwnPropertyDescriptor(raw, key)?.configurable) {
            Object.defineProperty(raw, key, {
              value: key === "frameElement" ? null : raw,
              writable: true, configurable: true, enumerable: true,
            });
          }
        }
      }
    },
    finish: () => dom.finishDocumentStartup(document),
    fullscreen: active => dom.dispatchFullscreenChange(document, active),
    resize(scale) {
      if (frame) raw.devicePixelRatio = scale;
      dom.notifyWindowResize(view);
    },
    flush: () => dom.flushDocument(document),
    deliver() {
      dom.flushDocument(document);
      // An input or network wake is not another render opportunity. Leave
      // the skipped sizes pending until the next animation snapshot.
      if (resizeSkipped) {
        // Keep servicing I/O even if a loop error handler changes layout
        // again. Re-entering layout delivery here would consume the next
        // frame's observations before its animation callbacks have run.
        host.beginDelivery();
        host.deliverStorage();
        if (native && host.deliverNative) host.deliverNative(native);
        if (platform && host.platformDrain) for (const reply of host.platformDrain()) platform(...reply);
        if (network) for (const packet of host.networkDrain()) network.dispatch(packet);
        return;
      }
      host.deliver();
      if (live) dom.runFocusFixup(document);
    },
    rejection(kind, promise, reason, text) {
      enter();
      return dispatchRejection(kind, promise, reason, text);
    },
    task() {
      const due = timer !== null && timer <= host.now();
      if (dispatchWorker && (!lastWorker || !(due || tasks.length)) && host.workerTask(dispatchWorker)) {
        lastWorker = true;
        return true;
      }
      lastWorker = false;
      const head = tasks.length ? tasks[0] : undefined;
      if (due && (!head || timer < head.ready || (timer === head.ready && timerOrder < head.order))) {
        timer = null;
        invoke(timing.fireTimer);
      } else if (head) {
        const { callback, afterMicrotasks } = tasks.shift();
        if (invoke(callback) && typeof afterMicrotasks === "function") {
          return () => { if (live) invoke(afterMicrotasks); };
        }
      } else return false;
      return true;
    },
    wake() {
      if (resizeSkipped || tasks.length || timing.hasAnimationCallbacks()) return 0;
      const deadline = Math.min(timer ?? Infinity, timing.idleWakeup() ?? Infinity);
      const wait = Math.min(host.workerWake?.() ?? Infinity, Math.max(0, deadline - host.now()));
      return wait === Infinity ? null : wait;
    },
    beginFrame() {
      resizeSkipped = false;
      timing.beginFrame();
    },
    animation(time) {
      const callback = timing.nextAnimation();
      if (!callback) return false;
      invoke(callback, time);
      return true;
    },
    beginIdle: () => timing.beginIdle(Math.min(host.now() + 4, timer ?? Infinity)),
    idle() {
      if (tasks.length || (timer !== null && timer <= host.now())) return false;
      const callback = timing.nextIdle();
      if (!callback) return false;
      invoke(callback);
      return true;
    },
    shutdown() {
      dom.dispatchWindowState(document, false, false);
      globalThis.dispatchEvent(new dom.Event("pagehide"));
      globalThis.dispatchEvent(new dom.Event("unload"));
      close();
    },
  };
}
