// SPDX-License-Identifier: MIT
// A conditional whose test is known keeps the test, with its effects, and
// the arm that runs; the other arm never runs and becomes 0. A conditional
// in callee position stays a conditional, so `this` is unchanged.
(function () {
  "use strict";
  const DEBUG = false;
  const MODE = "fast";
  let calls = 0;
  const effect = (v) => {
    calls++;
    return v;
  };
  const pick = (x) => (DEBUG ? effect("debug:" + x) : effect("plain:" + x));
  log(pick(1), pick(2), calls);
  const box = () => ([effect(1)] ? effect("box") : effect("never"));
  log(box(), calls);
  const nested = (n) => (MODE === "fast" ? (DEBUG ? effect(-n) : n * 2) : effect(0));
  log(nested(3), nested(4), calls);
  function ifs(v) {
    if (MODE === "fast") log("fast", v);
    if (DEBUG) {
      log("never");
    } else log("else", v);
    return v;
  }
  log(ifs(5));
  const thisCheck = {
    m() {
      return this === thisCheck;
    },
  };
  log((DEBUG ? null : thisCheck.m)(), thisCheck.m());
  log(typeof (DEBUG ? effect(1) : thisCheck.missing));
})();
