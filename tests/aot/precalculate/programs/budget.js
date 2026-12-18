// SPDX-License-Identifier: MIT
// A string beyond the computed-string budget stays dynamic, and so does
// everything built on it. The output must not change.
const A = "0123456789";
const B = A + A + A + A + A + A + A + A + A + A;
const C = B + B;
log("small", (A + A).length);
log("big", (C + C + C + C + C + C).length, C.length);
