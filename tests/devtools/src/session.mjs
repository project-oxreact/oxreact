// SPDX-License-Identifier: MIT
// Starts `oxreact dev --react-devtools` on the fixture app, headless and under
// test control, against a scripted frontend.

import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { OxreactDriver } from "../../compat/src/oxreact-driver.mjs";
import { Frontend } from "./bridge.mjs";

export const root = fileURLToPath(new URL("../../../", import.meta.url));
const suffix = process.platform === "win32" ? ".exe" : "";
export const oxreactBin = process.env.OXREACT_BIN ?? path.join(root, `target/debug/oxreact${suffix}`);
export const fixture = path.join(root, "tests/devtools/app");

/** Runs tests only where a window-less runtime can run, as the other native tests do. */
export const enabled =
  process.env.OXREACT_GPU_TESTS === "1" || process.env.OXREACT_NATIVE_DEV_TESTS === "1";

/**
 * What the shared driver is launched with. `oxreact dev` is the executable, and
 * its parser rejects the runtime's `--gpu-adapter`, so the adapter goes to the
 * runtime it starts through the environment, which it inherits.
 */
export function launchOptions({ app, work, port, flags, headless, env = {} }) {
  const adapter = process.env.OXREACT_GPU_ADAPTER;
  return {
    binaryPath: oxreactBin,
    args: ["dev", app, "--port", "0", "--work-dir", work, ...(flags ?? [`--react-devtools=127.0.0.1:${port}`])],
    width: 900,
    height: 700,
    headless,
    env: { ...(adapter ? { OXREACT_GPU_ADAPTER: adapter } : {}), ...env },
    timeoutMs: 120_000,
  };
}

export async function start({ app = fixture, flags, frontend, env = {}, headless = true } = {}) {
  const front = frontend ?? (await Frontend.listen());
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-devtools-"));
  let driver;
  try {
    driver = await OxreactDriver.launch(launchOptions({ app, work, port: front.port, flags, headless, env }));
  } catch (error) {
    await front.close();
    fs.rmSync(work, { recursive: true, force: true });
    throw error;
  }
  return {
    frontend: front,
    driver,
    work,
    async close() {
      await driver.close();
      await front.close();
      fs.rmSync(work, { recursive: true, force: true });
    },
  };
}
