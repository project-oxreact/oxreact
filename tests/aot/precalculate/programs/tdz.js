// SPDX-License-Identifier: MIT
// Temporal dead zone: a function declared before a const may run before it
// is initialized, and switch cases share one scope.
// expect-kept: LATE * 2
// expect-kept: log("sw", SW)
function early() {
  return LATE * 2;
}
try {
  log("early", early());
} catch (e) {
  log("tdz", e.name);
}
const LATE = 21;
log("late", early(), LATE + 0);
switch (globalThis.pick === undefined ? 2 : 1) {
  case 1:
    const SW = 5;
    break;
  case 2:
    try {
      log("sw", SW);
    } catch (e) {
      log("sw", e.name);
    }
}
