// SPDX-License-Identifier: MIT
// Build and run all three variants on the same host. Retain the manifest
// and observed outcomes. Include the exact test images for failed
// comparisons without uploading executables or persistent app data.
import fs from "node:fs";
import path from "node:path";
import { main as build } from "../../scripts/aot/fixtures.mjs";
import { run } from "./packaged.mjs";

const output = path.resolve(process.argv[2]);
fs.mkdirSync(output, { recursive: true });
const fixtures = build(["--variants", "ABC", "--developer-hooks", ...process.argv.slice(3)]);
fs.copyFileSync(path.join(fixtures, "fixtures.json"), path.join(output, "fixtures.json"));
const smoke = await run(fixtures);
fs.copyFileSync(path.join(smoke, "report.json"), path.join(output, "packaged.json"));
const results = JSON.parse(fs.readFileSync(path.join(smoke, "report.json"), "utf8"));
for (const { name, passed } of results) {
  if (passed) continue;
  for (const variant of ["A", "B", "C"]) {
    const file = name + "-" + variant + ".png";
    if (fs.existsSync(path.join(smoke, file))) {
      fs.copyFileSync(path.join(smoke, file), path.join(output, file));
    }
  }
}
