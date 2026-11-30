// SPDX-License-Identifier: MIT
// The lane's face toward the Rust test: start one suite, poll it, hand
// native interaction requests to the host and collect the results.

/* global createLane, data */
/* exported driver */
const driver = (() => {
  const state = { done: false, results: null, error: null, lane: null };
  const queue = [];
  const waiting = new Map();
  let nextRequest = 1;

  // jsdom's initial document is an empty <html><head></head><body></body>.
  function resetDocument() {
    for (const attribute of [...document.documentElement.attributes]) document.documentElement.removeAttribute(attribute.name);
    document.head.replaceChildren();
    document.body.replaceChildren();
    for (const name of ["__boot"]) delete globalThis[name];
  }

  // Replaces ReactInternalTestUtils.simulateEventDispatch, whose upstream
  // body swaps jsdom's private dispatchEvent implementation for a fork that
  // awaits a task between listeners. Here the host delivers the interaction
  // as native input instead: the runtime hit-tests the point, dispatches
  // the pointer and mouse events a real click or pointer exit produces, and
  // runs its own microtask checkpoints. Upstream's early return for nodes
  // outside the document is kept.
  async function simulateEventDispatch(node, eventType) {
    for (let current = node; current; current = current.parentNode) {
      if (current === document) break;
      else if (current.parentNode == null) return;
    }
    if (eventType !== "click" && eventType !== "mouseout") {
      throw new Error(`[runtime lane] no native interaction delivers '${eventType}'`);
    }
    const rect = node.getBoundingClientRect();
    if (!(rect.width > 0 && rect.height > 0)) throw new Error(`[runtime lane] the ${eventType} target has no box to hit`);
    const id = nextRequest++;
    const targets = [];
    const seen = (event) => { if (event.isTrusted) targets.push(event.target); };
    const view = document.defaultView;
    view.addEventListener(eventType, seen, true);
    try {
      await new Promise((resolve, reject) => {
        waiting.set(id, { resolve, reject });
        // A pointer exit leaves through the page's top-left corner, the
        // body's margin, which is outside every test container.
        queue.push({ id, kind: eventType, x: rect.left + rect.width / 2, y: rect.top + rect.height / 2, outX: 1, outY: 1 });
      });
    } finally {
      view.removeEventListener(eventType, seen, true);
    }
    if (targets.length !== 1 || targets[0] !== node) {
      throw new Error(`[runtime lane] the native ${eventType} reached ${targets.length} target(s), not only the node`);
    }
  }

  return {
    start(suite) {
      resetDocument();
      state.lane = createLane(data, { simulateEventDispatch });
      state.lane.runSuite(suite).then(
        results => { state.results = results; state.done = true; },
        error => { state.error = String(error?.stack ?? error); state.done = true; },
      );
      return true;
    },
    poll() {
      return { done: state.done, native: queue.splice(0) };
    },
    nativeDone(id, error) {
      const entry = waiting.get(id);
      waiting.delete(id);
      if (error) entry?.reject(new Error(`[runtime lane] native interaction failed: ${error}`));
      else entry?.resolve();
      return true;
    },
    results() {
      return { results: state.results, error: state.error, harnessErrors: state.lane?.harnessErrors ?? [] };
    },
  };
})();
