// SPDX-License-Identifier: MIT
import fs from "node:fs";
import path from "node:path";
import vm from "node:vm";
import { fileURLToPath } from "node:url";
import { chromiumRenderOptions, playwrightChromiumPath } from "../../../scripts/chromium-path.mjs";

const root = fileURLToPath(new URL("../../../", import.meta.url));
const output = path.join(root, "target/aot/gates/intl");
fs.mkdirSync(output, { recursive: true });
const source = fs.readFileSync(new URL("cases.js", import.meta.url), "utf8");
const mode = process.argv[2] ?? "chromium";
let version, result;
if (mode === "node") {
  version = process.versions;
  result = vm.runInNewContext(source, {}, { timeout: 10000 });
} else if (mode === "oxreact") {
  const { OxreactDriver } = await import("../../compat/src/oxreact-driver.mjs");
  const [, , , binaryPath, pack] = process.argv;
  if (!binaryPath || !pack) throw new Error("Supply the local V8 runtime and shell pack");
  const driver = await OxreactDriver.launch({
    binaryPath, args: [pack], headless: true, stdioControl: false, timeoutMs: 15000,
    env: { TZ: "UTC", LANG: "en_US.UTF-8", XDG_DATA_HOME: path.join(output, "v8-data") },
  });
  try {
    version = binaryPath;
    result = await driver.eval(source);
  } finally {
    await driver.close();
  }
} else if (mode === "chromium") {
  const executablePath = playwrightChromiumPath();
  if (!executablePath) throw new Error("Playwright-pinned Chromium required");
  const { chromium } = await import("playwright-core");
  const browser = await chromium.launch({ ...chromiumRenderOptions(), executablePath, timeout: 15000 });
  try {
    version = browser.version();
    const page = await browser.newPage({ locale: "en-US", timezoneId: "UTC", offline: true });
    result = await page.evaluate(source);
  } finally {
    await browser.close();
  }
} else throw new Error("Unknown reference");
const rows = JSON.parse(result);
fs.writeFileSync(path.join(output, mode + ".json"), JSON.stringify({mode, version, rows}, null, 2) + "\n");
console.log(mode, rows.length, mode === "node" ? version.node : version);
