// SPDX-License-Identifier: MIT
// End-to-end UIIR (roadmap M6) evidence run for apps/virtual-list:
//
//  1. build the unmodified app's web output into target/aot-uiir/web and
//     pack it onto a V8 runtime with developer hooks;
//  2. record two journal taps headlessly (record.mjs), at two viewports;
//  3. infer row templates from one tap and benchmark the shadow on the
//     other (oxreact-journal's uiir_shadow example, release build);
//  4. replay both taps into two engines, original against UIIR-expanded,
//     and compare DOM, fragments, display lists, hit tests and
//     accessibility after every frame (tests/aot/uiir/tests/mirror.rs).
//
// usage: node tests/aot/uiir/run.mjs --oxreact <oxreact CLI> --runtime
//          <oxreact-runtime> [--out target/aot-uiir] [--repeat 21]
//        node tests/aot/uiir/run.mjs --binary <app built with
//          --developer-hooks> [...]
//
// Every child process has a timeout. Results go to <out>/results.json.

import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";

const here = path.dirname(fileURLToPath(import.meta.url));
const root = path.resolve(here, "../../..");

function run(command, args, { timeoutMs, env = {}, cwd = root, capture = false } = {}) {
  const result = spawnSync(command, args, {
    cwd,
    env: { ...process.env, ...env },
    timeout: timeoutMs,
    killSignal: "SIGKILL",
    encoding: "utf8",
    stdio: capture ? ["ignore", "pipe", "inherit"] : "inherit",
    maxBuffer: 64 << 20,
  });
  if (result.error) throw new Error(`${command}: ${result.error.message}`);
  if (result.status !== 0) {
    throw new Error(`${command} ${args.join(" ")} exited with ${result.status ?? result.signal}`);
  }
  return result.stdout;
}

const { values } = parseArgs({
  options: {
    oxreact: { type: "string" },
    runtime: { type: "string" },
    binary: { type: "string" },
    out: { type: "string", default: path.join(root, "target/aot-uiir") },
    repeat: { type: "string", default: "21" },
  },
});
const out = path.resolve(values.out);
fs.mkdirSync(out, { recursive: true });
const cargoEnv = { CARGO_TARGET_DIR: out, CARGO_BUILD_JOBS: process.env.CARGO_BUILD_JOBS ?? "2" };

let binary = values.binary;
if (!binary) {
  if (!values.oxreact || !values.runtime) {
    throw new Error("give --binary, or --oxreact and --runtime to build one");
  }
  const app = path.join(root, "apps/virtual-list");
  const web = path.join(out, "web");
  run("npx", ["vite", "build", "--outDir", web, "--emptyOutDir"], { cwd: app, timeoutMs: 180_000 });
  binary = path.join(out, "virtual-list-native");
  run(
    values.oxreact,
    [
      "build", "--no-installer", app, "--skip-app-build", "--dist", web,
      "--developer-hooks", "--runtime", values.runtime, "--out", binary,
    ],
    { timeoutMs: 300_000 },
  );
}

const taps = [];
for (const [width, height] of [[800, 600], [1280, 900]]) {
  const tap = path.join(out, `virtual-list-${width}x${height}.oxjtap`);
  run(
    process.execPath,
    [
      path.join(here, "record.mjs"), "--binary", binary, "--out", tap,
      "--width", String(width), "--height", String(height),
      "--checkpoints", tap.replace(/\.oxjtap$/, ".checkpoints.json"),
    ],
    { timeoutMs: 180_000 },
  );
  taps.push(tap);
}

// Train on the second tap, measure on the first, and the reverse.
const module = path.join(out, "virtual-list-rows.uiir");
const bench = [];
for (const [train, test] of [[taps[1], taps[0]], [taps[0], taps[1]]]) {
  const stdout = run(
    "cargo",
    [
      "run", "--offline", "--release", "-q", "-p", "oxreact-journal", "--features", "uiir",
      "--example", "uiir_shadow", "--", "--train", train, "--test", test,
      "--repeat", values.repeat, ...(bench.length === 0 ? ["--module-out", module] : []),
    ],
    { timeoutMs: 1_800_000, env: cargoEnv, capture: true },
  );
  bench.push({ train: path.basename(train), test: path.basename(test), ...JSON.parse(stdout) });
}

run(
  "cargo",
  ["test", "--offline", "--manifest-path", path.join(here, "Cargo.toml"), "--", "--nocapture"],
  {
    timeoutMs: 2_400_000,
    env: { ...cargoEnv, OXREACT_UIIR_TAPS: taps.join(","), OXREACT_UIIR_MODULE: module },
  },
);

const results = {
  date: new Date().toISOString(),
  platform: `${os.platform()}-${os.arch()}`,
  cpu: os.cpus()[0]?.model ?? null,
  binary,
  taps: taps.map((tap) => ({ tap, bytes: fs.statSync(tap).size })),
  bench,
  mirror: "passed",
};
fs.writeFileSync(path.join(out, "results.json"), JSON.stringify(results, null, 2));
console.log(`UIIR evidence written to ${path.join(out, "results.json")}`);
