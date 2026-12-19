// SPDX-License-Identifier: MIT
// Diagnostic only. Force consumption of the strings and alternate the order
// to expose warmup, timer granularity and noise in the raw samples.
(() => {
  const opts = { dateStyle: "long", timeStyle: "medium", timeZone: "UTC" };
  const cached = new Intl.DateTimeFormat("de-DE", opts);
  const start = Date.UTC(2024, 1, 28);
  const modes = {
    cached: n => cached.format(n).length,
    parts: n => cached.formatToParts(n).length,
    fresh: n => new Intl.DateTimeFormat("de-DE", opts).format(n).length,
  };
  const samples = {};
  for (let round = 0; round < 7; ++round) {
    const order = Object.keys(modes);
    if (round % 2) order.reverse();
    for (const key of order) {
      const call = modes[key];
      const count = key === "cached" ? 20000 : 5000;
      let checksum = 0;
      const begin = Date.now();
      for (let i = 0; i < count; ++i) checksum += call(start + i * 60000);
      const ms = Date.now() - begin;
      (samples[key] ??= []).push({count, ms, checksum});
    }
  }
  return JSON.stringify(samples);
})()
