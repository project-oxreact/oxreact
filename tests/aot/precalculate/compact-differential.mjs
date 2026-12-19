// SPDX-License-Identifier: MIT
// Runs programs as classic scripts in the compact runtime from verified
// QuickJS-ng bytecode, each original against its precalculated rewrite,
// and compares the observable traces.
//
//   node compact-differential.mjs --cli BIN --compact BIN --work DIR \
//     ORIGINAL REWRITTEN [ORIGINAL REWRITTEN ...]
//
// Each program is packed by `oxreact build --runtime compact`, which
// compiles it to bytecode; the pack must carry a bytecode manifest entry for
// it. The pack runs headless and `events` (every log() call with typed
// values) is read back. An uncaught exception ends the run: its error line
// is compared instead. A program that fails to build counts as a mismatch.
// Each build's directory is removed once its pack has run, since a build
// copies the runtime binary. Prints one JSON line per pair and exits 0 only
// when every pair matched.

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
if (args.length === 0 || args.length % 2 !== 0) {
  console.error('usage: node compact-differential.mjs --cli BIN --compact BIN --work DIR ORIGINAL REWRITTEN ...');
  process.exit(2);
}

// Same encoding as run-program.mjs, in page script.
const page = `<!doctype html><body><script>
globalThis.events = [];
const encode = (v) => {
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
};
globalThis.log = (...values) => events.push(['log', ...values.map(encode)]);
globalThis.secrets = { token: 'runtime-only' };
globalThis.fetch = (url) => { events.push(['fetch', String(url)]); return { then() {} }; };
</script><script src="./program.js"></script></body>
`;

function run(source, dir) {
  try {
    return build(source, dir);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
}

function build(source, dir) {
  fs.rmSync(dir, { recursive: true, force: true });
  fs.mkdirSync(path.join(dir, 'web'), { recursive: true });
  fs.writeFileSync(path.join(dir, 'package.json'), '{"name":"precalc-differential","version":"0.0.0","private":true}\n');
  fs.writeFileSync(path.join(dir, 'web', 'index.html'), page);
  fs.writeFileSync(path.join(dir, 'web', 'program.js'), source);
  const pack = path.join(dir, 'app.oxpak');
  try {
    execFileSync(cli, [
      'build', dir, '--skip-app-build', '--dist', path.join(dir, 'web'), '--runtime', 'compact',
      '--developer-hooks', '--no-installer', '--out', path.join(dir, 'app'), '--oxpak-out', pack,
    ], { stdio: 'pipe', timeout: 120_000 });
  } catch (error) {
    const line = String(error.stderr ?? error.message).split('\n').find((l) => l.startsWith('error')) ?? '';
    return { build: line || String(error.message).split('\n')[0] };
  }
  const bytes = fs.readFileSync(pack).toString('latin1');
  const entry = /"url":"\/program\.js","imports":\[\],"artifact":"\/__oxreact_aot\/[0-9a-f]+\.qbc"/;
  if (!entry.test(bytes)) return { build: 'pack has no bytecode for program.js' };
  try {
    const out = execFileSync(compact, ['--pack', pack, '--headless', '--eval', 'JSON.stringify(events)'], {
      stdio: 'pipe',
      timeout: 60_000,
    }).toString();
    const report = JSON.parse(out);
    if (report.bytecodeManifest !== true) throw new Error('runtime did not load the bytecode manifest');
    return { events: JSON.parse(report.results[0]) };
  } catch (error) {
    if (error.status === undefined || error.status === null) throw error;
    // The error class and message, without engine source positions.
    const line = String(error.stderr)
      .split('\n')
      .find((l) => /^[A-Za-z]*Error: /.test(l));
    return { uncaught: line ?? `exit ${error.status}` };
  }
}

let failures = 0;
for (let i = 0; i < args.length; i += 2) {
  const [original, rewritten] = [args[i], args[i + 1]];
  const a = run(fs.readFileSync(original, 'utf8'), path.join(work, `${i / 2}-original`));
  const b = run(fs.readFileSync(rewritten, 'utf8'), path.join(work, `${i / 2}-rewritten`));
  const equal = a.build === undefined && JSON.stringify(a) === JSON.stringify(b);
  if (!equal) failures += 1;
  console.log(JSON.stringify({ program: path.basename(original), equal, original: a, rewritten: b }));
}
process.exit(failures === 0 ? 0 : 1);
