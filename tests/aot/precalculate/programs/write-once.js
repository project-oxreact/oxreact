// SPDX-License-Identifier: MIT
// A let or var initialized once and never assigned again behaves as a
// const once initialized. Reads that may run first, through a closure
// made earlier or a hoisted function called early, stay dynamic, and a
// var outside its block may never have been initialized.
(function () {
  const SIX = 2 * 3;
  let base = 10;
  var label = "n";
  const read = () => label + base + SIX;
  log(read(), read());
  const before = () => late;
  function early() {
    return late * 2;
  }
  try {
    log(early());
  } catch (e) {
    log(e instanceof ReferenceError);
  }
  try {
    log(before());
  } catch (e) {
    log(e.constructor.name);
  }
  let late = 3;
  log(early(), before());
  const fns = [];
  for (let i = 0; i < 3; i++) {
    let k = i * 2;
    fns.push(() => k);
  }
  log(fns.map((f) => f()).join());
  if (base > 50) {
    var inner = "set";
  }
  const seeInner = () => inner;
  log(seeInner());
  let assigned = 1;
  const bump = () => {
    assigned += 1;
    return assigned;
  };
  log(bump(), bump());
  var twice = 1;
  var twice = 2;
  log((() => twice)());
})();
