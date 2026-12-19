// SPDX-License-Identifier: MIT
// Functions that strict code only ever calls directly know what every call
// passes: parameters are proven, not guarded. Arguments with effects still
// run at the call, in order, once. 0 and -0 differ; every NaN is the same.
// A default that reads a later parameter still meets its TDZ. A function
// that escapes stays generic.
(function () {
  "use strict";
  const LABEL = "v" + 1;
  const order = [];
  const tick = (v) => {
    order.push(v);
    return v;
  };
  function mode(kind, scale) {
    if (kind === "wide") {
      return scale * 2;
    }
    return kind === "narrow" ? scale : -1;
  }
  log(LABEL, mode("wide", 3), mode("wide", 3));
  function sign(z) {
    return 1 / z;
  }
  log(sign(-0), sign(-0));
  function nan(n) {
    return [n !== n, Object.is(n, NaN), typeof n];
  }
  log(...nan(NaN), ...nan(0 / 0));
  function optional(a, b) {
    return b === undefined ? "none:" + a : "some:" + b;
  }
  log(optional(1), optional(1, void 0));
  function effects(a, b) {
    return order.join() + ":" + a + b;
  }
  log(effects(tick(1), "x"), effects(tick(2), "x"));
  function tdz(a = later, later) {
    return [a, later];
  }
  try {
    log(tdz(undefined, 1));
  } catch (e) {
    log(e instanceof ReferenceError);
  }
  try {
    log(tdz(undefined, 1));
  } catch (e) {
    log(e.constructor.name);
  }
  const counter = {
    n: 0,
    get value() {
      this.n++;
      return this.n;
    },
  };
  function reads(o, k) {
    return k === "value" ? o[k] + o[k] : 0;
  }
  log(reads(counter, "value"), reads(counter, "value"), counter.n);
  function loop(limit) {
    let s = 0;
    for (let i = 0; i < limit; i++) s += i;
    return s;
  }
  log(loop(4), loop(4));
  function chain(x) {
    return next(x + 1);
  }
  function next(y) {
    return y * 10;
  }
  log(chain(2));
  function gen(start) {
    return function* () {
      yield start;
      yield start + 1;
    };
  }
  log([...gen(5)()].join());
  function open(p) {
    return p === 1 ? "one" : "other";
  }
  log(open(1), [1, 2].map(open).join());
  const arrow = (flag, n) => {
    if (flag) return n + 1;
    return n - 1;
  };
  log(arrow(true, 1), arrow(true, 1), arrow.length === undefined);
})();
