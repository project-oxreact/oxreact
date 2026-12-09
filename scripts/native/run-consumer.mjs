// SPDX-License-Identifier: MIT
// Run the staged copy on a fresh machine. Each mode uses the same app directory.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { npmCommand } from "./npm-command.mjs";
import { OxreactDriver, controlSocketPath } from "./oxreact-driver.mjs";

const inputs = path.dirname(fileURLToPath(import.meta.url));
const spec = JSON.parse(fs.readFileSync(path.join(inputs, "inputs.json")));
const app = path.resolve(process.argv[3]);
const mode = process.argv[2];
const windows = process.platform === "win32";
const env = { ...process.env };
for (const key of Object.keys(env)) {
  if (/^OXREACT_(BIN|RUNTIME_BIN|SOURCE_DIR|SOURCE_ARCHIVE|RUNTIME_SOURCE_MANIFEST|VITE_PLUGIN)$/i.test(key)) delete env[key];
}
const cacheHome = path.join(app, "cache");
if (windows) env.LOCALAPPDATA = cacheHome;
else if (process.platform === "linux") env.XDG_CACHE_HOME = cacheHome;
else {
  env.CARGO_HOME ??= path.join(os.homedir(), ".cargo");
  env.RUSTUP_HOME ??= path.join(os.homedir(), ".rustup");
  env.HOME = cacheHome;
}
env.PYTHON3 = path.join(app, "unused-stylo-interpreter");
const cli = path.join(app, "node_modules/@oxreact/cli/dist/cli.js");
const platformBin = path.join(app, "node_modules", spec.platformPackage, "bin");
const generated = path.join(app, "target/oxreact-runtime");
const expected = JSON.stringify(["hello release", "hello release", "name required"]);
const timeout = 90 * 60_000;

function run(command, args, cwd = app, capture = false) {
  return execFileSync(command, args, { cwd, env, timeout, encoding: "utf8",
    stdio: ["ignore", capture ? "pipe" : "inherit", capture ? "pipe" : "inherit"], maxBuffer: 64 * 1024 * 1024 });
}
function oxreact(...args) { run(process.execPath, [cli, ...args]); }

async function checkPage(driver) {
  try {
    const deadline = Date.now() + 30_000;
    let status;
    do {
      status = await driver.queryText("#status");
      if (status === expected) return;
      await new Promise(resolve => setTimeout(resolve, 100));
    } while (Date.now() < deadline);
    assert.equal(status, expected, driver.stderrText());
  } finally {
    await driver.close();
  }
}

