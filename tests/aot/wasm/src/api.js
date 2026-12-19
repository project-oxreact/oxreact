// SPDX-License-Identifier: MIT
// This global exists only in the opt-in test executable.
(nativeCompile => {
  const factories = new WeakMap();
  class CompileError extends Error {}
  class LinkError extends Error {}
  class RuntimeError extends Error {}
  for (const E of [CompileError, LinkError, RuntimeError]) E.prototype.name = E.name;

  class Module {
    constructor(source) {
      if (ArrayBuffer.isView(source) && !(source instanceof DataView)) {
        source = new Uint8Array(source.buffer, source.byteOffset, source.byteLength);
      } else if (source instanceof ArrayBuffer) {
        source = new Uint8Array(source);
      } else {
        throw new TypeError("expected a buffer or view");
      }
      try {
        factories.set(this, nativeCompile(source));
      } catch (error) {
        throw new CompileError(error.message);
      }
    }
  }

  class Instance {
    constructor(module, imports) {
      const factory = factories.get(module);
      if (!factory) throw new TypeError("expected a compiled module");
      const callbacks = factory.imports.map(([group, name]) => {
        const namespace = imports?.[group];
        if (!namespace) throw new TypeError("missing import namespace");
        const fn = namespace[name];
        if (typeof fn !== "function") throw new LinkError("missing function import");
        return fn;
      });
      const exports = Object.create(null);
      const functions = factory(callbacks);
      for (const [name, native] of Object.entries(functions)) {
        exports[name] = (...args) => {
          args.length = native.arity;
          for (let i = 0; i < args.length; i++) args[i] |= 0;
          return native(callbacks, ...args);
        };
        Object.defineProperty(exports[name], "length", { value: native.arity });
      }
      Object.defineProperty(this, "exports", { value: Object.freeze(exports) });
    }
  }

  globalThis.WebAssembly = {
    CompileError, LinkError, RuntimeError, Module, Instance,
    async compile(bytes) {
      return new Module(bytes);
    },
    async instantiate(source, imports) {
      if (factories.has(source)) return new Instance(source, imports);
      const module = new Module(source);
      return { module, instance: new Instance(module, imports) };
    },
  };
})
