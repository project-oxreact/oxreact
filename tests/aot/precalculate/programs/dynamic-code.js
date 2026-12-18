// SPDX-License-Identifier: MIT
// Direct eval makes every name dynamic in this source: nothing that names
// a binding may fold, while closed literals still can.
// expect-kept: X + 1
const X = 1;
function g(src) {
  eval(src);
  return X + 1;
}
log("eval", g("var X = 41"), 2 * 3);
