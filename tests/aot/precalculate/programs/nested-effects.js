// SPDX-License-Identifier: MIT
// Effects nested in expressions: closures that write, optional chains that
// short-circuit, labelled breaks, switch fall-through, try/finally,
// destructuring defaults that run only for undefined, and arguments that
// alias parameters in sloppy mode. Each makes the written value unknown.
// expect-kept: log("closure", x)
// expect-kept: log("chain", y)
// expect-kept: log("label", z)
// expect-kept: log("switch", s)
// expect-kept: log("default", p, q, x2)
// expect-kept: return p;
function m(a) {
  let x = 1;
  const set = () => {
    x = 2;
  };
  set();
  log("closure", x);
  let y = 3;
  a?.[(y = 4)];
  log("chain", y);
  let z = 5;
  label: {
    if (a) break label;
    z = 6;
  }
  log("label", z);
  let s = 0;
  switch (a) {
    case 1:
      s = 1;
    case 2:
      s += 1;
      break;
    default:
      s = 9;
  }
  log("switch", s);
  let w = 0;
  try {
    w = 1;
    if (a) throw 0;
    w = 2;
  } catch {
    log("caught", w);
  } finally {
    log("finally", w);
  }
  let x2 = 0;
  const [p = (x2 = 5), q = x2] = [a, undefined];
  log("default", p, q, x2);
  log("fixed", 6 * 7);
}
m(undefined);
m({ 4: 1 });
m(1);
m(2);
function args(p) {
  arguments[0] = 9;
  return p;
}
log("arguments", args(1));
