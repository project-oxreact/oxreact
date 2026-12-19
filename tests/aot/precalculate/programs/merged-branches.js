// SPDX-License-Identifier: MIT
// Branches merge: a value both sides agree on is known after them, one
// they disagree on is not. A constant test decides which side runs.
// expect-kept: log("one-sided", u)
// expect-kept: log("logical", q)
const DEBUG = false;
const LEVEL = 2;
function f(flag) {
  let t = 1;
  if (flag) {
    t = 2;
  } else {
    t = 2;
  }
  log("agree", t * 1);
  let u = 1;
  if (flag) u = 5;
  log("one-sided", u);
  let r = 0;
  if (DEBUG) r = 1;
  else r = 4;
  log("constant", r + 0);
  let m = flag ? 3 : 3;
  log("conditional", m);
  let q = 0;
  flag && (q = 1);
  log("logical", q);
  let s = 0;
  DEBUG || (s = 4);
  log("short-circuit", s + 0);
  let v = LEVEL > 1 ? "verbose" : "quiet";
  log("level", v + "");
  if (LEVEL === 2) log("two");
  else if (LEVEL === 3) log("three");
  else log("other");
}
f(true);
f(false);
