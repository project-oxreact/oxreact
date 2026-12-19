// SPDX-License-Identifier: MIT
(async () => {
  const tests = { js: (a, b) => (a + b) | 0, native: nativeAdd };
  if (typeof WebAssembly === "object") {
    const { instance: direct } = await WebAssembly.instantiate(math);
    const { instance: host } = await WebAssembly.instantiate(calls, { host: { transform: x => x } });
    tests.wasm = direct.exports.add;
    tests.wasmViaJs = host.exports.viaHost;
  }
  const samples = {};
  const count = 20000;
  for (let pass = 0; pass < 12; pass++) {
    const entries = Object.entries(tests);
    if (pass % 2) entries.reverse();
    for (const [name, fn] of entries) {
      let sum = 0;
      const start = nowNs();
      for (let i = 1; i <= count; i++) sum = fn(sum, i);
      const elapsed = nowNs() - start;
      if (sum !== count * (count + 1) / 2) throw new Error("wrong checksum");
      if (pass >= 2) (samples[name] ??= []).push(elapsed / count);
    }
  }
  return JSON.stringify({ count, samples });
})()
