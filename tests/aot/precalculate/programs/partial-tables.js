// SPDX-License-Identifier: MIT
// Objects and arrays with some unknown parts: known own slots fold, the
// rest stays dynamic. A spread can overwrite any earlier key and add any
// other; a hole or a missing key reads through the prototype.
// expect-kept: o.a
// expect-kept: o.c
// expect-kept: arr[2]
// expect-kept: arr[0]
// expect-kept: p.inh
// expect-kept: side.a
function tables(src, n) {
  const o = { a: 1, ...src, b: 2 };
  log("spread", o.a, o.b, o.c);
  const p = { __proto__: { inh: 1 }, own: 2 };
  log("proto", p.own, p.inh);
  const arr = [n, 2, , 4];
  log("array", arr[1], arr.length, arr[2], arr[0], arr[3]);
  const side = { a: log("effect"), b: 3 };
  log("effects", side.b, side.a);
  const keyed = { ["k" + 1]: "x", [n]: 2, z: 3 };
  log("computed", keyed.k1, keyed.z);
  const dup = { a: 1, a: 2 };
  log("duplicate", dup.a);
  const num = { 1: "one", 0x10: "sixteen" };
  log("numeric", num[1], num[16]);
}
tables({ c: 9, a: 7 }, 1);
Array.prototype[2] = "proto";
tables({}, "s");
