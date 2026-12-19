// SPDX-License-Identifier: MIT
// Binary evidence for what a compiled root omits (roadmap M7 exit).
//
//   node tests/aot/roots/omission.mjs [--roots-bin target/dist/oxreact-roots-run]
//        [--reference target/dist/oxreact-runtime] [--analyzer target/debug/oxreact-roots]
//        [--out target/aot/roots/omission.json]
//   node tests/aot/roots/omission.mjs --app-bin <oxreact-roots-app built with
//        --no-default-features --features native> [--analyzer ...] [--oxreact target/dist/oxreact]
//        [--out target/aot/roots/omission-app.json]
//
// The app mode checks the VM-free native app: no engine, React, JavaScript
// DOM or parser, by graph and markers, while the retained renderer (Stylo,
// wgpu) must be found as the positive control; then it runs every fixture
// app headless from its pack and times its hot loop.
//
// It reads binaries as data and never executes the reference. It executes
// only the compiled-root runner this checkout built. Missing evidence is a
// failure, not a pass: the script exits 1 when a required input is absent,
// a forbidden crate or marker is found, or the positive controls fail.

import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { gzipSync } from "node:zlib";

const here = dirname(fileURLToPath(import.meta.url));
const repo = resolve(here, "../../..");

/** Marker strings per subsystem. Each must occur in a binary that links the subsystem. */
export const MARKERS = {
  "V8 engine": ["v8::", "V8 is", "WebAssembly.instantiate"],
  "QuickJS engine": ["JS_NewRuntime", "QuickJS", "quickjs"],
  "React and react-dom": ["__REACT_DEVTOOLS_GLOBAL_HOOK__", "react-dom", "Minified React error"],
  "@oxreact/dom JavaScript DOM": ["installDOM", "oxreact-dom", "bootstrapDocument"],
  "JavaScript parser (oxc)": ["oxc_parser", "oxc_ast", "Unterminated string"],
  "Style engine (Stylo)": ["Stylo", "stylo"],
  "GPU stack (wgpu)": ["wgpu"],
};

/** Crates whose presence in the runtime graph contradicts an omission. */
export const FORBIDDEN_CRATES = /^(v8|rusty_v8|rquickjs|rquickjs-core|rquickjs-sys|oxc_[a-z_]+|boa_engine|oxreact-js|oxreact-compact|oxreact-host|oxreact-compiler|swc_[a-z_]+)$/;

export function scan(bytes) {
  const counts = {};
  for (const [subsystem, markers] of Object.entries(MARKERS)) {
    counts[subsystem] = Object.fromEntries(markers.map((m) => [m, count(bytes, Buffer.from(m))]));
  }
  return counts;
}

function count(haystack, needle) {
  let n = 0;
  for (let i = haystack.indexOf(needle); i !== -1; i = haystack.indexOf(needle, i + needle.length)) n++;
  return n;
}

export const present = (counts, subsystem) => Object.values(counts[subsystem]).some((n) => n > 0);

function run(cmd, args, options = {}) {
  const r = spawnSync(cmd, args, { cwd: repo, encoding: "utf8", timeout: 300_000, ...options });
  if (r.error) throw r.error;
  return r;
}

function fileFacts(path) {
  const bytes = readFileSync(path);
  return { path, bytes: bytes.length, gzipBytes: gzipSync(bytes, { level: 9 }).length, sha256: createHash("sha256").update(bytes).digest("hex") };
}

function parseArgs(argv) {
  const args = {
    "roots-bin": "target/dist/oxreact-roots-run",
    reference: "target/dist/oxreact-runtime",
    analyzer: "target/debug/oxreact-roots",
    out: "target/aot/roots/omission.json",
  };
  for (let i = 0; i < argv.length; i += 2) args[argv[i].replace(/^--/, "")] = argv[i + 1];
  return args;
}

