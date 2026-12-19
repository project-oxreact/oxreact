// SPDX-License-Identifier: MIT
// Runs an original program and its precalculated rewrite in two fresh
// node:vm contexts and compares the observable traces: every log() call
// with typed values, every fetch(), and the final uncaught exception.
//
//   node run-program.mjs ORIGINAL.js REWRITTEN.js
//
// Prints {"equal":bool,"original":[...],"rewritten":[...]} and exits 0
// only when the traces are identical.

import fs from 'node:fs';
import vm from 'node:vm';

setTimeout(() => {
  console.error('run-program: timed out');
  process.exit(3);
}, 60_000).unref();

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

const [original, rewritten] = process.argv.slice(2);
if (!original || !rewritten) {
  console.error('usage: node run-program.mjs ORIGINAL.js REWRITTEN.js');
  process.exit(2);
}
const a = run(original);
const b = run(rewritten);
const equal = JSON.stringify(a) === JSON.stringify(b);
console.log(JSON.stringify({ equal, original: a, rewritten: b }));
process.exit(equal ? 0 : 1);
