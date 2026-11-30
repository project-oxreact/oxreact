// SPDX-License-Identifier: MIT
// The runtime lane's Jest. It reproduces what React's react-dom suites use
// from jest-runtime (the CommonJS registry, jest.mock factories,
// requireActual and resetModules), jest-circus (describe, it, hooks, test
// timeouts and the name filter) and Jest's test environment (process,
// global, legacy fake timers, expect and jest-mock), after Jest 29.7.0.
// Module code and module resolution come from a recorded upstream Jest run,
// so this file only decides when modules run, never what they contain.

/* global createNodeCore */
/* exported createLane */
function createLane(data, replacements) {
  const { root, sources, transformed, inner, outer, files, haste, config } = data;
  // The one upstream helper the lane swaps out; see driver.js.
  const helpers = root + "/packages/internal-test-utils/ReactInternalTestUtils.js";
  const realTimers = {
    setTimeout: globalThis.setTimeout.bind(globalThis),
    clearTimeout: globalThis.clearTimeout.bind(globalThis),
    setInterval: globalThis.setInterval.bind(globalThis),
    clearInterval: globalThis.clearInterval.bind(globalThis),
  };
  const core = createNodeCore({ root, files, sources, env: config.env, realTimers });
  const { path } = core;
  const harnessErrors = [];

  // jest-environment-node and jest-environment-jsdom both install these.
  globalThis.global = globalThis;
  globalThis.process = core.process;
  globalThis.Buffer = core.Buffer;
  Error.stackTraceLimit = 100;

  const innerTable = new Map();
  const absolute = new Map();
  for (const [basedir, request, file] of inner) {
    innerTable.set(basedir + "\0" + request, file);
    if (request.startsWith("/")) absolute.set(request, file);
  }
  const outerTable = new Map(outer.map(([from, request, file]) => [from + "\0" + request, file]));

  class ModuleNotFoundError extends Error {
    constructor(name, from) {
      super(`Cannot find module '${name}' from '${path.relative(root, from)}'`);
      this.code = "MODULE_NOT_FOUND";
      this.moduleName = name;
    }
  }
  function unrecorded(what) {
    const error = new Error(`[runtime lane] ${what}. The record run never needed it, so the lane cannot load it.`);
    harnessErrors.push(error.message);
    return error;
  }

  const compiled = new Map();
  function compile(file) {
    let fn = compiled.get(file);
    if (fn === undefined) {
      let code = transformed[file] ?? (file.includes("/node_modules/") ? sources[file] : undefined);
      if (typeof code !== "string") throw unrecorded(`${file} was not transformed by the record run`);
      if (code.startsWith("#!")) code = "//" + code;
      // Jest wraps module code the same way, without a leading newline, so
      // line numbers in stacks match the transformed file.
      fn = (0, eval)(`(function (module, exports, require, __dirname, __filename, jest) {${code}\n})\n//# sourceURL=${file}`);
      compiled.set(file, fn);
    }
    return fn;
  }
  function jsonText(file) {
    const text = transformed[file] ?? sources[file];
    if (typeof text !== "string") throw unrecorded(`${file} was not read by the record run`);
    return text.charCodeAt(0) === 0xfeff ? text.slice(1) : text;
  }

  // Node's own loader for the packages Jest runs outside the test realm:
  // expect, jest-mock and @jest/fake-timers. They never reset.
  const outerRegistry = new Map();
  function requireOuter(from, name) {
    if (core.isCore(name)) return core.requireCore(name);
    const file = outerTable.get(from + "\0" + name);
    if (file === undefined) throw unrecorded(`the outer require of '${name}' from ${from} was not resolved`);
    const existing = outerRegistry.get(file);
    if (existing !== undefined) return existing.exports;
    const module = { id: file, filename: file, path: path.dirname(file), exports: {}, loaded: false, children: [], paths: [] };
    outerRegistry.set(file, module);
    try {
      if (file.endsWith(".json")) module.exports = JSON.parse(jsonText(file));
      else {
        const require = (request) => requireOuter(file, request);
        require.resolve = (request) => outerTable.get(file + "\0" + request) ?? request;
        require.cache = Object.create(null);
        module.require = require;
        compileOuter(file).call(module.exports, module, module.exports, require, module.path, file);
      }
    } catch (error) {
      outerRegistry.delete(file);
      throw error;
    }
    module.loaded = true;
    return module.exports;
  }
  const compiledOuter = new Map();
  function compileOuter(file) {
    let fn = compiledOuter.get(file);
    if (fn === undefined) {
      let code = sources[file];
      if (typeof code !== "string") throw unrecorded(`${file} has no source`);
      if (code.startsWith("#!")) code = "//" + code;
      fn = (0, eval)(`(function (module, exports, require, __dirname, __filename) {${code}\n})\n//# sourceURL=${file}`);
      compiledOuter.set(file, fn);
    }
    return fn;
  }
  const outerFrom = root + "/node_modules/.lane";
  // expect exports itself up to Jest 26 and { expect } from Jest 27.
  const expectModule = requireOuter(outerFrom, "expect");
  const expect = typeof expectModule === "function" ? expectModule : expectModule.expect;
  const { ModuleMocker } = requireOuter(outerFrom, "jest-mock");
  const { LegacyFakeTimers } = requireOuter(outerFrom, "@jest/fake-timers");

  // jest-environment-jsdom's timer config: the realm's timers return numbers.
  const moduleMocker = new ModuleMocker(globalThis);
  const fakeTimers = new LegacyFakeTimers({
    config: { rootDir: root, testMatch: [], testRegex: [] },
    global: globalThis,
    moduleMocker,
    timerConfig: { idToRef: id => id, refToId: ref => ref },
  });

  // jest-jasmine2's environment, for React lanes whose Jest runs jasmine2:
  // jasmine.getEnv() for root hooks, and jasmine's spies, which it clears
  // after each spec.
  const jasmine = config.runner === "jasmine2" ? createJasmine() : null;
  function createJasmine() {
    const SpyRegistry = requireOuter(outerFrom, "jest-jasmine2/build/jasmine/spyRegistry").default;
    const createSpy = requireOuter(outerFrom, "jest-jasmine2/build/jasmine/createSpy").default;
    let spies = null;
    const registry = new SpyRegistry({
      currentSpies() {
        if (spies === null) throw new Error("Spies must be created in a before function or a spec");
        return spies;
      },
    });
    const rootHook = (type) => (fn, timeout) => { rootBlock.hooks.push({ type, fn, timeout, parent: rootBlock }); };
    const env = {
      beforeEach: rootHook("beforeEach"),
      afterEach: rootHook("afterEach"),
      beforeAll: rootHook("beforeAll"),
      afterAll: rootHook("afterAll"),
      allowRespy: (allow) => registry.allowRespy(allow),
      spyOn: (...args) => registry.spyOn(...args),
    };
    return {
      globals: () => ({
        jasmine: { getEnv: () => env, createSpy: (name, original) => createSpy(name, original), DEFAULT_TIMEOUT_INTERVAL: testTimeout },
        spyOn: env.spyOn,
        fail(error) { throw error instanceof Error ? error : new Error(typeof error === "string" ? error : core.util.inspect(error)); },
        pending() { throw new Error("[runtime lane] pending() is not supported"); },
      }),
      startSpec() { spies = []; },
      endSpec() { registry.clearSpies(); spies = null; },
    };
  }

  // jest-runtime
  const sharedModules = new Map();
  const sharedMocks = new Map();
  // jest.isolateModules swaps in fresh registries for its callback.
  let isolated = null;
  const mockFactories = new Map();
  const explicitShouldMock = new Map();
  const virtualMocks = new Set();
  const jestObjects = new Map();
  let testTimeout = config.testTimeout;

  function resolveInner(from, name) {
    const key = path.dirname(from) + "\0" + name;
    let file = innerTable.get(key);
    if (file === undefined && name.startsWith("/")) file = absolute.get(name);
    if (file === null && !name.startsWith(".") && !name.startsWith("/")) {
      // jest-resolve's last step: a subpath of a workspace package that its
      // exports map hides resolves through the haste map's package.json.
      const parts = name.split("/");
      const dir = haste[parts.shift()];
      if (dir !== undefined) {
        const hastePath = path.join(dir, ...parts);
        file = innerTable.get(path.dirname(from) + "\0" + hastePath) ?? absolute.get(hastePath) ?? null;
      }
    }
    if (file === undefined) throw unrecorded(`the resolution of '${name}' from ${from} was not recorded`);
    if (file === null) throw new ModuleNotFoundError(name, from);
    return file;
  }
  function modulePath(from, name) {
    if (name[0] !== "." || path.isAbsolute(name)) return name;
    return path.normalize(path.dirname(from) + "/" + name);
  }
  function moduleID(from, name) {
    if (core.isCore(name)) return "node:" + name.replace(/^node:/, "");
    const virtual = modulePath(from, name);
    if (virtualMocks.has(virtual)) return virtual;
    return resolveInner(from, name);
  }
  function requireModuleOrMock(from, name) {
    if (name === "@jest/globals") return { ...circusGlobals(), expect, jest: jestFor(from) };
    if (core.isCore(name)) return core.requireCore(name);
    const id = moduleID(from, name);
    if (explicitShouldMock.get(id) === true) return requireMock(from, name);
    return requireModule(from, name);
  }
  function requireMock(from, name) {
    const id = moduleID(from, name);
    const mockRegistry = isolated?.mocks ?? sharedMocks;
    if (mockRegistry.has(id)) return mockRegistry.get(id);
    const factory = mockFactories.get(id);
    if (factory === undefined) throw new Error(`[runtime lane] automatic mocks are not supported ('${name}' from ${from})`);
    const exports = factory();
    mockRegistry.set(id, exports);
    return exports;
  }
  function requireModule(from, name) {
    const file = name === undefined ? from : core.isCore(name) ? null : resolveInner(from, name);
    if (file === null) return core.requireCore(name);
    const moduleRegistry = isolated === null || (config.isolation === "shared-first" && sharedModules.has(file))
      ? sharedModules : isolated.modules;
    const existing = moduleRegistry.get(file);
    if (existing !== undefined) return existing.exports;
    const module = {
      id: file, filename: file, path: path.dirname(file), exports: {}, loaded: false, children: [], paths: [],
    };
    Object.defineProperty(module, "parent", { get: () => moduleRegistry.get(from) ?? null, enumerable: false });
    moduleRegistry.set(file, module);
    try {
      if (file.endsWith(".json")) {
        module.exports = JSON.parse(jsonText(file));
      } else if (file.endsWith(".node")) {
        throw new Error(`[runtime lane] native addons cannot load (${file})`);
      } else {
        const require = (request) => requireModuleOrMock(file, request);
        require.resolve = (request) => {
          if (core.isCore(request)) return request;
          return resolveInner(file, request);
        };
        require.resolve.paths = () => [];
        require.cache = Object.create(null);
        require.extensions = Object.create(null);
        require.main = undefined;
        Object.defineProperty(module, "require", { value: require });
        const jestObject = jestFor(file);
        compile(file).call(module.exports, module, module.exports, require, module.path, file, jestObject);
        if (file === helpers) module.exports.simulateEventDispatch = replacements.simulateEventDispatch;
      }
    } catch (error) {
      moduleRegistry.delete(file);
      throw error;
    }
    module.loaded = true;
    return module.exports;
  }
  function resetModules() {
    isolated?.modules.clear();
    isolated?.mocks.clear();
    isolated = null;
    sharedMocks.clear();
    sharedModules.clear();
    // jest-runtime clears global mock functions and pending fake timers too.
    for (const key of Object.keys(globalThis)) {
      let value;
      try { value = globalThis[key]; } catch { continue; }
      if (((typeof value === "object" && value !== null) || typeof value === "function") && value._isMockFunction === true) {
        value.mockClear();
      }
    }
    fakeTimers.clearAllTimers();
  }
  function setMock(from, name, factory, options) {
    if (options?.virtual) virtualMocks.add(modulePath(from, name));
    const id = moduleID(from, name);
    explicitShouldMock.set(id, true);
    mockFactories.set(id, factory);
  }
  function jestFor(from) {
    let jestObject = jestObjects.get(from);
    if (jestObject !== undefined) return jestObject;
    const unsupported = (name) => () => { throw new Error(`[runtime lane] jest.${name} is not supported`); };
    const chain = (fn) => (...args) => { fn(...args); return jestObject; };
    jestObject = {
      mock: chain((name, factory, options) => {
        if (factory !== undefined) setMock(from, name, factory, options);
        else explicitShouldMock.set(moduleID(from, name), true);
      }),
      doMock: chain((name, factory, options) => {
        if (factory !== undefined) setMock(from, name, factory, options);
        else explicitShouldMock.set(moduleID(from, name), true);
      }),
      unmock: chain((name) => explicitShouldMock.set(moduleID(from, name), false)),
      dontMock: chain((name) => explicitShouldMock.set(moduleID(from, name), false)),
      deepUnmock: chain((name) => explicitShouldMock.set(moduleID(from, name), false)),
      setMock: chain((name, exports) => setMock(from, name, () => exports)),
      requireActual: (name) => requireModule(from, name),
      requireMock: (name) => requireMock(from, name),
      createMockFromModule: unsupported("createMockFromModule"),
      genMockFromModule: unsupported("genMockFromModule"),
      enableAutomock: unsupported("enableAutomock"),
      disableAutomock: () => jestObject,
      resetModules: chain(resetModules),
      isolateModules: chain((fn) => {
        if (isolated !== null) throw new Error("isolateModules cannot be nested inside another isolateModules or isolateModulesAsync.");
        isolated = { modules: new Map(), mocks: new Map() };
        try {
          fn();
        } finally {
          isolated?.modules.clear();
          isolated?.mocks.clear();
          isolated = null;
        }
      }),
      isolateModulesAsync: unsupported("isolateModulesAsync"),
      fn: moduleMocker.fn.bind(moduleMocker),
      spyOn: moduleMocker.spyOn.bind(moduleMocker),
      isMockFunction: moduleMocker.isMockFunction.bind(moduleMocker),
      // jest-mock gained these after Jest 26.
      mocked: moduleMocker.mocked?.bind(moduleMocker) ?? unsupported("mocked"),
      replaceProperty: moduleMocker.replaceProperty?.bind(moduleMocker) ?? unsupported("replaceProperty"),
      clearAllMocks: chain(() => moduleMocker.clearAllMocks()),
      resetAllMocks: chain(() => moduleMocker.resetAllMocks()),
      restoreAllMocks: chain(() => moduleMocker.restoreAllMocks()),
      useFakeTimers: chain((options) => {
        if (options?.legacyFakeTimers === false) throw new Error("[runtime lane] modern fake timers are not supported");
        fakeTimers.useFakeTimers();
      }),
      useRealTimers: chain(() => fakeTimers.useRealTimers()),
      runAllTicks: () => fakeTimers.runAllTicks(),
      runAllImmediates: () => fakeTimers.runAllImmediates(),
      runAllTimers: () => fakeTimers.runAllTimers(),
      runOnlyPendingTimers: () => fakeTimers.runOnlyPendingTimers(),
      advanceTimersByTime: (ms) => fakeTimers.advanceTimersByTime(ms),
      advanceTimersToNextTimer: (steps) => fakeTimers.advanceTimersToNextTimer(steps),
      clearAllTimers: () => fakeTimers.clearAllTimers(),
      getTimerCount: () => fakeTimers.getTimerCount(),
      now: () => fakeTimers.now(),
      getRealSystemTime: () => Date.now(),
      setSystemTime: unsupported("setSystemTime"),
      setTimeout: chain((timeout) => { testTimeout = timeout; }),
      retryTimes: () => jestObject,
      getSeed: () => 0,
      isEnvironmentTornDown: () => false,
    };
    jestObjects.set(from, jestObject);
    return jestObject;
  }

  // jest-circus
  const ROOT = "ROOT_DESCRIBE_BLOCK";
  const makeBlock = (name, parent, mode) => ({ type: "describeBlock", name, parent, mode, children: [], hooks: [] });
  const rootBlock = makeBlock(ROOT, null, undefined);
  let currentBlock = rootBlock;
  let hasFocusedTests = false;
  let currentTest = null;
  function describeWith(mode) {
    return (name, fn) => {
      const block = makeBlock(typeof name === "function" ? name.name : String(name), currentBlock, mode);
      currentBlock.children.push(block);
      const parent = currentBlock;
      currentBlock = block;
      try {
        // jest-circus only logs a describe callback's return value.
        if (fn() !== undefined) harnessErrors.push(`describe "${block.name}" returned a value`);
      } finally {
        currentBlock = parent;
      }
    };
  }
  function testWith(mode) {
    return (name, fn, timeout) => {
      if (currentTest !== null) throw new Error("Tests cannot be nested.");
      if (mode === "only") hasFocusedTests = true;
      currentBlock.children.push({ type: "test", name: String(name), fn, mode, timeout, parent: currentBlock, errors: [] });
    };
  }
  function hookWith(type) {
    return (fn, timeout) => { currentBlock.hooks.push({ type, fn, timeout, parent: currentBlock }); };
  }
  function circusGlobals() {
    const describe = Object.assign(describeWith(undefined), { only: describeWith("only"), skip: describeWith("skip"), each: unsupportedEach });
    const test = Object.assign(testWith(undefined), {
      only: testWith("only"), skip: testWith("skip"), todo: testWith("todo"), each: unsupportedEach, concurrent: unsupportedEach, failing: unsupportedEach,
    });
    return {
      describe, fdescribe: describe.only, xdescribe: describe.skip,
      it: test, test, fit: test.only, xit: test.skip, xtest: test.skip,
      beforeEach: hookWith("beforeEach"), afterEach: hookWith("afterEach"),
      beforeAll: hookWith("beforeAll"), afterAll: hookWith("afterAll"),
    };
  }
  function unsupportedEach() { throw new Error("[runtime lane] .each, .concurrent and .failing are not supported"); }
  function testID(test) {
    const names = [];
    for (let block = test.parent; block !== null && block.parent !== null; block = block.parent) names.unshift(block.name);
    names.push(test.name);
    return names.join(" ");
  }

  function callAsync(fn, timeout, isHook) {
    let timer;
    return new Promise((resolve, reject) => {
      timer = realTimers.setTimeout(() => {
        reject(new Error(`Exceeded timeout of ${timeout} ms for a ${isHook ? "hook" : "test"}.`));
      }, timeout);
      if (fn.length > 0) {
        let settled = false;
        const done = (reason) => {
          if (settled) return;
          settled = true;
          if (reason === undefined || reason === null) resolve();
          else reject(reason instanceof Error ? reason : new Error(`Failed: ${core.util.inspect(reason)}`));
        };
        done.fail = (reason) => done(reason ?? new Error("Failed"));
        try { fn.call({}, done); } catch (error) { reject(error); }
        return;
      }
      let returned;
      try { returned = fn.call({}); } catch (error) { reject(error); return; }
      if (returned !== null && typeof returned === "object" && typeof returned.then === "function") {
        returned.then(() => resolve(), reject);
        return;
      }
      if (!isHook && returned !== undefined) {
        reject(new Error(`test functions can only return Promise or undefined. Returned value: ${core.util.inspect(returned)}`));
        return;
      }
      resolve();
    }).finally(() => realTimers.clearTimeout(timer));
  }

  // Both runners run beforeEach hooks outermost first in declaration order
  // and afterEach hooks innermost first; jasmine runs one block's afterEach
  // hooks in reverse declaration order.
  function eachHooks(test) {
    const beforeEach = [];
    const afterEach = [];
    for (let block = test.parent; block !== null; block = block.parent) {
      beforeEach.unshift(...block.hooks.filter(hook => hook.type === "beforeEach"));
      const after = block.hooks.filter(hook => hook.type === "afterEach");
      afterEach.push(...(jasmine ? after.reverse() : after));
    }
    return { beforeEach, afterEach };
  }

  function createRun(selected, testPath) {
    const results = [];
    const enabled = (test) => !(test.mode === "skip" || test.mode === "todo" ||
      (hasFocusedTests && test.mode !== "only") || !selected.has(testID(test)));
    const hasEnabledTest = (block) => block.children.some(child => child.type === "describeBlock" ? hasEnabledTest(child) : enabled(child));
    async function runTest(test) {
      if (!enabled(test)) return;
      const name = testID(test);
      expect.setState({ currentTestName: name, testPath });
      currentTest = test;
      const { beforeEach, afterEach } = eachHooks(test);
      const started = Date.now();
      jasmine?.startSpec();
      // jest-circus skips the remaining hooks and the test after a failed
      // beforeEach; jasmine's queue runner runs every function.
      for (const hook of beforeEach) {
        if (!jasmine && test.errors.length > 0) break;
        await callAsync(hook.fn, hook.timeout ?? testTimeout, true).catch(error => test.errors.push(error));
      }
      if (jasmine || test.errors.length === 0) {
        await callAsync(test.fn, test.timeout ?? testTimeout, false).catch(error => test.errors.push(error));
      }
      for (const hook of afterEach) {
        await callAsync(hook.fn, hook.timeout ?? testTimeout, true).catch(error => test.errors.push(error));
      }
      jasmine?.endSpec();
      for (const failure of expect.extractExpectedAssertionsErrors()) test.errors.push(failure.error);
      currentTest = null;
      results.push({ name, status: test.errors.length === 0 ? "passed" : "failed", duration: Date.now() - started, errors: test.errors.map(describeError) });
    }
    async function runBlock(block) {
      if (block.mode === "skip" || !hasEnabledTest(block)) return;
      const beforeAll = block.hooks.filter(hook => hook.type === "beforeAll");
      const afterAll = block.hooks.filter(hook => hook.type === "afterAll");
      const blockErrors = [];
      for (const hook of beforeAll) await callAsync(hook.fn, hook.timeout ?? testTimeout, true).catch(error => blockErrors.push(error));
      for (const child of block.children) {
        if (child.type === "describeBlock") await runBlock(child);
        else {
          if (blockErrors.length > 0 && enabled(child)) child.errors.push(...blockErrors);
          await runTest(child);
        }
      }
      for (const hook of afterAll) await callAsync(hook.fn, hook.timeout ?? testTimeout, true).catch(error => harnessErrors.push(`afterAll: ${describeError(error)}`));
    }
    return { results, run: () => runBlock(rootBlock) };
  }

  function describeError(error) {
    if (error instanceof Error || (error !== null && typeof error === "object" && typeof error.message === "string")) {
      const stack = typeof error.stack === "string" ? error.stack : "";
      return stack.includes(error.message) ? stack : `${error.name ?? "Error"}: ${error.message}\n${stack}`;
    }
    return `thrown: ${core.util.inspect(error)}`;
  }

  async function runSuite({ testPath, names }) {
    const { setupFiles, setupFilesAfterEnv } = config;
    const selected = new Set(names);
    const globals = circusGlobals();
    Object.assign(globalThis, globals);
    globalThis.expect = expect;
    if (jasmine) Object.assign(globalThis, jasmine.globals());
    expect.setState({ expand: false, testPath });
    let loadError = null;
    try {
      // jest-runner runs setupFiles, then jestAdapter installs the globals,
      // the legacy fake timers and setupFilesAfterEnv, then the test file.
      for (const file of setupFiles) requireModule(file);
      if (config.fakeTimers === "modern") throw new Error("[runtime lane] modern fake timers are not supported");
      if (config.fakeTimers === "legacy") fakeTimers.useFakeTimers();
      for (const file of setupFilesAfterEnv) requireModule(file);
      requireModule(testPath);
    } catch (error) {
      loadError = error;
    }
    if (loadError !== null) {
      return names.map(name => ({ name, status: "failed", duration: 0, errors: [`Test suite failed to run: ${describeError(loadError)}`] }));
    }
    const run = createRun(selected, testPath);
    await run.run();
    const found = new Set(run.results.map(result => result.name));
    for (const name of names) {
      if (!found.has(name)) run.results.push({ name, status: "missing", duration: 0, errors: ["The suite defined no enabled test with this name"] });
    }
    return run.results;
  }

  return { runSuite, harnessErrors, realTimers };
}
