// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { PNG } from "pngjs";

const run = (file, args) => execFileSync(file, args, { timeout: 60_000 });
const root = mkdtempSync(join(tmpdir(), "ox-intel-jit-"));
try {
  const web = join(root, "web");
  cpSync("crates/oxreact-host/tests/fixtures/runtime-js-pack", web, { recursive: true });
  const frame = join(web, "frame.js");
  writeFileSync(frame, `function sum(n) {
  let value = 0;
  for (let i = 0; i < n; i++) value += i;
  return value;
}
for (let i = 0; i < 5000; i++) {
  if (sum(1000) !== 499500) throw new Error("JIT fixture sum failed");
}
` + readFileSync(frame, "utf8"));

  const app = join(root, "Probe.app");
  run(resolve("target/debug/oxreact"), ["pack", web, "--binary", app, "--runtime", resolve("target/debug/oxreact-runtime")]);
  const main = join(app, "Contents/MacOS/Probe");
  assert.equal(run("lipo", ["-archs", main]).toString().trim(), "x86_64");
  const entitlements = join(root, "jit.plist");
  writeFileSync(entitlements, '<plist version="1.0"><dict><key>com.apple.security.cs.allow-jit</key><true/></dict></plist>');
  run("codesign", ["--force", "--sign", "-", "--options", "runtime", "--entitlements", entitlements, app]);
  run("codesign", ["--verify", "--deep", "--strict", app]);
  const signed = run("codesign", ["-d", "--xml", "--entitlements", "-", app]);
  const json = execFileSync("plutil", ["-convert", "json", "-o", "-", "-"], { input: signed });
  assert.deepEqual(JSON.parse(json), { "com.apple.security.cs.allow-jit": true });

  const image = join(root, "render.png");
  run(main, ["--screenshot", "--width", "40", "--height", "30", "--dpr", "1.5", "--out", image]);
  const { width, data } = PNG.sync.read(readFileSync(image));
  const offset = 4 * (22 * width + 30);
  assert.deepEqual([...data.subarray(offset, offset + 4)], [36, 104, 172, 255]);
  console.log("Intel V8 rendered #2468ac with hardened runtime and allow-jit alone.");
} finally {
  rmSync(root, { recursive: true, force: true });
}
