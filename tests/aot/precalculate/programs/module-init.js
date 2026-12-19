// SPDX-License-Identifier: MIT
// A function declaration exists before any statement runs. A constant it
// reads folds only when nothing can call it before the constant is set:
// every earlier statement runs no code. A closure created after the
// constant can always use it.
// expect-kept: return K;
// expect-kept: return N + 1;
function early() {
  return K;
}
let r;
try {
  r = early();
} catch (e) {
  r = e.name;
}
const K = 5;
log("tdz", r, early());
const M = { a: 1, b: 2 };
const h = () => M.a + M.b;
log("closure", h());
function viaGetter() {
  return N + 1;
}
const obj = {
  get g() {
    return viaGetter();
  },
};
let got;
try {
  got = obj.g;
} catch (e) {
  got = e.name;
}
const N = 41;
log("getter", got, viaGetter());
