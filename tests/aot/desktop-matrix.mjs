// SPDX-License-Identifier: MIT
// Build and run all three variants on the same host. Retain the manifest
// and observed outcomes, without uploading executables or application data.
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
