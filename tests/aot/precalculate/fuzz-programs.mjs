// SPDX-License-Identifier: MIT
// Seeded generator of random programs for differential tests of
// precalculation. The programs exercise what the evaluator reasons about:
// reused names in nested scopes, let/var/const and parameters, closures
// that read or write locals, bounded and unbounded loops, merged branches,
// switch, try/catch, labelled breaks, destructuring with defaults, partial
// object and array tables, Annex B block functions, conditionals with known
// tests and calls with literal arguments (specialization evidence). Half
// the programs run inside a strict function, where functions called only
// directly are closed; their calls also omit, spread or pass effectful
// arguments, and some functions escape through `typeof` or `.call`. Every
// program terminates and logs typed values through log().
//
//   node fuzz-programs.mjs --seed N --count N --out DIR
//
// Writes DIR/NNNN.js. The same seed always writes the same programs.

import fs from 'node:fs';
import path from 'node:path';

function mulberry32(seed) {
  let a = seed >>> 0;
  return () => {
    a = (a + 0x6d2b79f5) >>> 0;
    let t = a;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
  };
}

const LITERALS = [
  '0', '-0', '1', '2', '3', '7', '10', '255', '-1', '0.5', '1e21', 'NaN', 'Infinity',
  '""', '"a"', '"1"', '"abc"', '" 2 "', 'true', 'false', 'null', 'undefined', 'void 0', '!0', '!1',
];
const BINARY = ['+', '-', '*', '/', '%', '**', '<', '>', '<=', '>=', '==', '!=', '===', '!==', '&', '|', '^', '<<', '>>', '>>>'];
const LEXICAL = ['a', 'b', 'c', 'x', 'y'];
const PARAMS = ['p', 'q', 'r'];

class Program {
  constructor(seed) {
    this.random = mulberry32(seed);
    this.serial = 0;
    this.lines = [];
    this.functions = [];
  }

  chance(p) {
    return this.random() < p;
  }

  int(lo, hi) {
    return lo + Math.floor(this.random() * (hi - lo + 1));
  }

  pick(list) {
    return list[Math.floor(this.random() * list.length)];
  }

  unique(prefix) {
    this.serial += 1;
    return `${prefix}${this.serial}`;
  }

  /** A literal, parenthesized when it is a unary expression (`-1`, `!0`). */
  literal() {
    const text = this.pick(LITERALS);
    return /^[-!v]/.test(text) ? `(${text})` : text;
  }

  // scope: { names: [{name, assignable, object}], lexical: Set, parent, fn }
  visible(scope, filter = () => true) {
    const out = [];
    const seen = new Set();
    for (let s = scope; s; s = s.parent) {
      for (const v of s.names) {
        if (!seen.has(v.name)) {
          seen.add(v.name);
          if (filter(v)) out.push(v);
        }
      }
    }
    return out;
  }

  expr(scope, depth) {
    if (depth <= 0 || this.chance(0.3)) {
      const names = this.visible(scope, (v) => !v.object && !v.fn);
      if (names.length > 0 && this.chance(0.6)) return this.pick(names).name;
      return this.literal();
    }
    const d = depth - 1;
    switch (this.int(0, 14)) {
      case 0:
      case 1:
        return `(${this.expr(scope, d)} ${this.pick(BINARY)} ${this.expr(scope, d)})`;
      case 2:
        return `(${this.pick(['!', '-', '+', '~', 'typeof ', 'void '])} ${this.expr(scope, d)})`;
      case 3:
        return `(${this.expr(scope, d)} ${this.pick(['&&', '||', '??'])} ${this.expr(scope, d)})`;
      case 4:
        return `(${this.expr(scope, d)} ? ${this.expr(scope, d)} : ${this.expr(scope, d)})`;
      case 5:
        return `\`${this.pick(['', 'v', '-'])}\${${this.expr(scope, d)}}:\${${this.expr(scope, d)}}\``;
      case 6:
        return `((${this.expr(scope, d)}) + "").length`;
      case 7: {
        const tables = this.visible(scope, (v) => v.object);
        if (tables.length === 0) return `id(${this.expr(scope, d)})`;
        const t = this.pick(tables);
        const key = this.pick(t.keys);
        if (this.chance(0.5)) return /^[a-z]/.test(key) ? `${t.name}.${key}` : `${t.name}[${key}]`;
        return `${t.name}[${this.expr(scope, d)}]`;
      }
      case 8:
        return `id(${this.expr(scope, d)})`;
      case 9:
        return `(${this.expr(scope, d)}, ${this.expr(scope, d)})`;
      case 10: {
        const targets = this.visible(scope, (v) => v.assignable);
        if (targets.length === 0) return this.expr(scope, d);
        const t = this.pick(targets).name;
        return this.pick([
          `(${t} = ${this.expr(scope, d)})`,
          `(${t} += ${this.expr(scope, d)})`,
          `(${t} ||= ${this.expr(scope, d)})`,
          `(${t} ??= ${this.expr(scope, d)})`,
          `(${t}++)`,
          `(--${t})`,
        ]);
      }
      case 11: {
        const fns = this.visible(scope, (v) => v.fn);
        if (fns.length === 0) return this.expr(scope, d);
        return `${this.pick(fns).name}()`;
      }
      case 12: {
        const callable = this.functions.filter((f) => f.index < (scope.fnIndex ?? Infinity));
        if (callable.length === 0) return this.expr(scope, d);
        const f = this.pick(callable);
        const args = f.params.map(() => (this.chance(0.7) ? this.literal() : this.expr(scope, d)));
        return `${f.name}(${args.join(', ')})`;
      }
      case 13:
        return `(${this.pick(['K0', 'K1', '!0', 'null', '"s"', ...this.visible(scope, (v) => !v.object && !v.fn).map((v) => v.name)])} ? ${this.expr(scope, d)} : ${this.expr(scope, d)})`;
      default:
        return `"abc"[${this.expr(scope, d)}]`;
    }
  }

