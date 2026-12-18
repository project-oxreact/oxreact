// SPDX-License-Identifier: MIT
// Closed primitive expressions and const bindings in one function body.
const WIDTH = 16 * 4;
const LABEL = "w=" + WIDTH + "px";
const RATIO = 355 / 113;
function area(r) {
  return r * r * (355 / 113);
}
log("width", WIDTH * 2, LABEL);
log("label", `${LABEL}:${1 + 1}`, RATIO.toFixed(3));
log("area", area(2));
log("bits", (1 << 31) | 0, -1 >>> 28, ~~7.9, 0x0f ^ 0xff);
log("compare", "10" < "9", 10 < 9, null >= 0, undefined == null, 0 === -0);
log("format", "" + 1e21, "" + 1e-7, String(0.1 + 0.2), -0 + "", 1 / -0);
log("strings", "héllo".length, "abc"[1], "x" + null, `${void 0}`);
