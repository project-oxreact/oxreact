// SPDX-License-Identifier: MIT
// Probe-specific policy checks. Never send nonterminating fixtures to V8.
(async () => {
  const W = WebAssembly;
  const checked = [];
  async function reject(name, fn, type, message) {
    try { await fn(); } catch (e) {
      if (!(e instanceof type) || !message.test(e.message)) throw e;
      checked.push(name);
      return;
    }
    throw new Error("expected rejection for " + name);
  }
  await reject("module size", () => W.compile(new Uint8Array(65537)), W.CompileError, /64 KiB/);
  await reject("unsupported ABI", () => W.compile(unsupported), W.CompileError, /i32/);
  await reject("initial memory", () => W.instantiate(oversize), W.RuntimeError, /memory/i);
  await reject("start fuel", () => W.instantiate(spinStart), W.RuntimeError, /fuel/i);
  const { instance } = await W.instantiate(math);
  const { grow, spin, add } = instance.exports;
  if (grow(15) !== 1 || grow(1) !== -1) throw new Error("linear memory limit");
  checked.push("memory growth");
  await reject("call fuel", () => spin(), W.RuntimeError, /fuel/i);
  if (add(4, 7) !== 11) throw new Error("post-trap recovery");
  checked.push("post-trap recovery");
  const { instance: recursive } = await W.instantiate(calls, { host: {
    transform(n) { return recursive.exports.apply(n + 1); }
  } });
  await reject("reentry", () => recursive.exports.apply(0), W.RuntimeError, /reentrant/);
  const emptyModule = await W.compile(empty);
  await reject("instance count", () => {
    for (let i = 0; i < 33; i++) new W.Instance(emptyModule);
  }, RangeError, /quota/);
  await reject("module count", () => {
    for (let i = 0; i < 33; i++) new W.Module(empty);
  }, W.CompileError, /quota/);
  return JSON.stringify(checked);
})()
