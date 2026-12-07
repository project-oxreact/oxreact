// SPDX-License-Identifier: MIT
import fs from "node:fs";
import path from "node:path";

export function findLavapipeIcd() {
  for (const dir of ["/usr/share/vulkan/icd.d", "/etc/vulkan/icd.d"]) {
    if (!fs.existsSync(dir)) continue;
    const match = fs
      .readdirSync(dir)
      .sort()
      .find((entry) => entry.includes("lvp") && entry.endsWith(".json"));
    if (match) return path.join(dir, match);
  }
  return null;
}
