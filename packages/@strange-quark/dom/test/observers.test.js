// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import { installDOM, installObservers } from "@strange-quark/dom";

function observers() {
  const global = {};
  installDOM(global);
  installObservers(global, {});
  return global;
}

test("an empty IntersectionObserver rootMargin is zero on every side", () => {
  const { IntersectionObserver } = observers();
  assert.equal(new IntersectionObserver(() => {}, { rootMargin: "" }).rootMargin, "0px 0px 0px 0px");
  assert.equal(new IntersectionObserver(() => {}, { rootMargin: "  " }).rootMargin, "0px 0px 0px 0px");
  assert.equal(new IntersectionObserver(() => {}, { rootMargin: "5px 10%" }).rootMargin, "5px 10% 5px 10%");
  assert.throws(() => new IntersectionObserver(() => {}, { rootMargin: "5em" }), { name: "SyntaxError" });
});

test("IntersectionObserver thresholds reject non-numbers with TypeError and out-of-range values with RangeError", () => {
  const { IntersectionObserver } = observers();
  for (const threshold of [["foo"], NaN, [Infinity], [0.5, undefined]]) {
    assert.throws(() => new IntersectionObserver(() => {}, { threshold }), TypeError, String(threshold));
  }
  for (const threshold of [[-0.1], 1.1, [0, 2]]) {
    assert.throws(() => new IntersectionObserver(() => {}, { threshold }), RangeError, String(threshold));
  }
  assert.deepEqual(new IntersectionObserver(() => {}, { threshold: [1, "0.5", 0] }).thresholds, [0, 0.5, 1]);
});
