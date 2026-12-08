// SPDX-License-Identifier: MIT
// testdriver.js automation for the UI Events and Pointer Events WPT subset.
//
// Served in place of upstream's empty `/resources/testdriver-vendor.js`, as a
// WPT vendor integration does. It queues `click`, `send_keys` and
// `action_sequence` requests on `window.__oxreactTestdriver`; the runner polls
// the queue, performs the input outside the page (CDP in Chromium,
// test-control input in the native runtime) and settles each promise.
(function () {
  "use strict";

  const queue = [];
  const pending = new Map();
  let nextId = 1;

  function send(command, payload) {
    return new Promise(function (resolve, reject) {
      const id = nextId++;
      pending.set(id, { resolve: resolve, reject: reject });
      queue.push(Object.assign({ id: id, command: command }, payload));
    });
  }

  // WebDriver's in-view centre point of an element's first client rect.
  function inViewCentre(element) {
    const rects = element.getClientRects();
    if (rects.length === 0) throw new Error("element has no client rects");
    const rect = rects[0];
    const left = Math.max(0, rect.left);
    const right = Math.min(window.innerWidth, rect.right);
    const top = Math.max(0, rect.top);
    const bottom = Math.min(window.innerHeight, rect.bottom);
    return { x: Math.floor(0.5 * (left + right)), y: Math.floor(0.5 * (top + bottom)) };
  }

  // Element origins cannot cross into the runner, so they become viewport
  // coordinates here, as WebDriver resolves them against the element's centre.
  function resolveOrigins(actions) {
    return actions.map(function (source) {
      const copy = Object.assign({}, source);
      copy.actions = source.actions.map(function (action) {
        const origin = action.origin;
        if (origin === undefined || origin === "viewport" || origin === "pointer") {
          return action;
        }
        if (typeof origin !== "object" || origin === null || typeof origin.getClientRects !== "function") {
          throw new Error("unsupported action origin " + String(origin));
        }
        const centre = inViewCentre(origin);
        return Object.assign({}, action, {
          origin: "viewport",
          x: centre.x + (action.x || 0),
          y: centre.y + (action.y || 0),
        });
      });
      return copy;
    });
  }

  window.__oxreactTestdriver = {
    take: function () {
      return queue.splice(0, queue.length);
    },
    settle: function (id, error) {
      const entry = pending.get(id);
      if (entry === undefined) return;
      pending.delete(id);
      if (error) entry.reject(new Error(error));
      else entry.resolve();
    },
  };

  const internal = window.test_driver_internal;
  internal.in_automation = true;

  internal.click = function (element, coords) {
    return send("click", { x: coords.x, y: coords.y });
  };

  // WebDriver's Element Send Keys focuses the element first.
  internal.send_keys = function (element, keys) {
    if (element.ownerDocument.activeElement !== element && typeof element.focus === "function") {
      element.focus();
    }
    return send("keys", { keys: String(keys) });
  };

  internal.action_sequence = function (actions, context) {
    if (context !== null && context !== undefined && context !== window) {
      return Promise.reject(new Error("action_sequence() in another browsing context is not supported"));
    }
    let resolved;
    try {
      resolved = resolveOrigins(actions);
    } catch (error) {
      return Promise.reject(error);
    }
    return send("actions", { actions: resolved });
  };
})();
