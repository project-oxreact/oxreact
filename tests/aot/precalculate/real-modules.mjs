// SPDX-License-Identifier: MIT
// Real module evaluation: packs a built app's original dist and each
// precalculated variant of it with `oxreact build --runtime compact`, runs
// every pack headless from verified QuickJS-ng bytecode through the same
// interaction trace, and compares what the document shows after each step.
//
//   node real-modules.mjs --cli BIN --compact BIN --work DIR CASE [CASE ...]
//
// A CASE directory holds `original/` and any number of variant
// directories, each a complete dist (index.html and assets). The trace
// snapshots the body, then clicks the first interactive elements one by
// one and types into the first text field, snapshotting after each step.
//
// Random element IDs (nanoid's 21 characters, as Excalidraw makes them)
// are renamed in order of appearance before comparing. The original and
// each variant run `--runs` times (3). A variant run matches when some run
// of the original gave exactly the same results; apps whose own runs
// differ (timers, layout timing, randomness) are `stable: false`, with the
// number of distinct original `behaviors`. An unmatched variant run makes
// the original run again, up to 8 more times per app, before it counts as
// a divergence. Prints one JSON line per app with pack, bytecode and
// source bytes per variant. Exits 0 only when every dist built and every
// variant run matched. Build directories are removed after their runs.

import { execFileSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

const args = process.argv.slice(2);
const option = (name) => {
  const i = args.indexOf(name);
  if (i < 0 || i + 1 >= args.length) {
    console.error(`missing ${name}`);
    process.exit(2);
  }
  const [value] = args.splice(i, 2).slice(1);
  return value;
};
const cli = option('--cli');
const compact = option('--compact');
const work = option('--work');
const count = args.includes('--runs') ? Number(option('--runs')) : 3;
if (args.length === 0) {
  console.error('usage: node real-modules.mjs --cli BIN --compact BIN --work DIR CASE [CASE ...]');
  process.exit(2);
}

const snapshot = '(() => document.body ? document.body.innerHTML : "")()';
const interactive = "[...document.querySelectorAll('button, [role=button], input[type=checkbox], a[href]')]";
const trace = [{ wait: 50 }, { eval: snapshot }];
for (let i = 0; i < 8; i++) {
  trace.push(
    {
      eval: `(() => { const e = ${interactive}[${i}]; if (!e) return 'none'; e.click(); return e.tagName + ':' + (e.textContent || '').trim().slice(0, 24); })()`,
    },
    { wait: 40 },
    { eval: snapshot },
  );
}
trace.push(
  {
    eval: `(() => { const e = document.querySelector('input:not([type]), input[type=text], textarea'); if (!e) return 'none'; const set = Object.getOwnPropertyDescriptor(Object.getPrototypeOf(e), 'value').set; set.call(e, 'precalc'); e.dispatchEvent(new Event('input', { bubbles: true })); e.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true })); return 'typed'; })()`,
  },
  { wait: 40 },
  { eval: snapshot },
);

const nanoid = /(?<=[="#(])([A-Za-z0-9_-]{21})(?=-[a-zA-Z]|["')])/g;
function normalize(results) {
  if (!Array.isArray(results)) return JSON.stringify(results);
  const names = new Map();
  const rename = (id) => {
    if (!/[0-9A-Z]/.test(id)) return id;
    if (!names.has(id)) names.set(id, `id${names.size}`);
    return names.get(id);
  };
  return JSON.stringify(results.map((r) => (typeof r === 'string' ? r.replace(nanoid, rename) : r)));
}

function inspect(pack) {
  const out = execFileSync(cli, ['inspect', '--dump-pack', pack, '--json'], { stdio: 'pipe', timeout: 60_000 });
  const entries = JSON.parse(out.toString()).pack.entries;
  const sum = (test) => entries.filter((e) => test(e.path)).reduce((n, e) => n + e.data_len, 0);
  return {
    pack: fs.statSync(pack).size,
    bytecode: sum((p) => p.endsWith('.qbc')),
    source: sum((p) => p.endsWith('.js') && !p.startsWith('/__oxreact')),
  };
}

function build(dist, dir) {
  fs.rmSync(dir, { recursive: true, force: true });
  fs.mkdirSync(dir, { recursive: true });
  fs.writeFileSync(path.join(dir, 'package.json'), '{"name":"precalc-real","version":"0.0.0","private":true}\n');
  const pack = path.join(dir, 'app.oxpak');
  try {
    execFileSync(cli, [
      'build', dir, '--skip-app-build', '--dist', dist, '--runtime', 'compact',
      '--developer-hooks', '--no-installer', '--out', path.join(dir, 'app'), '--oxpak-out', pack,
    ], { stdio: 'pipe', timeout: 300_000 });
  } catch (error) {
    const line = String(error.stderr ?? error.message).split('\n').find((l) => l.startsWith('error')) ?? '';
    return { build: line || String(error.message).split('\n')[0] };
  }
  // The pack is all a run needs; the built app holds a copy of the runtime.
  fs.rmSync(path.join(dir, 'app'), { recursive: true, force: true });
  const steps = path.join(dir, 'trace.json');
  fs.writeFileSync(steps, JSON.stringify(trace));
  return { pack, steps, bytes: inspect(pack) };
}

function play({ pack, steps }) {
  try {
    const out = execFileSync(compact, ['--pack', pack, '--headless', '--trace', steps], {
      stdio: 'pipe',
      timeout: 120_000,
      maxBuffer: 1 << 28,
    });
    const report = JSON.parse(out.toString());
    if (report.bytecodeManifest !== true) throw new Error('runtime did not load the bytecode manifest');
    return report.results;
  } catch (error) {
    if (error.status === undefined || error.status === null) throw error;
    const line = String(error.stderr).split('\n').find((l) => /Error: /.test(l));
    return { uncaught: line ?? `exit ${error.status}` };
  }
}

function firstDifference(a, b) {
  const at = Array.isArray(a) && Array.isArray(b) ? a.findIndex((x, i) => JSON.stringify(x) !== JSON.stringify(b[i])) : -1;
  const show = (x) => String(JSON.stringify(x)).slice(0, 300);
  return { firstDifference: at, detail: at >= 0 ? [show(a[at]), show(b[at])] : [show(a), show(b)] };
}

// A variant run matches when some run of the original produced exactly the
// same (normalized) results. When a variant run matches none yet, the
// original runs again, up to `retries` more times per app, so that a rare
// timing outcome of the app itself is told apart from a divergence.
const retries = 8;
let failures = 0;
for (const dir of args) {
  const name = path.basename(dir);
  const variants = fs.readdirSync(dir).filter((v) => v !== 'original' && fs.statSync(path.join(dir, v)).isDirectory()).sort();
  const line = { app: name, variants: {} };
  const scratch = path.join(work, name);
  try {
    const original = build(path.join(dir, 'original'), path.join(scratch, 'original'));
    if (original.build) {
      failures += 1;
      line.original = original;
      continue;
    }
    const runs = Array.from({ length: count }, () => play(original));
    const behaviors = new Set(runs.map(normalize));
    line.stable = behaviors.size === 1;
    line.steps = Array.isArray(runs[0]) ? runs[0].length : 0;
    line.clicked = Array.isArray(runs[0]) ? runs[0].filter((r, i) => i % 3 === 2 && typeof r === 'string' && r.includes(':')).length : 0;
    line.original = original.bytes;
    let extra = 0;
    for (const v of variants) {
      const variant = build(path.join(dir, v), path.join(scratch, v));
      if (variant.build) {
        failures += 1;
        line.variants[v] = variant;
        continue;
      }
      let matched = 0;
      let unmatched;
      for (let i = 0; i < count; i++) {
        const result = play(variant);
        const key = normalize(result);
        while (!behaviors.has(key) && extra < retries) {
          extra += 1;
          const again = play(original);
          runs.push(again);
          behaviors.add(normalize(again));
        }
        if (behaviors.has(key)) matched += 1;
        else unmatched ??= result;
      }
      fs.rmSync(path.join(scratch, v), { recursive: true, force: true });
      const equal = matched === count;
      if (!equal) failures += 1;
      line.variants[v] = { equal, matched, runs: count, bytes: variant.bytes };
      if (!equal) Object.assign(line.variants[v], firstDifference(runs[0], unmatched));
    }
    line.originalRuns = runs.length;
    line.behaviors = behaviors.size;
  } finally {
    fs.rmSync(scratch, { recursive: true, force: true });
    console.log(JSON.stringify(line));
  }
}
process.exit(failures === 0 ? 0 : 1);
