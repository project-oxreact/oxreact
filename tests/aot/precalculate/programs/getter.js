// SPDX-License-Identifier: MIT
// A getter that counts and throws: the read, the count and the exception
// must happen exactly as written.
// expect-kept: obj.value
let count = 0;
const obj = {
  get value() {
    count++;
    throw new Error("boom " + count);
  },
};
try {
  log("get", obj.value);
} catch (e) {
  log("caught", e.message, count);
}
try {
  log("again", obj.value + (1 + 1));
} catch (e) {
  log("caught", e.message, count);
}
const K = 2 + 3;
log("k", K * 2, count);
