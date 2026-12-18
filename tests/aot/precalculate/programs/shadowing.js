// SPDX-License-Identifier: MIT
// A name declared twice anywhere is never folded, even where only one
// declaration is visible; so are shadowed `undefined` and `NaN`.
// expect-kept: N * 2
// expect-kept: typeof undefined
// expect-kept: NaN + 1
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
