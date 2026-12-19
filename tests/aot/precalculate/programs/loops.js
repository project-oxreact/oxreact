// SPDX-License-Identifier: MIT
// Loops with a known exit run abstractly: values after them fold, and
// folds inside hold on every iteration. A loop whose test is unknown, that
// can jump, or that exceeds the iteration bound forgets what it writes.
// expect-kept: log("unknown", u)
// expect-kept: log("jump", j)
// expect-kept: log("bound", big)
// expect-kept: log("captured", c)
function sums(limit) {
  let s = 0;
  for (let i = 0; i < 10; i++) s += i;
  log("sum", s * 1);
  let k = 0;
  while (k < 100) k += 7;
  log("while", k * 2);
  let d = 0;
  do {
    d += 3;
  } while (d < 10);
  log("do", d + 0);
  let acc = "";
  for (var j = 0; j < 4; j++) acc += j;
  log("var", acc + "!", j + 0);
  let u = 0;
  for (let i = 0; i < limit; i++) u++;
  log("unknown", u);
  let e = 0;
  for (let i = 0; i < 5; i++) {
    if (i === 3) return log("early", e);
    e += i;
  }
  log("after", e);
}
sums(3);
function jumps() {
  let j = 0;
  for (; j < 10; j++) {
    if (j === 4) break;
  }
  log("jump", j);
  let big = 0;
  for (let i = 0; i < 5000; i++) big += 2;
  log("bound", big);
  let c = 0;
  const bump = () => c++;
  for (let i = 0; i < 3; i++) bump();
  log("captured", c);
}
jumps();
function nested() {
  let n = 0;
  for (let a = 0; a < 4; a++) for (let b = 0; b < a; b++) n += b;
  log("nested", n + 0);
  let x = 1;
  while (x < 1e6) x = x * 3;
  log("grow", x + 0);
  let t = 0;
  for (let i = 0; i < 3; i++) {
    log("iteration", t);
    t = 5;
  }
  log("invariant", t * 1);
}
nested();
function* counter() {
  let i = 0;
  while (i < 3) {
    yield i;
    i++;
  }
  return i + 0;
}
log("generator", [...counter()].join());
