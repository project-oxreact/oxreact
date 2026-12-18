// SPDX-License-Identifier: MIT
// A library mutates prototypes after "import": no fold may depend on them.
// expect-kept: S.shout === undefined
// expect-kept: T.extra
const S = "abc";
const T = { a: 1 };
log("before", S.length, S[1], S.shout === undefined, T.a);
String.prototype.shout = function () {
  return this.toUpperCase() + "!";
};
Object.prototype.extra = 42;
Array.prototype[5] = "proto";
log("after", S.shout(), T.extra, T.a, [1, 2].extra, [0, 1][5], S[1]);
