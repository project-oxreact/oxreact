// SPDX-License-Identifier: MIT
// React DevTools backend ({{VERSION}}), added by `oxreact dev --react-devtools`.
(function () {
  // The standalone frontend serves one backend at a time and closes the older
  // when another connects, so only the primary window is instrumented. The
  // host says which window that is; `opener` and `name` do not, because a
  // `noopener` window has neither. Without a host, a window that
  // `window.open` made has an opener or a name and the first has neither.
  var host = globalThis.__oxreact;
  var primary = host && typeof host.primaryWindow === "boolean"
    ? host.primaryWindow
    : globalThis.opener == null && !globalThis.name;
  if (!primary) return;

  var module = { exports: {} };
  var exports = module.exports;
  {{BACKEND}}
  var backend = module.exports;

  // `@oxreact/dom` may have installed a minimal hook, marked `__oxreactHook`,
  // for the forced-layout detector. Take its `inject` listeners and remove it
  // so the backend installs the real hook, then call the listeners after the
  // real hook's own `inject`, so the detector still sees every renderer.
  var key = "__REACT_DEVTOOLS_GLOBAL_HOOK__";
  var earlier = globalThis[key];
  var listeners = [];
  var seen = null;
  if (earlier && earlier.__oxreactHook) {
    listeners = earlier.__oxreactHook.injectListeners || [];
    seen = earlier.renderers || null;
    delete globalThis[key];
  }

  backend.initialize();

  var hook = globalThis[key];
  if (listeners.length > 0 && hook && typeof hook.inject === "function") {
    var inject = hook.inject;
    var notify = function (id, internals) {
      for (var i = 0; i < listeners.length; i++) {
        try { listeners[i](id, internals); } catch (error) { /* a listener must not break React */ }
      }
    };
    if (seen) seen.forEach(function (internals, id) { notify(id, internals); });
    hook.inject = function (internals) {
      var id = inject.call(this, internals);
      notify(id, internals);
      return id;
    };
  }

  backend.connectToDevTools({{CONNECT}});
})();
