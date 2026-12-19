// SPDX-License-Identifier: MIT
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const imageDirs = ["build/expected-headless", "actual/headless", "diff/headless"];
const simpleName = /^[A-Za-z0-9][A-Za-z0-9_-]*$/;

function regularFile(file) {
  const stat = fs.lstatSync(file, { throwIfNoEntry: false });
  // Reject links, including a link in a parent directory of the image.
  return stat?.isFile() && fs.realpathSync(file) === file ? stat : null;
}

// Read completed app results directly, even if the overall matrix timed out.
// Only copy failing comparisons. Never upload packaged apps or their build caches.
export function saveMatrixImages(dir, destination, maxBytes = 16 * 1024 * 1024) {
  const root = path.join(fs.realpathSync(dir), "apps");
  let bytes = 0;
  if (!fs.existsSync(root)) return bytes;
  const apps = fs.readdirSync(root, { withFileTypes: true })
    .filter(entry => entry.isDirectory() && simpleName.test(entry.name));
  for (const { name: app } of apps) {
    const result = path.join(root, app, "result.json");
    if (!regularFile(result)) continue;
    let row;
    try {
      row = JSON.parse(fs.readFileSync(result, "utf8"));
    } catch {
      continue; // A timed-out worker may have left a partial result.
    }
    if (row?.pass !== false || !Array.isArray(row.screenshots)) continue;
    for (const shot of row.screenshots) {
      if (shot?.pass !== false || typeof shot.name !== "string" || !simpleName.test(shot.name)) continue;
      const files = [];
      let size = 0;
      for (const subdir of imageDirs) {
        const relative = path.join(app, subdir, shot.name + ".png");
        const stat = regularFile(path.join(root, relative));
        if (!stat) continue; // Dimension mismatches may have no diff image.
        files.push(relative);
        size += stat.size;
      }
      if (bytes + size > maxBytes) continue;
      for (const relative of files) {
        const output = path.join(destination, relative);
        fs.mkdirSync(path.dirname(output), { recursive: true });
        fs.copyFileSync(path.join(root, relative), output);
      }
      bytes += size;
    }
  }
  return bytes;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const bytes = saveMatrixImages(process.argv[2], process.argv[3]);
  console.log(`Saved ${bytes} bytes of failed matrix comparisons`);
}
