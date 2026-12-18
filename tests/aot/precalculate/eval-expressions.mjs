// SPDX-License-Identifier: MIT
// JavaScript oracle for the precalculation differential test.
//
//   node eval-expressions.mjs            print results as JSON
//   node eval-expressions.mjs --write    regenerate expected.json
//   node eval-expressions.mjs --check    exit 1 if expected.json disagrees
//
// Each `fold` expression of expressions.txt is evaluated in a fresh
// node:vm context, so no case can see another's globals or prototype changes.

import fs from 'node:fs';
import path from 'node:path';
import vm from 'node:vm';
import { fileURLToPath } from 'node:url';

setTimeout(() => {
  console.error('eval-expressions: timed out');
  process.exit(3);
}, 60_000).unref();

const here = path.dirname(fileURLToPath(import.meta.url));
const corpus = path.join(here, 'expressions.txt');
const expectedPath = path.join(here, 'expected.json');

export function encode(v) {
  switch (typeof v) {
    case 'undefined':
      return { type: 'undefined' };
    case 'boolean':
      return { type: 'boolean', value: v };
    case 'number': {
      if (Number.isNaN(v)) return { type: 'number', bits: '7ff8000000000000' };
      const view = new DataView(new ArrayBuffer(8));
      view.setFloat64(0, v);
      return { type: 'number', bits: view.getBigUint64(0).toString(16).padStart(16, '0') };
    }
    case 'string':
      return { type: 'string', units: Array.from({ length: v.length }, (_, i) => v.charCodeAt(i)) };
    case 'object':
      return v === null ? { type: 'null' } : { type: 'object' };
    default:
      return { type: typeof v };
  }
}

export function parseCorpus(text) {
  const cases = [];
  for (const line of text.split('\n')) {
    if (line === '' || line.startsWith('#')) continue;
    const parts = line.split('\t');
    if (parts[0] === 'fold' && parts.length === 2) cases.push({ kind: 'fold', expr: parts[1] });
    else if (parts[0] === 'keep' && parts.length === 3) cases.push({ kind: 'keep', reason: parts[1], expr: parts[2] });
    else throw new Error(`malformed corpus line: ${JSON.stringify(line)}`);
  }
  return cases;
}

function evaluate(expr) {
  const context = vm.createContext({});
  try {
    return encode(vm.runInContext(`[(${expr})][0]`, context, { timeout: 1000 }));
  } catch (error) {
    return { throws: error?.name ?? 'unknown' };
  }
}

const cases = parseCorpus(fs.readFileSync(corpus, 'utf8'))
  .filter((c) => c.kind === 'fold')
  .map((c) => ({ expr: c.expr, result: evaluate(c.expr) }));
const out = { engine: `node ${process.version} (V8 ${process.versions.v8})`, cases };

const mode = process.argv[2];
if (mode === '--write') {
  fs.writeFileSync(expectedPath, `${JSON.stringify(out, null, 1)}\n`);
} else if (mode === '--check') {
  const recorded = JSON.parse(fs.readFileSync(expectedPath, 'utf8'));
  const byExpr = new Map(recorded.cases.map((c) => [c.expr, c.result]));
  let failures = 0;
  for (const c of cases) {
    const want = byExpr.get(c.expr);
    if (JSON.stringify(want) !== JSON.stringify(c.result)) {
      failures++;
      console.error(`mismatch for ${c.expr}: recorded ${JSON.stringify(want)}, live ${JSON.stringify(c.result)}`);
    }
  }
  if (recorded.cases.length !== cases.length) {
    failures++;
    console.error(`expected.json has ${recorded.cases.length} cases, corpus has ${cases.length}`);
  }
  console.log(JSON.stringify({ checked: cases.length, failures, engine: out.engine }));
  process.exit(failures === 0 ? 0 : 1);
} else {
  console.log(JSON.stringify(out));
}
