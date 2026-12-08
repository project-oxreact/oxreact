// SPDX-License-Identifier: MIT
import { spawn, execFileSync } from "node:child_process";
import { once } from "node:events";
import { copyFile, mkdir, mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const interactive = process.argv.includes("--interactive");
const fixtures = fileURLToPath(new URL("./", import.meta.url));
const bin = resolve(process.env.CARGO_TARGET_DIR ?? "target", "debug");
const exe = name => join(bin, process.platform === "win32" ? name + ".exe" : name);
const dir = await mkdtemp(join(tmpdir(), "ox-desktop-tray-"));
try {
  const web = join(dir, "web");
  const pack = join(dir, "tray.oxpak");
  await mkdir(web);
  await copyFile(join(fixtures, "desktop-tray/index.html"), join(web, "index.html"));
  await copyFile(join(fixtures, "oxreact-hello.png"), join(web, "icon.png"));
  execFileSync(exe("oxreact"), ["pack", web, "--out", pack], { timeout: 20000 });
  const child = spawn(exe("oxreact-runtime"), [pack], {
    env: { ...process.env, OXREACT_CONSOLE: "1" },
    stdio: ["ignore", "ignore", "pipe"],
  });
  let log = "";
  let passed = false;
  const timer = setTimeout(() => child.kill("SIGKILL"), interactive ? 120000 : 25000);
  child.stderr.setEncoding("utf8").on("data", chunk => {
    process.stderr.write(chunk);
    log = (log + chunk).slice(-8192);
    if (log.includes("Desktop tray lifecycle passed")) {
      passed = true;
      if (!interactive) child.kill();
    } else if (log.includes("Desktop tray lifecycle failed")) {
      child.kill();
    }
  });
  try {
    await once(child, "close");
    if (!passed) throw Error("The runtime did not complete the tray lifecycle");
  } finally {
    clearTimeout(timer);
  }
} finally {
  await rm(dir, { recursive: true, force: true });
}
