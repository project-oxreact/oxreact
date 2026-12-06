// SPDX-License-Identifier: MIT
// Assemble the inputs for a fresh release runner with no repository checkout.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { npmCommand } from "../npm/npm-command.mjs";
import { REPO_ROOT, hostPlatformTarget } from "../npm/platforms.mjs";

const out = path.resolve(process.argv[2]);
const host = hostPlatformTarget();
const stage = path.join(REPO_ROOT, "target/npm/stage");
const source = path.join(REPO_ROOT, "target/native-source");
const pin = JSON.parse(fs.readFileSync(path.join(source, "runtime-source.json")));
fs.mkdirSync(out, { recursive: true });
const tarballs = [];
fs.cpSync(path.join(source, "registry"), path.join(out, "registry"), { recursive: true });
for (const id of ["strange-quark", "vite-plugin", `cli-${host.id}`]) {
  const { command, args } = npmCommand("npm", ["pack", "--json", "--pack-destination", out]);
  const packed = execFileSync(command, args, { cwd: path.join(stage, id), encoding: "utf8", timeout: 120_000 });
  tarballs.push(JSON.parse(packed)[0].filename);
}
const archive = `squark-runtime-source-${pin.version}.tar.gz`;
fs.copyFileSync(path.join(source, archive), path.join(out, archive));
fs.cpSync(path.join(REPO_ROOT, "tests/native/release"), path.join(out, "app"), { recursive: true });
fs.copyFileSync(path.join(REPO_ROOT, "rust-toolchain.toml"), path.join(out, "app/rust-toolchain.toml"));
for (const [from, to] of [
  ["scripts/native/check-module-publish.mjs", "check-module-publish.mjs"],
  ["scripts/native/run-consumer.mjs", "run-consumer.mjs"], ["scripts/npm/npm-command.mjs", "npm-command.mjs"],
  ["tests/compat/src/squark-driver.mjs", "squark-driver.mjs"], ["tests/compat/src/driver.mjs", "driver.mjs"],
]) fs.copyFileSync(path.join(REPO_ROOT, from), path.join(out, to));

const lock = JSON.parse(fs.readFileSync(path.join(REPO_ROOT, "package-lock.json")));
const dependency = name => lock.packages[`node_modules/${name}`].version;
fs.writeFileSync(path.join(out, "inputs.json"), JSON.stringify({
  version: pin.version, archive, tarballs, platformPackage: host.packageName,
  vite: dependency("vite"), typescript: dependency("typescript"),
}));
