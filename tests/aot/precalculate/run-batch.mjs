// SPDX-License-Identifier: MIT
// Batch form of run-program.mjs: compares every ORIGINAL/REWRITTEN pair in
// one node process, each run in two fresh node:vm contexts.
//
//   node run-batch.mjs ORIGINAL REWRITTEN [ORIGINAL REWRITTEN ...]
//
// Prints one JSON line per diverging pair, then a summary line, and exits
// 0 only when every pair matched.

import fs from 'node:fs';
import vm from 'node:vm';

setTimeout(() => {
  console.error('run-batch: timed out');
  process.exit(3);
}, 600_000).unref();

function encode(v) {
  switch (typeof v) {
    case 'number': {
      if (Number.isNaN(v)) return ['number', 'NaN'];
      const view = new DataView(new ArrayBuffer(8));
      view.setFloat64(0, v);
      return ['number', view.getBigUint64(0).toString(16)];
    }
    case 'object':
      return v === null ? ['null'] : ['object', Object.prototype.toString.call(v)];
    case 'function':
      return ['function'];
    default:
      return [typeof v, String(v)];
  }
}

function run(file) {
  const trace = [];
  const context = vm.createContext({
    log: (...args) => {
      // A runaway rewrite fails the comparison instead of exhausting memory.
      if (trace.length >= 200_000) throw new RangeError('trace limit');
      trace.push(['log', ...args.map(encode)]);
    },
    secrets: { token: 'runtime-only' },
    fetch: (url) => {
      trace.push(['fetch', String(url)]);
      return { then() {} };
    },
  });
  try {
    vm.runInContext(fs.readFileSync(file, 'utf8'), context, { filename: 'program.js', timeout: 5000 });
  } catch (error) {
    trace.push(['uncaught', error?.name ?? 'unknown', String(error?.message)]);
  }
  return trace;
}

const pairs = process.argv.slice(2);
if (pairs.length === 0 || pairs.length % 2 !== 0) {
  console.error('usage: node run-batch.mjs ORIGINAL REWRITTEN [ORIGINAL REWRITTEN ...]');
  process.exit(2);
}
let failures = 0;
for (let i = 0; i < pairs.length; i += 2) {
  const a = run(pairs[i]);
  const b = run(pairs[i + 1]);
  if (JSON.stringify(a) !== JSON.stringify(b)) {
    failures += 1;
    console.log(JSON.stringify({ original: pairs[i], rewritten: pairs[i + 1], a, b }));
  }
}
console.log(JSON.stringify({ pairs: pairs.length / 2, failures }));
process.exit(failures === 0 ? 0 : 1);
