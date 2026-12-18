// SPDX-License-Identifier: MIT
// A fold at the start of a statement that would begin with "(" could join
// the previous line into a call. It is reported but kept.
// expect-kept: 1 - 2 + globalThis.tick
var w = log
1 - 2 + globalThis.tick
var v = log
void 0 === globalThis.missing && log("void", 1)
log("done", typeof w, typeof v)
