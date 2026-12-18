// SPDX-License-Identifier: MIT
import { installWorkerGlobal } from "./worker-global.js";

export function boot(host, url, name, module) {
  const { encode, decode } = codec(host);
  const blob = scriptBlobs(host);
  const tasks = [];
  let deadline = null;
  let rejection;
  const { send, notify, load } = host;
  host.workerPost = (message, transfer) => send(encode(message, transfer));
  host.cloneMessage = (message, transfer) => decode(encode(message, transfer));
  host.postTask = callback => { tasks.push(callback); };
  host.armTimer = time => { deadline = time; };
  host.queueMicrotask = globalThis.queueMicrotask;
  host.setRejectionDispatcher = callback => { rejection = callback; };
  host.loadScript = href => {
    const source = blob(href);
    return source === undefined ? load(href) ?? undefined : [href, source];
  };
  const reported = new WeakSet();
  host.workerReport = error => {
    let message = "Uncaught";
    let file = url, line = 0, column = 0;
    try { message += " " + String(error); } catch {}
    try {
      const match = /(?:^|[ (])((?:https?:\/\/|blob:|\/)[^\n]*?):(\d+)(?::(\d+))?\)?(?:\n|$)/m.exec(error.stack);
      if (match) {
        file = match[1].startsWith("/") ? "http://oxreact.invalid" + match[1] : match[1];
        line = Number(match[2]);
        column = Number(match[3] ?? 0);
      }
    } catch {}
    if (callbacks.report(error, file, line, column, message)) notify(message, file, line, column);
  };

  // The shared installer decorates WebAssembly.compile and .instantiate
  // unconditionally. Supply an empty namespace only during trusted setup,
  // then restore absence before any application code can observe it.
  const noWasm = !("WebAssembly" in globalThis);
  if (noWasm) Object.defineProperty(globalThis, "WebAssembly", {value: Object.create(null), configurable: true});
  let callbacks;
  try {
    callbacks = installWorkerGlobal(globalThis, host, {url, name, module});
  } finally {
    if (noWasm) delete globalThis.WebAssembly;
  }
  // QuickJS installs an own "global" tag that hides the worker prototype.
  delete globalThis[Symbol.toStringTag];
  const { timing } = callbacks;
  let frameTime = null, frameDue = null;
  let ready = !module;
  let lastTimer = false;
  const packets = [];

  return {
    error: host.workerReport,
    entry(promise) {
      promise.then(() => { ready = true; }, error => {
        ready = true;
        host.workerReport(error);
      });
    },
    ready: () => ready,
    message(text) {
      let data;
      try { data = decode(text); }
      catch { callbacks.messageError(); return; }
      callbacks.message(data);
    },
    rejection(promise, reason, handled) {
      if (handled && !reported.delete(promise)) return;
      if (!handled) reported.add(promise);
      let text = "Uncaught (in promise)";
      try { text += " " + String(reason); } catch {}
      rejection(handled ? "rejectionhandled" : "unhandledrejection", promise, reason, text);
    },
    network() {
      host.beginDelivery();
      for (const packet of host.networkDrain()) packets.push(packet);
    },
    // One callback per turn so the host performs a microtask checkpoint.
    task() {
      const now = host.now();
      if (frameTime === null && timing.hasAnimationCallbacks()) {
        frameDue ??= now + 1000 / 60;
        if (frameDue <= now) {
          timing.beginFrame();
          frameTime = now;
          frameDue = null;
        }
      }
      if (frameTime !== null) {
        const callback = timing.nextAnimation();
        if (callback) { callback(frameTime); return; }
        frameTime = null;
      }
      if (packets.length) callbacks.network(packets.shift());
      else if (deadline !== null && deadline <= now && (!tasks.length || !lastTimer)) {
        lastTimer = true;
        timing.fireTimer();
      } else if (tasks.length) {
        lastTimer = false;
        const callback = tasks.shift();
        callback();
      } else {
        timing.beginIdle(now + 4);
        const idle = timing.nextIdle();
        if (idle) idle();
      }
    },
    wake() {
      if (tasks.length || packets.length || frameTime !== null) return 0;
      const now = host.now();
      if (timing.hasAnimationCallbacks()) frameDue ??= now + 1000 / 60;
      else frameDue = null;
      const next = Math.min(deadline ?? Infinity, frameDue ?? Infinity, timing.idleWakeup() ?? Infinity);
      return next === Infinity ? null : Math.max(0, next - now);
    },
  };
}