export function main(argv) {
  const args = parseArgs(argv);
  const failures = [];
  const evidence = { schema: 1, inputs: {}, failures };
  const need = (key) => {
    const path = resolve(repo, args[key]);
    if (!existsSync(path)) failures.push(`missing ${key}: ${path}`);
    return existsSync(path) ? path : null;
  };
  const rootsBin = need("roots-bin");
  const reference = need("reference");
  const analyzer = need("analyzer");

  // 1. Dependency graph of the compiled-root runtime (no compiler feature).
  const tree = run("cargo", ["tree", "-p", "oxreact-roots", "--no-default-features", "-e", "normal,build", "--prefix", "none", "--format", "{p}"]);
  if (tree.status !== 0) failures.push(`cargo tree failed: ${tree.stderr}`);
  const crates = [...new Set(tree.stdout.split("\n").map((l) => l.split(" ")[0]).filter(Boolean))].sort();
  const forbidden = crates.filter((c) => FORBIDDEN_CRATES.test(c));
  if (crates.length === 0) failures.push("empty dependency graph");
  if (forbidden.length) failures.push(`forbidden crates in the runtime graph: ${forbidden.join(", ")}`);
  evidence.runtimeGraph = { command: "cargo tree -p oxreact-roots --no-default-features -e normal,build", crates, forbidden };

  // 2. Marker scan of the stripped runner and, as a positive control, the
  //    V8 reference runtime (read only).
  if (rootsBin) {
    const bytes = readFileSync(rootsBin);
    const markers = scan(bytes);
    const control = count(bytes, Buffer.from("compiled root fault"));
    evidence.rootsBinary = { ...fileFacts(rootsBin), markers, controlMarker: { "compiled root fault": control } };
    if (control === 0) failures.push("positive control: the runner's own fault message was not found; the scan is not reading the binary");
    for (const subsystem of Object.keys(MARKERS)) {
      if (present(markers, subsystem)) failures.push(`${subsystem} marker found in ${rootsBin}`);
    }
    if (process.platform === "linux") {
      const ldd = run("ldd", [rootsBin]);
      evidence.rootsBinary.dynamicLibraries = ldd.stdout.split("\n").map((l) => l.trim().split(" ")[0]).filter(Boolean);
      if (/v8|quickjs|node/i.test(ldd.stdout)) failures.push("an engine library is linked dynamically");
    }
  }
  if (reference) {
    const markers = scan(readFileSync(reference));
    evidence.reference = { ...fileFacts(reference), markers };
    for (const subsystem of ["V8 engine", "@oxreact/dom JavaScript DOM"]) {
      if (!present(markers, subsystem)) failures.push(`positive control: no ${subsystem} marker in the V8 reference ${reference}`);
    }
  }

  // 3. Each eligible fixture: compile, run the stripped runner, and size
  //    the JavaScript the React path would ship for the same root.
  evidence.fixtures = [];
  const outDir = resolve(repo, dirname(args.out));
  mkdirSync(outDir, { recursive: true });
  if (analyzer && rootsBin) {
    const check = run(analyzer, ["check", "tests/aot/roots/roots.json", "--out-dir", outDir]);
    if (check.status !== 0) failures.push(`analyzer failed: ${check.stderr}`);
    const reports = check.status === 0 ? JSON.parse(check.stdout) : [];
    for (const [index, report] of reports.entries()) {
      const name = report.root.module.split("/").at(-2);
      const fixtureDir = resolve(repo, "tests/aot/roots", dirname(report.root.module));
      const entry = { name, eligible: report.eligible, reasons: report.reasons.map((r) => r.code) };
      evidence.fixtures.push(entry);
      if (!report.eligible) {
        failures.push(`${name} is not eligible`);
        continue;
      }
      const programPath = resolve(outDir, `root-${index}.program.json`);
      const programCopy = resolve(outDir, `${name}.program.json`);
      writeFileSync(programCopy, readFileSync(programPath));
      entry.program = fileFacts(programCopy);
      const runResult = run(rootsBin, [programCopy, "--script", resolve(fixtureDir, "script.json")]);
      entry.runnerExit = runResult.status;
      entry.runnerSummary = runResult.stdout.trim().split("\n").at(-1);
      if (runResult.status !== 0) failures.push(`${name}: the stripped runner failed: ${runResult.stderr}`);
      const bundle = resolve(outDir, `${name}.react-bundle.js`);
      const esbuild = run(resolve(repo, "node_modules/.bin/esbuild"), [
        resolve(fixtureDir, "main.tsx"), "--bundle", "--minify", "--format=esm", "--loader:.css=empty",
        "--define:process.env.NODE_ENV=\"production\"", `--outfile=${bundle}`, "--log-level=error",
      ]);
      if (esbuild.status === 0) entry.reactPathJavaScript = { ...fileFacts(bundle), note: "esbuild production bundle of the fixture entry: React, react-dom and the component" };
      else failures.push(`${name}: esbuild failed: ${esbuild.stderr}`);
    }
  }

  evidence.omitted = rootsBin ? Object.keys(MARKERS).filter((s) => !present(evidence.rootsBinary.markers, s)) : [];
  evidence.ok = failures.length === 0;
  writeFileSync(resolve(repo, args.out), JSON.stringify(evidence, null, 2) + "\n");
  for (const f of failures) console.error(`omission: ${f}`);
  console.log(`omission evidence: ${resolve(repo, args.out)} (${evidence.ok ? "ok" : "FAILED"})`);
  return evidence.ok ? 0 : 1;
}

/** Subsystems the native app must omit, and the ones it keeps on purpose. */
export const APP_OMITTED = ["V8 engine", "QuickJS engine", "React and react-dom", "@oxreact/dom JavaScript DOM", "JavaScript parser (oxc)"];
export const APP_RETAINED = ["Style engine (Stylo)", "GPU stack (wgpu)"];

const FIXTURE_APPS = [
  { name: "counter", bench: "inc" },
  { name: "list", bench: "order" },
  // Each toggle also appends to the undo history, as React's run does.
  { name: "reducer", bench: "toggle-build" },
];