  child(scope) {
    return {
      names: [],
      lexical: new Set(),
      parent: scope,
      fnIndex: scope.fnIndex,
      fnScope: scope.fnScope,
      top: false,
      loop: scope.loop,
    };
  }

  declareLexical(scope, assignable) {
    const free = LEXICAL.filter((n) => !scope.lexical.has(n) && !(scope.top && scope.params?.has(n)));
    if (free.length === 0) return null;
    const name = this.pick(free);
    scope.lexical.add(name);
    return name;
  }

  block(scope, depth, count) {
    const out = [];
    for (let i = 0; i < count; i++) out.push(...this.statement(scope, depth));
    return out;
  }

  statement(scope, depth) {
    const e = () => this.expr(scope, this.int(0, 3));
    const nested = (s) => this.block(s, depth - 1, this.int(1, 3)).map((l) => `  ${l}`);
    const choice = depth <= 0 ? this.int(0, 4) : this.int(0, 24);
    switch (choice) {
      case 0:
      case 1: {
        const kind = this.pick(['let', 'const', 'let']);
        const name = this.declareLexical(scope);
        if (!name) return [`log(${e()});`];
        const init = e();
        scope.names.push({ name, assignable: kind === 'let' });
        return [`${kind} ${name} = ${init};`];
      }
      case 2: {
        const name = this.unique('v');
        const init = this.chance(0.8) ? ` = ${e()}` : '';
        // var is function-scoped: visible in every enclosing block of the function.
        let s = scope;
        while (s.parent && !s.top) s = s.parent;
        s.names.push({ name, assignable: true });
        return [`var ${name}${init};`];
      }
      case 3:
      case 4:
        return [`log(${e()}, ${e()});`];
      case 5: {
        const targets = this.visible(scope, (v) => v.assignable);
        if (targets.length === 0) return [`log(${e()});`];
        const t = this.pick(targets).name;
        return [`${t} ${this.pick(['=', '+=', '-=', '*=', '||=', '&&=', '??=', '|='])} ${e()};`];
      }
      case 6:
      case 7: {
        const test = this.chance(0.3) ? this.pick(['K0', 'K1', 'true', 'false', '0', '"x"']) : e();
        const then = nested(this.child(scope));
        const lines = [`if (${test}) {`, ...then, '}'];
        if (this.chance(0.6)) {
          lines[lines.length - 1] = '} else {';
          lines.push(...nested(this.child(scope)), '}');
        }
        return lines;
      }
      case 8: {
        const inner = this.child(scope);
        const counter = this.unique('i');
        const bound = this.chance(0.7) ? String(this.int(0, 6)) : `(${e()}) % 5`;
        inner.names.push({ name: counter, assignable: false });
        inner.loop = true;
        return [`for (let ${counter} = 0; ${counter} < ${bound}; ${counter}++) {`, ...nested(inner), '}'];
      }
      case 9: {
        const counter = this.unique('w');
        const inner = this.child(scope);
        inner.names.push({ name: counter, assignable: false });
        inner.loop = true;
        const bound = this.int(0, 12);
        const step = this.int(1, 4);
        const body = nested(inner);
        if (this.chance(0.5)) {
          return [`let ${counter} = 0;`, `while (${counter} < ${bound}) {`, ...body, `  ${counter} += ${step};`, '}', `log(${counter});`];
        }
        return [`let ${counter} = 0;`, 'do {', ...body, `  ${counter} += ${step};`, `} while (${counter} < ${bound});`, `log(${counter});`];
      }
      case 10: {
        const lines = [`switch (${e()}) {`];
        // Case bodies share one scope: give each its own block.
        for (const label of [this.pick(['1', '"a"', '0', 'true']), this.pick(['2', 'null', 'K0'])]) {
          lines.push(`  case ${label}: {`, ...nested(this.child(scope)).map((l) => `  ${l}`), '  }');
          if (this.chance(0.6)) lines.push('    break;');
        }
        lines.push('  default: {', ...nested(this.child(scope)).map((l) => `  ${l}`), '  }', '}');
        return lines;
      }
      case 11: {
        const body = nested(this.child(scope));
        if (this.chance(0.4)) body.push(`  if (${e()}) null.x;`);
        const handler = this.child(scope);
        handler.lexical.add('err');
        handler.names.push({ name: 'err', assignable: false, object: false });
        const lines = ['try {', ...body, '} catch (err) {', '  log(err instanceof TypeError);', ...nested(handler), '}'];
        if (this.chance(0.3)) lines.push('finally {', ...nested(this.child(scope)), '}');
        return lines;
      }
      case 12: {
        const label = this.unique('L');
        // One block: both halves share its scope.
        const inner = this.child(scope);
        const head = nested(inner);
        const test = this.expr(inner, this.int(0, 3));
        return [`${label}: {`, ...head, `  if (${test}) break ${label};`, ...nested(inner), '}'];
      }
      case 13: {
        const [d, s1, s2] = [e(), this.pick(['undefined', e()]), e()];
        const name = this.declareLexical(scope);
        const other = this.declareLexical(scope);
        if (!name || !other) return [`log(${d});`];
        const line = this.chance(0.5)
          ? `let [${name} = ${d}, ${other}] = [${s1}, ${s2}];`
          : `let { k: ${name} = ${d}, ...${other} } = { k: ${s1}, m: ${s2} };`;
        scope.names.push({ name, assignable: true }, { name: other, assignable: true });
        return [line];
      }
      case 14: {
        const targets = this.visible(scope, (v) => v.assignable);
        if (targets.length < 2) return [`log(${e()});`];
        const [a, b] = [this.pick(targets).name, this.pick(targets).name];
        return this.chance(0.5) ? [`[${a}, ${b} = ${e()}] = [${b}, ${this.pick(['undefined', e()])}];`] : [`({ k: ${a} = ${e()} } = { k: ${this.pick(['undefined', e()])} });`];
      }
      case 15: {
        const name = this.unique('T');
        const keys = ['k', 'm', 'n'];
        const props = [`k: ${e()}`];
        if (this.chance(0.4)) props.push(`...(${e()} ? { m: ${e()} } : { n: ${e()} })`);
        props.push(`m: ${e()}`);
        if (this.chance(0.3)) props.push(`[${e()}]: ${e()}`);
        scope.names.push({ name, assignable: false, object: true, keys });
        return [`const ${name} = { ${props.join(', ')} };`, `log(${name}.k, ${name}.m, ${name}.n);`];
      }
      case 16: {
        const name = this.unique('A');
        const elements = [e(), this.chance(0.3) ? '' : e(), e()];
        scope.names.push({ name, assignable: false, object: true, keys: ['length', '0', '1'] });
        return [`const ${name} = [${elements.join(', ')}];`, `log(${name}[0], ${name}.length, ${name}[1], ${name}[2]);`];
      }
      case 17: {
        const name = this.unique('g');
        const body = e();
        scope.names.push({ name, assignable: false, fn: true });
        return [`const ${name} = () => ${body};`, `log(${name}());`];
      }
      case 18: {
        const targets = this.visible(scope, (v) => v.assignable);
        if (targets.length === 0) return [`log(${e()});`];
        const name = this.unique('h');
        const t = this.pick(targets).name;
        scope.names.push({ name, assignable: false, fn: true });
        return [`const ${name} = () => { ${t} = ${e()}; };`, `if (${e()}) ${name}();`, `log(${t});`];
      }
      case 19: {
        if (scope.loop) return [`log(${e()});`];
        return [`if (${e()}) return ${e()};`];
      }
      case 20: {
        // Annex B: a block function is also a var of the enclosing function.
        const name = this.pick(['a', 'b', 'f0', 'x']);
        return ['{', `  function ${name}() { return ${this.literal()}; }`, '}', `log(typeof ${name});`];
      }
      case 21: {
        // Sloppy-mode `arguments` aliases simple parameters.
        if (!scope.fnScope || scope.fnScope.params.size === 0) return [`log(${e()});`];
        return [`arguments[${this.int(0, 2)}] = ${e()};`, `log(arguments.length, ${this.pick([...scope.fnScope.params])});`];
      }
      case 22: {
        const name = this.unique('C');
        const targets = this.visible(scope, (v) => v.assignable);
        const write = targets.length > 0 && this.chance(0.5) ? `${this.pick(targets).name} = ${e()}; ` : '';
        return [
          `class ${name} {`,
          `  static s = ${e()};`,
          `  m() { ${write}return ${e()}; }`,
          '}',
          `log(${name}.s, new ${name}().m());`,
        ];
      }
      case 23: {
        const name = this.unique('G');
        return [`function* ${name}() { yield ${e()}; yield ${e()}; }`, `log([...${name}()].length);`];
      }
      default:
        return ['{', ...nested(this.child(scope)), '}'];
    }
  }

