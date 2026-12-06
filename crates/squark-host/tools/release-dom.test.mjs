// SPDX-License-Identifier: MIT
// Run with node --test crates/squark-host/tools/release-dom.test.mjs.
import assert from "node:assert/strict";
import { execFileSync, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../../../", import.meta.url));
const dom = path.join(root, "packages/@strange-quark/dom");

test("release sources embed the checkout DOM and menu without invoking npm", t => {
  const messages = execFileSync("cargo", [
    "build", "--locked", "--lib", "-p", "squark-host", "--message-format=json",
  ], { cwd: root, encoding: "utf8", maxBuffer: 16 * 1024 * 1024, timeout: 1_800_000 })
    .trim().split(/\r?\n/).map(line => JSON.parse(line))
    .filter(message => message.package_id?.split("#")[0].endsWith("/squark-host"));
  const script = messages.find(message => message.target?.kind.includes("custom-build")).filenames[0];
  const checkoutOut = messages.find(message => message.reason === "build-script-executed").out_dir;

  const fixture = fs.mkdtempSync(path.join(os.tmpdir(), "squark-release-dom-"));
  t.after(() => fs.rmSync(fixture, { recursive: true, force: true }));
  const host = path.join(fixture, "crates/squark-host");
  const pkg = path.join(fixture, "packages/@strange-quark/dom");
  const out = path.join(fixture, "out");
  const dist = path.join(pkg, "dist");
  for (const dir of [host, pkg, out]) fs.mkdirSync(dir, { recursive: true });
  for (const dir of ["src", "linux-menu"]) fs.cpSync(path.join(dom, dir), path.join(pkg, dir), { recursive: true });
  fs.writeFileSync(path.join(fixture, "squark-runtime-source.json"), "{}\n");
  const tsc = path.join(root, "node_modules/typescript/bin/tsc");
  execFileSync(process.execPath, [tsc, "-p", dom, "--outDir", dist], { timeout: 60_000 });

  const target = { darwin: "macos", win32: "windows", linux: "linux" }[process.platform];
  const env = { ...process.env, PATH: "", OUT_DIR: out, CARGO_CFG_TARGET_OS: target };
  const run = () => spawnSync(script, [], { cwd: host, env, encoding: "utf8", timeout: 30_000 });
  const built = run();
  assert.equal(built.status, 0, built.error?.message ?? built.stderr);
  function embeddedModules(dir) {
    const lookup = fs.readFileSync(path.join(dir, "squark-dom.rs"), "utf8");
    const entries = lookup.matchAll(/^\s*"\/([^"]+\.js)" => Some\(include_str!\((".+")\)\),$/gm);
    return new Map(Array.from(entries, ([, key, file]) => [key, fs.readFileSync(JSON.parse(file))]));
  }
  const releaseModules = embeddedModules(out);
  assert.ok(releaseModules.has("index.js"));
  assert.ok(!releaseModules.has("linux-menu.js"));
  assert.deepEqual(releaseModules, embeddedModules(checkoutOut));
  assert.deepEqual(fs.readFileSync(path.join(dist, "linux-menu.js")),
    fs.readFileSync(path.join(checkoutOut, "squark-dom/linux-menu.js")));
  if (target === "linux") {
    const menuPack = dir => fs.readFileSync(path.join(dir, "linux-menu.sqpak"));
    assert.deepEqual(menuPack(out), menuPack(checkoutOut));
  }
  fs.unlinkSync(path.join(dist, "native.js"));
  const incomplete = run();
  assert.notEqual(incomplete.status, 0);
  assert.match(incomplete.stderr, /missing compiled squark-dom module .*native\.js/);
});
