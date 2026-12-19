// SPDX-License-Identifier: MIT
// Every reference is resolved to the binding it denotes. The outer
// constant folds where it is visible; a parameter or block binding with
// the same name never takes its value. Block functions (Annex B) make a
// name ambiguous, so neither binding is trusted.
// expect-kept: return N + 1
// expect-kept: return undefined
// expect-kept: typeof K
// expect-kept: K + 1
const N = 10;
function f(N) {
  return N + 1;
}
log("f", f(1), N * 2);
const u = (function (undefined) {
  return undefined;
})(5);
log("u", u, typeof undefined);
{
  let NaN = 1;
  log("nan", NaN + 1);
}
log("infinity", Infinity - 1, "" + -Infinity);
const K = 1;
function annex() {
  {
    function K() {
      return 2;
    }
  }
  return typeof K;
}
log("annex", annex(), K + 1);