export function mainApp(argv) {
  const args = {
    analyzer: "target/debug/oxreact-roots",
    oxreact: existsSync(resolve(repo, "target/dist/oxreact")) ? "target/dist/oxreact" : "target/debug/oxreact",
    out: "target/aot/roots/omission-app.json",
    clicks: "2000",
  };
  for (let i = 0; i < argv.length; i += 2) args[argv[i].replace(/^--/, "")] = argv[i + 1];
  const failures = [];
  const evidence = { schema: 1, mode: "app", failures };
  const need = (key) => {
    const path = args[key] && resolve(repo, args[key]);
    if (!path || !existsSync(path)) failures.push(`missing ${key}: ${path}`);
    return path && existsSync(path) ? path : null;
  };
  const appBin = need("app-bin");
  const analyzer = need("analyzer");
  const oxreact = need("oxreact");

  const treeArgs = ["tree", "-p", "oxreact-roots", "--no-default-features", "--features", "native", "-e", "normal,build", "--prefix", "none", "--format", "{p}"];
  const tree = run("cargo", treeArgs);
  if (tree.status !== 0) failures.push(`cargo tree failed: ${tree.stderr}`);
  const crates = [...new Set(tree.stdout.split("\n").map((l) => l.split(" ")[0]).filter(Boolean))].sort();
  const forbidden = crates.filter((c) => FORBIDDEN_CRATES.test(c));
  if (crates.length === 0) failures.push("empty dependency graph");
  if (forbidden.length) failures.push(`forbidden crates in the app graph: ${forbidden.join(", ")}`);
  evidence.appGraph = { command: `cargo ${treeArgs.slice(0, 7).join(" ")}`, crateCount: crates.length, forbidden, oxreactCrates: crates.filter((c) => c.startsWith("oxreact")) };

  if (appBin) {
    const bytes = readFileSync(appBin);
    const markers = scan(bytes);
    evidence.appBinary = { ...fileFacts(appBin), markers, controlMarker: { "oxreact-roots-app": count(bytes, Buffer.from("oxreact-roots-app")) } };
    if (evidence.appBinary.controlMarker["oxreact-roots-app"] === 0) failures.push("positive control: the app's own name was not found in its binary");
    for (const subsystem of APP_OMITTED) if (present(markers, subsystem)) failures.push(`${subsystem} marker found in ${appBin}`);
    for (const subsystem of APP_RETAINED) if (!present(markers, subsystem)) failures.push(`positive control: no ${subsystem} marker in the app, which renders with it`);
    if (process.platform === "linux") {
      const ldd = run("ldd", [appBin]);
      evidence.appBinary.dynamicLibraries = ldd.stdout.split("\n").map((l) => l.trim().split(" ")[0]).filter(Boolean);
      if (/v8|quickjs|node/i.test(ldd.stdout)) failures.push("an engine library is linked dynamically");
    }
  }

  evidence.fixtures = [];
  const outDir = resolve(repo, dirname(args.out), "omission-app");
  mkdirSync(outDir, { recursive: true });
  if (appBin && analyzer && oxreact) {
    for (const { name, bench } of FIXTURE_APPS) {
      const fixtureDir = resolve(repo, "tests/aot/roots/fixtures", name);
      const entry = { name };
      evidence.fixtures.push(entry);
      const web = mkdtempSync(resolve(outDir, `${name}-`));
      const app = run(analyzer, ["app", fixtureDir, "--out", resolve(web, "web")]);
      if (app.status !== 0) {
        failures.push(`${name}: not eligible as an app: ${app.stdout.slice(0, 400)}`);
        continue;
      }
      const pack = resolve(web, `${name}.oxpak`);
      const packed = run(oxreact, ["pack", resolve(web, "web"), "--out", pack]);
      if (packed.status !== 0) {
        failures.push(`${name}: pack failed: ${packed.stderr}`);
        continue;
      }
      entry.pack = fileFacts(pack);
      const played = run(appBin, [pack, "--headless", "--script", resolve(fixtureDir, "script.json"), "--out", resolve(web, "native.json")]);
      entry.scriptExit = played.status;
      if (played.status !== 0) failures.push(`${name}: the app failed its script: ${played.stderr}`);
      const timed = run(appBin, [pack, "--bench", args.clicks, "--target", bench]);
      if (timed.status === 0) entry.hotLoop = JSON.parse(timed.stdout);
      else failures.push(`${name}: the hot loop failed: ${timed.stderr}`);
    }
  }
  evidence.omitted = appBin ? APP_OMITTED.filter((s) => !present(evidence.appBinary.markers, s)) : [];
  evidence.ok = failures.length === 0;
  writeFileSync(resolve(repo, args.out), JSON.stringify(evidence, null, 2) + "\n");
  for (const f of failures) console.error(`omission: ${f}`);
  console.log(`app omission evidence: ${resolve(repo, args.out)} (${evidence.ok ? "ok" : "FAILED"})`);
  return evidence.ok ? 0 : 1;
}

if (process.argv[1] === fileURLToPath(import.meta.url)) {
  const argv = process.argv.slice(2);
  process.exitCode = argv.includes("--app-bin") ? mainApp(argv) : main(argv);
}

export { statSync };
