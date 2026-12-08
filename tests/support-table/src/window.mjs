// SPDX-License-Identifier: MIT
// What a window global defines, read the same way from oxreact-dom (installed
// in a Node vm realm, as oxreact-js installs it) and from the reference
// Chromium (src/chromium.mjs).

import { readFileSync } from "node:fs";
import { relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import vm from "node:vm";

const repoRoot = fileURLToPath(new URL("../../../", import.meta.url));
export const DOM_DIST = resolve(repoRoot, "packages/@oxreact/dom/dist");
const runtimeSources = ["context.rs", "frames.rs"].map(name => resolve(repoRoot, "crates/oxreact-js/src/document", name));

/**
 * Every name a window defines, own or inherited below Object.prototype,
 * with its kind: "interface" (a constructor), "function" or "object".
 * Event handler properties, plain values and the window's own aliases
 * (window, self, frames, ...) are left out.
 *
 * It runs inside the realm it reads, so it must not close over anything.
 */
export function readWindow(global) {
  const kinds = {};
  for (let object = global; object !== null && object !== Object.prototype; object = Object.getPrototypeOf(object)) {
    for (const name of Object.getOwnPropertyNames(object)) {
      if (name === "constructor" || Object.hasOwn(kinds, name)) continue;
      let value;
      try {
        value = global[name];
      } catch {
        continue;
      }
      if (/^on[a-z]/.test(name)) continue;
      if (typeof value === "function") {
        kinds[name] = Object.hasOwn(value, "prototype") ? "interface" : "function";
      } else if (typeof value === "object" && value !== null && value !== global) {
        kinds[name] = "object";
      }
    }
  }
  return kinds;
}

/**
 * ECMAScript's globals, which V8 defines in every realm. V8 also defines
 * console, but that is a Web API the embedder fills in, so it is kept.
 */
export function javascriptBuiltins() {
  return vm.runInContext("Object.getOwnPropertyNames(globalThis)", vm.createContext({}))
    .filter((name) => name !== "console")
    .sort();
}

function url(parts) {
  return {
    href: parts.href, protocol: parts.protocol, origin: parts.origin, username: parts.username,
    password: parts.password, hostname: parts.hostname, host: parts.host, port: parts.port,
    pathname: parts.pathname, search: parts.search, hash: parts.hash,
  };
}

/**
 * A stand-in for the `__oxreact` host object oxreact-js builds. Every binding
 * exists and does nothing, as on a desktop runtime with every host service;
 * the few that oxreact-dom reads while it installs answer as oxreact-js does.
 */
export function stubHost() {
  const bindings = {
    parseURL(input, base) {
      try {
        return url(new URL(input, base));
      } catch {
        return undefined;
      }
    },
    updateURL(href, part, value) {
      const parsed = new URL(href);
      parsed[part] = value;
      return url(parsed);
    },
    storageEntries: () => [],
    nativeModules: [],
    notificationPermission: () => "granted",
    now: () => 0,
  };
  return new Proxy(bindings, {
    get(target, key) {
      if (typeof key === "symbol" || key === "then") return undefined;
      return Object.hasOwn(target, key) ? target[key] : () => undefined;
    },
  });
}

/**
 * The install calls oxreact-js makes on a new document realm, in its order
 * including the frame installer in the desktop host. A test keeps the two lists equal.
 */
export const INSTALLERS = [
  ["installDOM", (api, global, document, host) => api.installDOM(global, document, { url: "https://app.invalid/" })],
  ["installDocumentBindings", (api, global, document, host) => api.installDocumentBindings(global, document, host)],
  ["installCSSOM", (api, global, document, host) => api.installCSSOM(document, host, [])],
  ["installScroll", (api, global, document) => api.installScroll(global, document)],
  ["installMedia", (api, global, document, host) => api.installMedia(global, host)],
  ["installObservers", (api, global, document, host) => api.installObservers(global, host)],
  ["installInput", (api, global, document, host) => api.installInput(document, host)],
  ["installTiming", (api, global, document, host) => api.installTiming(global, host)],
  ["installWorkers", (api, global, document, host) => api.installWorkers(global, document, host)],
  ["installNavigation", (api, global, document, host) => api.installNavigation(global, document, host)],
  ["installNetworking", (api, global, document, host) => api.installNetworking(global, document, host)],
  ...["installConsole", "installFiles", "installCrypto", "installFormData", "installWasm", "installCSSNamespace"]
    .map((name) => [name, (api, global, document, host) => api[name](global, host)]),
  ["installIndexedDB", (api, global, document, host) => api.installIndexedDB(global, host)],
  ["installPlatform", (api, global, document, host) => api.installPlatform(global, document, host)],
  ["installNative", (api, global, document, host) => api.installNative(global, host)],
  ["installFonts", (api, global, document, host) => api.installFonts(global, document, host)],
  ["installCanvas", (api, global, document, host) => api.installCanvas(global, document, host)],
  ["installFrames", (api, global, document, host) => api.installFrames(global, document, host.attach, host.detach)],
];

/** The install functions oxreact-js calls, read from its source. */
export function runtimeInstallers(source = runtimeSources.map(path => readFileSync(path, "utf8")).join("\n")) {
  const names = new Set();
  for (const [, name] of source.matchAll(/function\(scope, api, "(install\w+)"\)/g)) names.add(name);
  // The ones called in a loop over a list of names.
  for (const [, list] of source.matchAll(/for name in \[([^\]]*)\]/g)) {
    for (const [, name] of list.matchAll(/"(install\w+)"/g)) names.add(name);
  }
  return [...names].sort();
}

function loadModule(context, identifier, modules, dist) {
  let module = modules.get(identifier);
  if (module !== undefined) return module;
  let source;
  try {
    source = readFileSync(identifier, "utf8");
  } catch (error) {
    throw new Error(
      `Cannot read ${identifier}. Build oxreact-dom first: npm run build --workspace @oxreact/dom.`,
      { cause: error },
    );
  }
  if (relative(dist, identifier).startsWith(".." + sep)) throw new Error(`${identifier} is outside oxreact-dom`);
  module = new vm.SourceTextModule(source, { context, identifier });
  modules.set(identifier, module);
  return module;
}

/**
 * The window oxreact-dom builds: its built dist installed into a fresh vm
 * realm the way oxreact-js installs it. Needs --experimental-vm-modules.
 * Returns the kinds of its names, ECMAScript's built-ins left out.
 */
export async function readOxreactWindow(builtins = javascriptBuiltins(), dist = DOM_DIST) {
  if (typeof vm.SourceTextModule !== "function") {
    throw new Error("Reading oxreact-dom's window needs node --experimental-vm-modules.");
  }
  const context = vm.createContext({});
  const global = vm.runInContext("globalThis", context);
  const modules = new Map();
  const main = loadModule(context, resolve(dist, "index.js"), modules, dist);
  await main.link((specifier, referrer) =>
    loadModule(context, resolve(referrer.identifier, "..", specifier), modules, dist));
  await main.evaluate();
  const api = main.namespace;
  const host = stubHost();
  let document;
  for (const [name, install] of INSTALLERS) {
    if (typeof api[name] !== "function") throw new Error(`oxreact-dom does not export ${name}`);
    const result = install(api, global, document, host);
    if (name === "installDOM") document = result;
  }
  const read = vm.runInContext(`(${readWindow.toString()})`, context);
  const excluded = new Set(builtins);
  return Object.fromEntries(Object.entries(read(global)).filter(([name]) => !excluded.has(name)));
}
