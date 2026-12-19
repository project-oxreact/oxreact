// SPDX-License-Identifier: MIT
// End-to-end UIIR (roadmap M6) evidence run:
//
//  1. build the unmodified apps/virtual-list web output into
//     target/aot-uiir/web and pack it onto a V8 runtime with developer
//     hooks (or take --binary);
//  2. record two journal taps headlessly (record.mjs), at two viewports, and
//     with --excalidraw and --workbench two taps each of those apps
//     (record-apps.mjs);
//  3. per app, build a UIIR module (templates plus typed SVG path, style and
//     resource pools) from one tap, keep the templates that paid for
//     themselves when the same tap is replayed (--select), and benchmark
//     planned validation, the compact sender and receiver and the pools on
//     the other tap, both ways (oxreact-journal's uiir_shadow example,
//     release build);
//  4. replay every tap into three engines (plain, compact receiver, planned
//     validation) and a cost-guarded decoder, and compare DOM, fragments,
//     display lists, hit tests, accessibility and decoder state after every
//     frame (tests/aot/uiir/tests/mirror.rs).
//
// usage: node tests/aot/uiir/run.mjs --oxreact <oxreact CLI> --runtime
//          <oxreact-runtime> [--out target/aot-uiir] [--repeat 21]
//        node tests/aot/uiir/run.mjs --binary <virtual-list built with
//          --developer-hooks> [--excalidraw <Excalidraw built with
//          --developer-hooks>] [--excalidraw-build <its web build dir, for
//          SVG path literals>] [--workbench <apps/workbench built with
//          --developer-hooks>] [...]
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
    excalidraw: { type: "string" },
    "excalidraw-build": {
      type: "string",
      default: path.join(root, "vendor/excalidraw/excalidraw-app/build/assets"),
    },
    workbench: { type: "string" },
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
const apps = [{ name: "virtual-list", taps, args: ["--min-instances", "4"] }];
for (const [name, appBinary, args] of [
  ["excalidraw", values.excalidraw, ["--min-instances", "2", "--scan-js", values["excalidraw-build"]]],
  ["workbench", values.workbench, ["--min-instances", "2"]],
]) {
  if (!appBinary) continue;
  const appTaps = [1, 2].map((n) => path.join(out, `${name}-${n}.oxjtap`));
  for (const tap of appTaps) {
    run(
      process.execPath,
      [
        path.join(here, "record-apps.mjs"), "--app", name, "--binary", appBinary, "--out", tap,
        "--checkpoints", tap.replace(/\.oxjtap$/, ".checkpoints.json"),
      ],
      { timeoutMs: 300_000 },
    );
  }
  apps.push({ name, taps: appTaps, args });
}

// Per app: train on one tap and measure on the other, both ways. The module
// trained on the second tap is the one the mirror test uses for the first,
// and the reverse, so nothing is judged on the trace that produced it.
const bench = [];
const cases = [];
for (const app of apps) {
  for (const [train, test] of [[app.taps[1], app.taps[0]], [app.taps[0], app.taps[1]]]) {
    const module = path.join(out, `${path.basename(train, ".oxjtap")}.uiir`);
    const stdout = run(
      "cargo",
      [
        "run", "--offline", "--release", "-q", "-p", "oxreact-journal", "--features", "uiir",
        "--example", "uiir_shadow", "--", "--train", train, "--test", test,
        "--repeat", values.repeat, "--select", "--module-out", module, ...app.args,
      ],
      { timeoutMs: 1_800_000, env: cargoEnv, capture: true },
    );
    bench.push({ app: app.name, train: path.basename(train), test: path.basename(test), ...JSON.parse(stdout) });
    cases.push(`${test}=${module}`);
  }
}

run(
  "cargo",
  [
    "test", "--offline", "--release", "--manifest-path", path.join(here, "Cargo.toml"),
    "--", "--nocapture", "--test-threads", "1",
  ],
  {
    timeoutMs: 3_600_000,
    env: { ...cargoEnv, OXREACT_UIIR_TAPS: cases.join(",") },
  },
);

const results = {
  date: new Date().toISOString(),
  platform: `${os.platform()}-${os.arch()}`,
  cpu: os.cpus()[0]?.model ?? null,
  binary,
  taps: apps.flatMap((app) => app.taps).map((tap) => ({ tap, bytes: fs.statSync(tap).size })),
  bench,
  mirror: "passed",
};
fs.writeFileSync(path.join(out, "results.json"), JSON.stringify(results, null, 2));
console.log(`UIIR evidence written to ${path.join(out, "results.json")}`);
