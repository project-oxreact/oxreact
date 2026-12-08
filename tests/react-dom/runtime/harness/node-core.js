// SPDX-License-Identifier: MIT
// The Node built-ins that React's test helpers and Jest's packages require,
// reduced to what they use. Jest's environment gives tests the real Node
// modules; the runtime lane runs in oxreact-js's V8 realm, which has none.

/* exported createNodeCore */
function createNodeCore({ root, files, sources, env, realTimers }) {
  const path = createPath(() => root);
  const directories = new Set();
  for (const file of files) {
    for (let dir = path.dirname(file); !directories.has(dir) && dir !== "/"; dir = path.dirname(dir)) directories.add(dir);
  }
  directories.add("/");

  class EventEmitter {
    constructor() { this._events = new Map(); }
    on(name, listener) { (this._events.get(name) ?? this._events.set(name, []).get(name)).push(listener); return this; }
    addListener(name, listener) { return this.on(name, listener); }
    prependListener(name, listener) { (this._events.get(name) ?? this._events.set(name, []).get(name)).unshift(listener); return this; }
    once(name, listener) {
      const once = (...args) => { this.off(name, once); listener.apply(this, args); };
      once.listener = listener;
      return this.on(name, once);
    }
    off(name, listener) {
      const list = this._events.get(name);
      const index = list?.findIndex(item => item === listener || item.listener === listener) ?? -1;
      if (index >= 0) list.splice(index, 1);
      return this;
    }
    removeListener(name, listener) { return this.off(name, listener); }
    removeAllListeners(name) { if (name === undefined) this._events.clear(); else this._events.delete(name); return this; }
    emit(name, ...args) {
      const list = this._events.get(name);
      if (list === undefined || list.length === 0) return false;
      for (const listener of [...list]) listener.apply(this, args);
      return true;
    }
    listeners(name) { return [...(this._events.get(name) ?? [])]; }
    listenerCount(name) { return this._events.get(name)?.length ?? 0; }
    setMaxListeners() { return this; }
    getMaxListeners() { return 10; }
  }
  EventEmitter.EventEmitter = EventEmitter;
  EventEmitter.defaultMaxListeners = 10;

  const start = Date.now();
  const hrtime = (previous) => {
    const now = globalThis.performance.now();
    const seconds = Math.floor(now / 1000);
    const nanos = Math.floor((now % 1000) * 1e6);
    if (previous === undefined) return [seconds, nanos];
    let s = seconds - previous[0];
    let n = nanos - previous[1];
    if (n < 0) { s -= 1; n += 1e9; }
    return [s, n];
  };
  hrtime.bigint = () => BigInt(Math.floor(globalThis.performance.now() * 1e6));
  const stream = (fd) => ({ fd, isTTY: false, columns: 80, rows: 24, write() { return true; }, on() { return this; }, once() { return this; } });
  const process = Object.assign(new EventEmitter(), {
    title: "node",
    version: "v26.0.0",
    versions: { node: "26.0.0", v8: "0.0" },
    arch: "x64",
    platform: "linux",
    release: { name: "node" },
    env: { ...env },
    argv: ["node", "jest"],
    argv0: "node",
    execArgv: [],
    execPath: "/usr/bin/node",
    pid: 1,
    ppid: 0,
    exitCode: undefined,
    features: {},
    config: { variables: {} },
    stdout: stream(1),
    stderr: stream(2),
    stdin: stream(0),
    cwd: () => root,
    chdir() { throw new Error("process.chdir is not available in the runtime lane"); },
    umask: () => 0o22,
    uptime: () => (Date.now() - start) / 1000,
    hrtime,
    memoryUsage: Object.assign(() => ({ rss: 0, heapTotal: 0, heapUsed: 0, external: 0, arrayBuffers: 0 }), { rss: () => 0 }),
    cpuUsage: () => ({ user: 0, system: 0 }),
    nextTick(callback, ...args) { globalThis.queueMicrotask(() => callback(...args)); },
    emitWarning() {},
    binding(name) { throw new Error(`process.binding(${name}) is not available in the runtime lane`); },
    exit(code) { throw new Error(`process.exit(${code}) called in the runtime lane`); },
    abort() { throw new Error("process.abort() called in the runtime lane"); },
    kill() { throw new Error("process.kill() is not available in the runtime lane"); },
  });

  const util = createUtil();

  // Jest's environments give the test realm Node's Buffer. This one holds
  // bytes and converts UTF-8, Latin-1, hex and base64, which is what the
  // recorded modules use it for.
  class Buffer extends Uint8Array {
    static from(value, encoding) {
      if (typeof value === "string") {
        if (encoding === "hex") return new Buffer((value.match(/../g) ?? []).map(byte => Number.parseInt(byte, 16)));
        if (encoding === "base64") return new Buffer([...globalThis.atob(value)].map(char => char.charCodeAt(0)));
        if (encoding === "latin1" || encoding === "binary") return new Buffer([...value].map(char => char.charCodeAt(0) & 0xff));
        return new Buffer(new globalThis.TextEncoder().encode(value));
      }
      if (value instanceof ArrayBuffer) return new Buffer(value, encoding, arguments[2]);
      return new Buffer(value);
    }
    static alloc(size, fill = 0) { return new Buffer(size).fill(typeof fill === "number" ? fill : 0); }
    static allocUnsafe(size) { return new Buffer(size); }
    static isBuffer(value) { return value instanceof Buffer; }
    static byteLength(value) { return typeof value === "string" ? new globalThis.TextEncoder().encode(value).length : value.byteLength; }
    static concat(list) {
      const out = new Buffer(list.reduce((sum, item) => sum + item.length, 0));
      let offset = 0;
      for (const item of list) { out.set(item, offset); offset += item.length; }
      return out;
    }
    toString(encoding = "utf8") {
      if (encoding === "hex") return [...this].map(byte => byte.toString(16).padStart(2, "0")).join("");
      if (encoding === "base64") return globalThis.btoa(String.fromCharCode(...this));
      if (encoding === "latin1" || encoding === "binary") return String.fromCharCode(...this);
      return new globalThis.TextDecoder().decode(this);
    }
  }

  function enoent(syscall, file) {
    const error = new Error(`ENOENT: no such file or directory, ${syscall} '${file}'`);
    error.code = "ENOENT";
    error.errno = -2;
    error.syscall = syscall;
    error.path = file;
    return error;
  }
  const fileSet = new Set(files);
  const stats = (file, directory) => ({
    isFile: () => !directory, isDirectory: () => directory, isSymbolicLink: () => false,
    size: directory ? 0 : (sources[file]?.length ?? 0), mtime: new Date(0), mtimeMs: 0, mode: directory ? 0o40755 : 0o100644,
  });
  const fsUnavailable = (name) => () => { throw new Error(`fs.${name} is not available in the runtime lane`); };
  const fs = {
    constants: { F_OK: 0, R_OK: 4, W_OK: 2, X_OK: 1 },
    existsSync: (file) => {
      const absolute = path.resolve(String(file));
      return fileSet.has(absolute) || directories.has(absolute);
    },
    statSync(file, options) {
      const absolute = path.resolve(String(file));
      if (fileSet.has(absolute)) return stats(absolute, false);
      if (directories.has(absolute)) return stats(absolute, true);
      if (options?.throwIfNoEntry === false) return undefined;
      throw enoent("stat", file);
    },
    readFileSync(file, options) {
      const absolute = path.resolve(String(file));
      const text = sources[absolute];
      if (typeof text !== "string") throw enoent("open", file);
      return text;
    },
    realpathSync: Object.assign((file) => path.resolve(String(file)), { native: (file) => path.resolve(String(file)) }),
  };
  fs.lstatSync = fs.statSync;
  for (const name of ["readdirSync", "writeFileSync", "mkdirSync", "openSync", "readFile", "writeFile", "stat", "lstat"]) {
    fs[name] = fsUnavailable(name);
  }

  const assert = Object.assign((value, message) => { if (!value) throw new assert.AssertionError(message ?? "Assertion failed"); }, {
    AssertionError: class AssertionError extends Error {
      constructor(options) { super(typeof options === "string" ? options : options?.message ?? "Assertion failed"); this.code = "ERR_ASSERTION"; }
      get name() { return "AssertionError"; }
    },
  });
  assert.ok = assert;
  assert.equal = (a, b, message) => assert(a == b, message ?? `${util.inspect(a)} == ${util.inspect(b)}`);
  assert.strictEqual = (a, b, message) => assert(Object.is(a, b), message ?? `${util.inspect(a)} === ${util.inspect(b)}`);
  assert.notEqual = (a, b, message) => assert(a != b, message);
  assert.notStrictEqual = (a, b, message) => assert(!Object.is(a, b), message);
  assert.fail = (message) => { throw new assert.AssertionError(message ?? "Failed"); };

  class Stream extends EventEmitter { pipe(destination) { return destination; } }
  class Readable extends Stream {}
  class Writable extends Stream {}

  const builtinModules = [
    "assert", "async_hooks", "buffer", "child_process", "constants", "crypto", "events", "fs", "module", "os", "path",
    "process", "stream", "timers", "tty", "url", "util", "worker_threads",
  ];
  const modules = {
    assert,
    buffer: { Buffer },
    async_hooks: {
      AsyncLocalStorage: class AsyncLocalStorage {
        run(store, callback, ...args) { const previous = this._store; this._store = store; try { return callback(...args); } finally { this._store = previous; } }
        getStore() { return this._store; }
        enterWith(store) { this._store = store; }
        disable() {}
      },
      AsyncResource: class AsyncResource { runInAsyncScope(callback, thisArg, ...args) { return callback.apply(thisArg, args); } },
      createHook: () => ({ enable() { return this; }, disable() { return this; } }),
      executionAsyncId: () => 1,
    },
    constants: {},
    crypto: {
      createHash() { throw new Error("crypto.createHash is not available in the runtime lane"); },
      randomUUID: () => globalThis.crypto.randomUUID(),
      randomBytes() { throw new Error("crypto.randomBytes is not available in the runtime lane"); },
    },
    events: EventEmitter,
    fs,
    module: { builtinModules, createRequire() { throw new Error("module.createRequire is not available in the runtime lane"); } },
    os: {
      EOL: "\n", platform: () => "linux", type: () => "Linux", release: () => "0.0.0", arch: () => "x64",
      homedir: () => "/root", tmpdir: () => "/tmp", hostname: () => "oxreact", cpus: () => [], totalmem: () => 0, freemem: () => 0,
      endianness: () => "LE",
    },
    path,
    process,
    stream: Object.assign(Stream, { Stream, Readable, Writable, Transform: class Transform extends Stream {}, PassThrough: class PassThrough extends Stream {} }),
    // Jest's legacy fake timers replace the globals, not this module. Its
    // setImmediate runs the callback in a later task, as Node's does.
    timers: {
      ...realTimers,
      setImmediate(callback, ...args) {
        const channel = new globalThis.MessageChannel();
        const immediate = { cancelled: false, ref() { return this; }, unref() { return this; }, hasRef: () => true };
        channel.port1.onmessage = () => {
          channel.port1.close();
          if (!immediate.cancelled) callback(...args);
        };
        channel.port2.postMessage(undefined);
        return immediate;
      },
      clearImmediate(immediate) { if (immediate) immediate.cancelled = true; },
    },
    tty: { isatty: () => false, ReadStream: class ReadStream {}, WriteStream: class WriteStream {} },
    url: {
      URL: globalThis.URL,
      URLSearchParams: globalThis.URLSearchParams,
      pathToFileURL: (file) => new globalThis.URL("file://" + encodeURI(path.resolve(String(file)))),
      fileURLToPath: (url) => decodeURIComponent(new globalThis.URL(String(url)).pathname),
    },
    util,
    worker_threads: {
      isMainThread: true,
      threadId: 0,
      parentPort: null,
      // The realm's own MessageChannel posts a host task, as Node's does.
      get MessageChannel() { return globalThis.MessageChannel; },
      get MessagePort() { return globalThis.MessagePort; },
    },
  };

  function isCore(name) {
    const bare = name.startsWith("node:") ? name.slice(5) : name;
    return builtinModules.includes(bare) || Object.hasOwn(modules, bare);
  }
  function requireCore(name) {
    const bare = name.startsWith("node:") ? name.slice(5) : name;
    if (!Object.hasOwn(modules, bare)) throw new Error(`The runtime lane has no shim for the Node module '${name}'`);
    return modules[bare];
  }
  return { process, isCore, requireCore, path, util, EventEmitter, Buffer };
}

