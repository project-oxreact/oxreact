// SPDX-License-Identifier: MIT
// Call sites that pass the same literal are evidence for a guarded
// variant; the rewrite here keeps the default byte budget of zero, so the
// variants are only reported. Values that === cannot tell apart (0, -0,
// NaN) are never guards.
function render(mode, value) {
  "use strict";
  let out = "";
  if (mode === "short") {
    out = value.toString().slice(0, 3);
  } else if (mode === "long") {
    out = "value: " + value;
  } else {
    out = "?";
  }
  const scale = mode === "short" ? 10 : 100;
  for (let i = 0; i < 3; i++) out += i;
  return out + scale;
}
log(render("short", 12345), render("short", 9), render("long", 1), render("other", 2));
const area = (kind, w) => {
  if (kind === 1) {
    return w * w;
  }
  if (kind === 2) {
    return w * w * 3.14;
  }
  return -1;
};
log(area(1, 3), area(1, 4), area(2, 1), area(3, 1));
function zero(z) {
  if (z === 0) return "zero";
  return "nz";
}
log(zero(0), zero(0), zero(-0), 2 * 21);
