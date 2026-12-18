// SPDX-License-Identifier: MIT
// Static lookup tables that never escape: reads with constant keys fold,
// reads with runtime keys stay dynamic and still see the same values.
const LEVELS = ["debug", "info", "warn", "error"];
const COLORS = { debug: "#888", info: "#08f", warn: "#f80", error: "#f00", 7: "seven" };
for (let i = 0; i < 6; i++) {
  const level = LEVELS[i % 4];
  log(i, level, COLORS[level], LEVELS.length);
}
log("first", LEVELS[0], LEVELS["3"], COLORS.warn, COLORS[7], COLORS["7"]);
log("missing", LEVELS[9], COLORS.purple);
