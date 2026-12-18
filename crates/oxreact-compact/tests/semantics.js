// SPDX-License-Identifier: MIT
// A single expression shared with the reference runtime's dom.eval.
(() => {
  const target = { x: 2 };
  const proxy = new Proxy(target, { get: (o, k) => o[k] * 3 });
  const result = {
    weakRef: typeof WeakRef === "function" && new WeakRef(target).deref() === target,
    finalization: typeof FinalizationRegistry === "function",
    proxy: proxy.x === 6,
    bigint: 2n ** 70n + 1n - 2n ** 70n === 1n,
    coercion: Object.is(-0, -1 / Infinity) && Number.isNaN(Number("x")),
    eval: eval("40 + 2") === 42 && Function("return 7")() === 7,
    intl: typeof Intl === "object" && typeof Intl.DateTimeFormat === "function",
    wasm: typeof WebAssembly === "object" && typeof WebAssembly.compile === "function",
    worker: typeof Worker === "function",
    stack: new Error("probe").stack?.includes("probe") ?? false,
  };
  try {
    result.regexp = new RegExp("(?<=a)(?<word>\\p{L}+)", "u").exec("aβ").groups.word === "β";
  } catch { result.regexp = false; }
  try {
    result.unicodeSets = new RegExp("[\\p{ASCII}&&\\p{Letter}]", "v").test("x");
  } catch { result.unicodeSets = false; }
  return result;
})()