  generate() {
    const strict = this.chance(0.5);
    const header = ['// SPDX-License-Identifier: MIT', '// Generated by fuzz-programs.mjs.'];
    const lines = ['let ticks = 0;', 'function tick(v) { ticks++; log("tick", v); return v; }', 'function id(v) { return v; }'];
    lines.push(`const K0 = ${this.literal()};`, `const K1 = (K0 ${this.pick(BINARY)} ${this.literal()});`);
    const global = { names: [{ name: 'K0' }, { name: 'K1' }], lexical: new Set(['K0', 'K1']), parent: null, top: true, fnIndex: Infinity };
    const count = this.int(1, 4);
    for (let i = 0; i < count; i++) {
      const name = `f${i}`;
      const params = PARAMS.slice(0, this.int(0, 3));
      const scope = {
        names: params.map((p) => ({ name: p, assignable: true })),
        lexical: new Set(),
        params: new Set(params),
        parent: global,
        top: true,
        fnIndex: i,
      };
      scope.fnScope = scope;
      const body = this.block(scope, 3, this.int(3, 9)).map((l) => `  ${l}`);
      lines.push(`function ${name}(${params.join(', ')}) {`, ...body, `  return ${this.expr(scope, 2)};`, '}');
      this.functions.push({ name, params, index: i });
    }
    for (const f of this.functions) {
      const literal = f.params.map(() => this.literal());
      const calls = this.int(1, 3);
      for (let c = 0; c < calls; c++) {
        let args = c === 0 || this.chance(0.7) ? [...literal] : f.params.map(() => this.literal());
        if (args.length > 0 && this.chance(0.15)) args = args.slice(0, -1);
        if (args.length > 0 && this.chance(0.1)) args[0] = `tick(${args[0]})`;
        let call = `${f.name}(${args.join(', ')})`;
        if (this.chance(0.08)) call = `${f.name}(...[${args.join(', ')}])`;
        else if (this.chance(0.05)) call = `${f.name}.call(null, ${args.join(', ')})`;
        lines.push(`try { log(${call}); } catch (error) { log("threw", error instanceof Error); }`);
      }
      if (this.chance(0.05)) lines.push(`log(typeof ${f.name});`);
    }
    lines.push('log(ticks);');
    if (!strict) return `${[...header, ...lines].join('\n')}\n`;
    return `${[...header, '(function () {', '"use strict";', ...lines, '})();'].join('\n')}\n`;
  }
}

const args = process.argv.slice(2);
const value = (name, fallback) => {
  const i = args.indexOf(name);
  return i >= 0 ? args[i + 1] : fallback;
};
const seed = Number(value('--seed', '1'));
const count = Number(value('--count', '10'));
const out = value('--out');
if (!out || !Number.isInteger(seed) || !Number.isInteger(count)) {
  console.error('usage: node fuzz-programs.mjs --seed N --count N --out DIR');
  process.exit(2);
}
fs.mkdirSync(out, { recursive: true });
for (let i = 0; i < count; i++) {
  const program = new Program(seed * 100_003 + i).generate();
  fs.writeFileSync(path.join(out, `${String(i).padStart(4, '0')}.js`), program);
}
