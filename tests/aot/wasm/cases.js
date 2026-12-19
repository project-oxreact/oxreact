// SPDX-License-Identifier: MIT
// Identical async function body executed by V8 and by QuickJS-ng.
(async () => {
  const W = WebAssembly;
  const result = {};
  const module = await W.compile(empty);
  result.compileChain = await W.compile(empty).then(W.instantiate).then(i => i instanceof W.Instance);
  result.compileType = module instanceof W.Module;
  const { instance, module: compiled } = await W.instantiate(math);
  result.instantiateBytes = instance instanceof W.Instance && compiled instanceof W.Module;
  const { add, div, put, load } = instance.exports;
  result.exportShape = Object.isFrozen(instance.exports) && Object.getPrototypeOf(instance.exports) === null;
  result.arity = add.length;
  result.wrap = add(2147483647, 1);
  result.coerce = [add("3", 4.9), add(5), add(undefined, 8, 9), div(-11, 2)];
  result.void = put(0, 73) === undefined;
  result.stored = load(0);
  const fresh = new W.Instance(compiled);
  result.independentMemory = fresh.exports.load(0);
  result.sharedExports = load(0);
  const padded = new Uint8Array(math.length + 4);
  padded.set(math, 2);
  const pending = W.compile(new Uint8Array(padded.buffer, 2, math.length));
  padded.fill(0);
  result.snapshot = new W.Instance(await pending).exports.add(3, -12);
  result.syncConstructor = new W.Instance(new W.Module(math.buffer)).exports.add(-3, 7);
  result.nontrivial = 0;
  for (let i = 0; i < 128; i++) result.nontrivial = add(result.nontrivial, div(i * 12345, i + 1));

  async function errorKind(fn) {
    try { await fn(); } catch (e) {
      for (const E of [W.CompileError, W.LinkError, W.RuntimeError, TypeError]) if (e instanceof E) return E.name;
      throw e;
    }
    throw new Error("expected exception");
  }
  result.badMagic = await errorKind(() => W.compile(Uint8Array.of(1, 2, 3)));
  result.invalidBody = await errorKind(() => W.compile(invalid));
  result.badSource = await errorKind(() => W.compile("invalid"));
  result.dataView = await errorKind(() => W.compile(new DataView(empty.buffer)));
  result.badModule = await errorKind(() => new W.Instance({}));
  result.divisionTrap = await errorKind(() => div(10, 0));
  result.outOfBounds = await errorKind(() => load(65536));
  result.trappingStart = await errorKind(() => W.instantiate(trappingStart));
  result.afterTrap = div(9, 3);
  result.missingImport = await errorKind(() => W.instantiate(calls, { host: {} }));
  const thrown = {};
  const imported = await W.instantiate(calls, { host: { transform(n) {
    if (n === -1) throw thrown;
    return n * n + 3;
  } } });
  const { apply } = imported.instance.exports;
  result.callback = apply(8);
  result.sameException = false;
  try { apply(-1); } catch (e) { result.sameException = e === thrown; }
  result.afterException = apply(11);
  return JSON.stringify(result);
})()