function createPath(cwd) {
  function normalizeArray(parts, absolute) {
    const result = [];
    for (const part of parts) {
      if (part === "" || part === ".") continue;
      if (part === "..") {
        if (result.length > 0 && result[result.length - 1] !== "..") result.pop();
        else if (!absolute) result.push("..");
      } else {
        result.push(part);
      }
    }
    return result;
  }
  const path = {
    sep: "/",
    delimiter: ":",
    isAbsolute: (p) => String(p).startsWith("/"),
    normalize(p) {
      p = String(p);
      if (p === "") return ".";
      const absolute = p.startsWith("/");
      const trailing = p.endsWith("/");
      let result = normalizeArray(p.split("/"), absolute).join("/");
      if (result === "" && !absolute) result = ".";
      if (result !== "" && trailing) result += "/";
      return (absolute ? "/" : "") + result;
    },
    join(...parts) {
      const joined = parts.map(String).filter(part => part !== "").join("/");
      return joined === "" ? "." : path.normalize(joined);
    },
    resolve(...parts) {
      let resolved = "";
      for (let index = parts.length - 1; index >= -1 && !resolved.startsWith("/"); index--) {
        const part = index >= 0 ? String(parts[index]) : cwd();
        if (part === "") continue;
        resolved = resolved === "" ? part : part + "/" + resolved;
      }
      const result = "/" + normalizeArray(resolved.split("/"), true).join("/");
      return result;
    },
    dirname(p) {
      p = String(p);
      if (p === "") return ".";
      const trimmed = p.length > 1 ? p.replace(/\/+$/, "") : p;
      const index = trimmed.lastIndexOf("/");
      if (index === -1) return ".";
      if (index === 0) return "/";
      return trimmed.slice(0, index);
    },
    basename(p, ext) {
      p = String(p);
      const trimmed = p.length > 1 ? p.replace(/\/+$/, "") : p;
      let base = trimmed.slice(trimmed.lastIndexOf("/") + 1);
      if (ext !== undefined && base.endsWith(ext) && base !== ext) base = base.slice(0, -ext.length);
      return base;
    },
    extname(p) {
      const base = path.basename(p);
      const index = base.lastIndexOf(".");
      return index <= 0 ? "" : base.slice(index);
    },
    relative(from, to) {
      const a = path.resolve(from).split("/").filter(Boolean);
      const b = path.resolve(to).split("/").filter(Boolean);
      let common = 0;
      while (common < a.length && common < b.length && a[common] === b[common]) common++;
      return [...Array(a.length - common).fill(".."), ...b.slice(common)].join("/");
    },
    parse(p) {
      const root = String(p).startsWith("/") ? "/" : "";
      const base = path.basename(p);
      const ext = path.extname(p);
      return { root, dir: path.dirname(p), base, ext, name: ext ? base.slice(0, -ext.length) : base };
    },
    format({ dir, root, base, name, ext }) {
      const file = base ?? `${name ?? ""}${ext ?? ""}`;
      return dir ? `${dir}/${file}` : `${root ?? ""}${file}`;
    },
    toNamespacedPath: (p) => p,
  };
  path.posix = path;
  path.win32 = path;
  return path;
}

