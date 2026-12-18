// SPDX-License-Identifier: MIT
// Objects that are aliased, passed, mutated, enumerated or exported by
// reference must keep every property read dynamic.
// expect-kept: PASSED.n
// expect-kept: ALIAS.n
// expect-kept: CONFIG.mode
// expect-kept: ENUM.a
// expect-kept: METHOD.n
const CONFIG = { mode: "light", size: 2 };
const ALIAS = { n: 1 };
const PASSED = { n: 1 };
const ENUM = { a: 1 };
const METHOD = { n: 1, bump() { this.n++; } };
const SAFE = { a: 1, b: "two" };
function mutate(o) {
  o.n = 2;
}
mutate(PASSED);
log("passed", PASSED.n);
const other = ALIAS;
other.n = 5;
log("alias", ALIAS.n);
CONFIG.mode = "dark";
log("mutated", CONFIG.mode, CONFIG.size);
for (const k in ENUM) log("key", k);
log("enum", ENUM.a);
METHOD.bump();
log("method", METHOD.n);
log("safe", SAFE.a, SAFE.b, SAFE.a + 1);