if (mode === "build") {
  fs.mkdirSync(app); // A previous install or source extraction must not satisfy the cold run.
  fs.cpSync(path.join(inputs, "app"), app, { recursive: true });
  const deps = { vite: spec.vite, typescript: spec.typescript };
  fs.writeFileSync(path.join(app, "package.json"), JSON.stringify({
    name: "native-release", private: true, type: "module", scripts: { build: "vite build --outDir web" },
    devDependencies: deps,
  }));
  fs.writeFileSync(path.join(app, "module/Cargo.toml"), `[package]
name = "release-sample"
version = "0.1.0"
edition = "2024"
[dependencies]
oxreact-native = "=${spec.version}"
`);
  const install = npmCommand("npm", ["install", "--no-audit", "--no-fund",
    ...spec.tarballs.map(file => path.join(inputs, file))]);
  run(install.command, install.args);
  const archive = path.join(inputs, spec.archive);
  const pin = JSON.parse(fs.readFileSync(path.join(platformBin, "runtime-source.json")));
  assert.equal(pin.sha256, createHash("sha256").update(fs.readFileSync(archive)).digest("hex"));
  assert.equal(pin.size, fs.statSync(archive).size);
  env.OXREACT_SOURCE_ARCHIVE = archive;
  oxreact("types");
  oxreact("types", "--check");
  run(process.execPath, [path.join(app, "node_modules/typescript/bin/tsc"), "--strict", "--noEmit",
    "--module", "NodeNext", "main.ts", "oxreact-native.d.ts"]);
  oxreact("build", "--developer-hooks", "--no-installer");
  const graph = JSON.parse(run("cargo", ["metadata", "--format-version=1", "--locked",
    "--filter-platform", "host-tuple"], generated, true));
  for (const name of ["oxreact-host", "oxreact-native", "oxreact-native-macros"]) {
    const packages = graph.packages.filter(p => p.name === name);
    assert.equal(packages.length, 1, name);
    const source = fs.realpathSync(packages[0].manifest_path).split(path.sep);
    assert.ok(source.includes(pin.sha256), packages[0].manifest_path);
    assert.equal(packages[0].version, spec.version);
  }
  const executable = process.platform === "darwin"
    ? "dist/native-release.app/Contents/MacOS/native-release"
    : `dist/native-release${windows ? ".exe" : ""}`;
  const binaryPath = path.join(app, executable);
  let size = fs.statSync(binaryPath).size;
  if (process.platform === "darwin") {
    const files = fs.readdirSync(path.join(app, "dist/native-release.app"), { recursive: true, withFileTypes: true });
    size = files.filter(file => file.isFile())
      .reduce((bytes, file) => bytes + fs.statSync(path.join(file.parentPath, file.name)).size, 0);
  }
  console.log(`runtime source ${pin.size} bytes; packed app ${size} bytes`);
  assert.ok(size < 150 * 1024 * 1024, "packed fixture exceeds the release budget");
  if (process.platform === "linux") {
    await checkPage(await OxreactDriver.launch({ binaryPath, env, gpuAdapter: "software", timeoutMs: 60_000 }));
  }
} else if (mode === "offline") {
  env.CARGO_NET_OFFLINE = "true";
  oxreact("types", "--check");
  oxreact("build", "--skip-app-build", "--developer-hooks", "--no-installer");
  const pin = JSON.parse(fs.readFileSync(path.join(platformBin, "runtime-source.json")));
  const root = windows ? path.join(cacheHome, "oxreact/Cache")
    : path.join(cacheHome, process.platform === "darwin" ? "Library/Caches/oxreact" : "oxreact");
  const cached = path.join(root, "runtime-source", spec.version, pin.sha256);
  assert.equal(fs.readFileSync(path.join(cached, ".oxreact-source-sha256"), "utf8"), pin.sha256);
  fs.rmSync(cached, { recursive: true }); // Only this fixture's private cache.
  assert.throws(() => run(process.execPath, [cli, "types", "--check"], app, true),
    error => error.status === 1 && error.stderr?.includes("no verified cached runtime source"));
  env.OXREACT_SOURCE_ARCHIVE = path.join(inputs, spec.archive);
  oxreact("types", "--check");
} else if (mode === "dev" && process.platform === "linux") {
  env.CARGO_NET_OFFLINE = "true";
  env.RUSTY_V8_ARCHIVE ??= path.join(generated, "target/dist/gn_out/obj/librusty_v8.a");
  const socketPath = controlSocketPath("native-dev");
  const child = spawn(path.join(platformBin, "oxreact"),
    ["dev", "--headless", "--port", "0", "--test-control", socketPath], {
      cwd: app, env, stdio: "inherit", detached: true,
    });
  try {
    let driver;
    const deadline = Date.now() + timeout;
    while (!driver) {
      assert.ok(child.exitCode === null && child.signalCode === null, "oxreact dev exited before opening test control");
      assert.ok(Date.now() < deadline, "oxreact dev timed out");
      try { driver = await OxreactDriver.connect({ socketPath, timeoutMs: 1000 }); }
      catch (error) { if (fs.existsSync(socketPath)) throw error; }
    }
    await checkPage(driver);
  } finally {
    try { process.kill(-child.pid, "SIGTERM"); } catch (e) { if (e.code !== "ESRCH") throw e; }
  }
} else {
  throw new Error("expected build, offline or dev (Linux), followed by the app directory");
}
console.log(`Checkout-free native ${mode} passed.`);