// util.format and util.inspect after Node's rules for the values React's
// messages carry. Objects print in Node's style but without its every detail.
function createUtil() {
  const customInspect = Symbol.for("nodejs.util.inspect.custom");
  const builtIns = new Set(Object.getOwnPropertyNames(globalThis).filter(name => /^[A-Z]/.test(name) && typeof globalThis[name] === "function"));

  function hasBuiltInToString(value) {
    if (typeof value.toString !== "function") return true;
    if (Object.hasOwn(value, "toString")) return false;
    let pointer = value;
    do { pointer = Object.getPrototypeOf(pointer); } while (pointer !== null && !Object.hasOwn(pointer, "toString"));
    if (pointer === null) return true;
    const descriptor = Object.getOwnPropertyDescriptor(pointer, "constructor");
    return descriptor !== undefined && typeof descriptor.value === "function" && builtIns.has(descriptor.value.name);
  }
  const formatNumber = (value) => Object.is(value, -0) ? "-0" : String(value);
  const quote = (text) => `'${text.replace(/\\/g, "\\\\").replace(/'/g, "\\'").replace(/\n/g, "\\n")}'`;
  const identifier = /^[A-Za-z_$][\w$]*$/;

  function inspect(value, options = {}) {
    const depth = options.depth === undefined ? 2 : options.depth === null ? Infinity : options.depth;
    const seen = [];
    function key(name) {
      return typeof name === "symbol" ? `[${name.toString()}]` : identifier.test(name) ? name : quote(name);
    }
    function format(item, level, nested) {
      switch (typeof item) {
        case "string": return nested ? quote(item) : item;
        case "number": return formatNumber(item);
        case "bigint": return `${item}n`;
        case "boolean": case "undefined": return String(item);
        case "symbol": return item.toString();
        case "function": {
          const text = Function.prototype.toString.call(item);
          if (text.startsWith("class")) return `[class ${item.name || "(anonymous)"}]`;
          return item.name ? `[Function: ${item.name}]` : "[Function (anonymous)]";
        }
      }
      if (item === null) return "null";
      if (typeof item[customInspect] === "function") {
        const custom = item[customInspect](depth - level, { ...options, stylize: (text) => text }, inspect);
        return typeof custom === "string" ? custom : format(custom, level, nested);
      }
      if (seen.includes(item)) return "[Circular *1]";
      if (item instanceof Error) {
        const stack = typeof item.stack === "string" ? item.stack : `${item.name}: ${item.message}`;
        return level > 0 ? `[${stack}]` : stack;
      }
      if (item instanceof Date) return Number.isNaN(item.getTime()) ? "Invalid Date" : item.toISOString();
      if (item instanceof RegExp) return String(item);
      if (typeof Node !== "undefined" && item instanceof globalThis.Node && typeof item.outerHTML === "string") {
        return item.outerHTML;
      }
      if (level > depth) return Array.isArray(item) ? "[Array]" : `[${constructorName(item) ?? "Object"}]`;
      seen.push(item);
      try {
        const parts = [];
        let prefix = "";
        if (Array.isArray(item)) {
          for (let index = 0; index < item.length; index++) {
            parts.push(index in item ? format(item[index], level + 1, true) : "<1 empty item>");
          }
          for (const name of Object.keys(item)) if (!/^\d+$/.test(name)) parts.push(`${key(name)}: ${format(item[name], level + 1, true)}`);
          if (parts.length === 0) return "[]";
          return `[ ${parts.join(", ")} ]`;
        }
        if (item instanceof Map) {
          prefix = `Map(${item.size}) `;
          for (const [k, v] of item) parts.push(`${format(k, level + 1, true)} => ${format(v, level + 1, true)}`);
        } else if (item instanceof Set) {
          prefix = `Set(${item.size}) `;
          for (const v of item) parts.push(format(v, level + 1, true));
        } else {
          const name = constructorName(item);
          if (name === null) prefix = "[Object: null prototype] ";
          else if (name !== "Object") prefix = `${name} `;
          const tag = item[Symbol.toStringTag];
          if (typeof tag === "string" && tag !== "" && tag !== name) prefix = `${prefix === "" ? "Object " : prefix}[${tag}] `;
        }
        for (const name of Reflect.ownKeys(item)) {
          const descriptor = Object.getOwnPropertyDescriptor(item, name);
          if (!descriptor.enumerable && !options.showHidden) continue;
          if ("value" in descriptor) parts.push(`${key(name)}: ${format(descriptor.value, level + 1, true)}`);
          else parts.push(`${key(name)}: ${descriptor.get && descriptor.set ? "[Getter/Setter]" : descriptor.get ? "[Getter]" : "[Setter]"}`);
        }
        if (parts.length === 0) return item instanceof Map || item instanceof Set ? `${prefix}{}` : `${prefix}{}`;
        return `${prefix}{ ${parts.join(", ")} }`;
      } finally {
        seen.pop();
      }
    }
    return format(value, 0, false);
  }
  function constructorName(value) {
    for (let pointer = value; pointer !== null; pointer = Object.getPrototypeOf(pointer)) {
      const descriptor = Object.getOwnPropertyDescriptor(pointer, "constructor");
      if (descriptor !== undefined && typeof descriptor.value === "function" && descriptor.value.name !== "") return descriptor.value.name;
    }
    return null;
  }
  inspect.custom = customInspect;
  inspect.defaultOptions = { depth: 2, colors: false, showHidden: false };

  // A port of Node's formatWithOptionsInternal (lib/internal/util/inspect.js).
  function formatWithOptions(options, ...args) {
    const first = args[0];
    let a = 0;
    let str = "";
    let join = "";
    if (typeof first === "string") {
      if (args.length === 1) return first;
      let text;
      let lastPos = 0;
      for (let i = 0; i < first.length - 1; i++) {
        if (first.charCodeAt(i) !== 37) continue; // '%'
        const next = first.charCodeAt(++i);
        if (a + 1 !== args.length) {
          switch (next) {
            case 115: { // 's'
              const arg = args[++a];
              if (typeof arg === "number") text = formatNumber(arg);
              else if (typeof arg === "bigint") text = `${arg}n`;
              else if (typeof arg !== "object" || arg === null || !hasBuiltInToString(arg)) text = String(arg);
              else text = inspect(arg, { ...options, depth: 0 });
              break;
            }
            case 106: // 'j'
              try { text = JSON.stringify(args[++a]); } catch { text = "[Circular]"; }
              break;
            case 100: { // 'd'
              const arg = args[++a];
              text = typeof arg === "bigint" ? `${arg}n` : typeof arg === "symbol" ? "NaN" : formatNumber(Number(arg));
              break;
            }
            case 79: // 'O'
              text = inspect(args[++a], options);
              break;
            case 111: // 'o'
              text = inspect(args[++a], { ...options, showHidden: true, depth: 4 });
              break;
            case 105: { // 'i'
              const arg = args[++a];
              text = typeof arg === "bigint" ? `${arg}n` : typeof arg === "symbol" ? "NaN" : formatNumber(Number.parseInt(arg));
              break;
            }
            case 102: { // 'f'
              const arg = args[++a];
              text = typeof arg === "symbol" ? "NaN" : formatNumber(Number.parseFloat(arg));
              break;
            }
            case 99: // 'c'
              a++;
              text = "";
              break;
            case 37: // '%'
              str += first.slice(lastPos, i);
              lastPos = i + 1;
              continue;
            default:
              continue;
          }
          if (lastPos !== i - 1) str += first.slice(lastPos, i - 1);
          str += text;
          lastPos = i + 1;
        } else if (next === 37) {
          str += first.slice(lastPos, i);
          lastPos = i + 1;
        }
      }
      if (lastPos !== 0) {
        a++;
        join = " ";
        if (lastPos < first.length) str += first.slice(lastPos);
      }
    }
    while (a < args.length) {
      const value = args[a];
      str += join;
      str += typeof value !== "string" ? inspect(value, options) : value;
      join = " ";
      a++;
    }
    return str;
  }
  const promisifyCustom = Symbol.for("nodejs.util.promisify.custom");
  function promisify(original) {
    if (typeof original[promisifyCustom] === "function") return original[promisifyCustom];
    return function (...args) {
      return new Promise((resolve, reject) => original.call(this, ...args, (error, value) => error ? reject(error) : resolve(value)));
    };
  }
  promisify.custom = promisifyCustom;
  const tag = (value) => Object.prototype.toString.call(value);
  return {
    format: (...args) => formatWithOptions({}, ...args),
    formatWithOptions,
    inspect,
    inherits(ctor, superCtor) {
      Object.defineProperty(ctor, "super_", { value: superCtor, writable: true, configurable: true });
      Object.setPrototypeOf(ctor.prototype, superCtor.prototype);
    },
    deprecate: (fn) => fn,
    debuglog: () => Object.assign(() => {}, { enabled: false }),
    promisify,
    callbackify(fn) { return (...args) => { const done = args.pop(); fn(...args).then(value => done(null, value), done); }; },
    isDeepStrictEqual() { throw new Error("util.isDeepStrictEqual is not available in the runtime lane"); },
    types: {
      isPromise: (value) => value instanceof Promise,
      isRegExp: (value) => tag(value) === "[object RegExp]",
      isDate: (value) => tag(value) === "[object Date]",
      isMap: (value) => tag(value) === "[object Map]",
      isSet: (value) => tag(value) === "[object Set]",
      isNativeError: (value) => value instanceof Error,
      isAsyncFunction: (value) => tag(value) === "[object AsyncFunction]",
      isGeneratorFunction: (value) => /^\[object (Async)?GeneratorFunction\]$/.test(tag(value)),
      isAnyArrayBuffer: (value) => value instanceof ArrayBuffer,
      isTypedArray: (value) => ArrayBuffer.isView(value) && !(value instanceof DataView),
      isUint8Array: (value) => value instanceof Uint8Array,
      isProxy: () => false,
      isBoxedPrimitive: (value) => /^\[object (Number|String|Boolean|BigInt|Symbol)\]$/.test(tag(value)) && typeof value === "object",
    },
    isArray: Array.isArray,
    isError: (value) => value instanceof Error,
    isFunction: (value) => typeof value === "function",
    isString: (value) => typeof value === "string",
    isObject: (value) => value !== null && typeof value === "object",
    isPrimitive: (value) => value === null || (typeof value !== "object" && typeof value !== "function"),
    get TextEncoder() { return globalThis.TextEncoder; },
    get TextDecoder() { return globalThis.TextDecoder; },
  };
}
