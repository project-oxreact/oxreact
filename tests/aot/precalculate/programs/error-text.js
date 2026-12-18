// SPDX-License-Identifier: MIT
// Engines quote callee, iterable and destructuring source text in error
// messages, so folds there are reported but never rewritten.
// expect-kept: NUM()
// expect-kept: of NUM
// expect-kept: [a] = NUM
// expect-kept: new NUM()
const NUM = 5;
try {
  NUM();
} catch (e) {
  log("call", e.name, e.message);
}
try {
  for (const x of NUM) log(x);
} catch (e) {
  log("iterate", e.name, e.message);
}
try {
  const [a] = NUM;
  log(a);
} catch (e) {
  log("destructure", e.name, e.message);
}
try {
  new NUM();
} catch (e) {
  log("construct", e.name, e.message);
}
try {
  [...(1 + 1)];
} catch (e) {
  log("spread", e.name, e.message);
}
log("ok", NUM + 1, (1 + 2).toFixed(1));
