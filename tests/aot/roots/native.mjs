// SPDX-License-Identifier: MIT
// End-to-end check of a VM-free app built from an opted-in fixture:
//
//  1. `oxreact-roots app` proves the app eligible and writes its web
//     directory (document, stylesheets, compiled program; no script);
//  2. `oxreact pack` packs it and `oxreact-roots-app --headless` runs the
//     interaction script through the native hit test and input controller,
//     logging every input message;
//  3. react-replay.mjs delivers the same messages to upstream React on
//     @oxreact/dom's own input controller, and `oxreact-roots compare`
//     compares documents, identity, element state and focus;
//  4. with --v8, the fixture's React build (the same document plus the
//     bundled entry) runs on the V8 runtime through its test-control
//     driver, and screenshots at every checkpoint are compared with the
//     native app's.
//
//   node tests/aot/roots/native.mjs --fixture counter [--script <steps.json>]
//        [--v8] [--out-dir <dir>]
//
// Binaries: OXREACT_ROOTS_BIN, OXREACT_ROOTS_APP_BIN, OXREACT_BIN,
// OXREACT_RUNTIME_BIN (defaults under target/).

import { execFileSync, spawnSync } from "node:child_process";
import { copyFileSync, existsSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const here = dirname(fileURLToPath(import.meta.url));
export const repo = resolve(here, "../../..");

const bin = (env, ...candidates) => {
  if (process.env[env]) return resolve(process.env[env]);
  return candidates.map((c) => join(repo, c)).find((c) => existsSync(c)) ?? join(repo, candidates[0]);
};
export const binaries = () => ({
  roots: bin("OXREACT_ROOTS_BIN", "target/debug/oxreact-roots", "target/release/oxreact-roots"),
  app: bin("OXREACT_ROOTS_APP_BIN", "target/debug/oxreact-roots-app", "target/release/oxreact-roots-app"),
  oxreact: bin("OXREACT_BIN", "target/dist/oxreact", "target/debug/oxreact"),
  runtime: bin("OXREACT_RUNTIME_BIN", "target/dist/oxreact-runtime", "target/debug/oxreact-runtime"),
});

function run(command, args, { timeout = 120, allow = [0] } = {}) {
  const r = spawnSync(process.execPath, [join(repo, "scripts/with-timeout.mjs"), String(timeout), command, ...args], {
    cwd: repo,
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
  });
  if (!allow.includes(r.status)) {
    throw new Error(`${command} ${args.join(" ")} exited ${r.status}\n${r.stderr}`);
  }
  return r;
}

const DECLARATION = "oxreact-roots.json";

/** Builds, runs and compares one fixture. Returns a summary. */
export async function runFixture({ fixture, script, outDir, v8 = false, pixels = v8 }) {
  const fixtureDir = resolve(repo, "tests/aot/roots/fixtures", fixture);
  const decl = JSON.parse(readFileSync(join(fixtureDir, DECLARATION), "utf8"));
  const steps = script ?? join(fixtureDir, "script.json");
  mkdirSync(outDir, { recursive: true });
  const work = mkdtempSync(join(outDir, `${fixture}-`));
  const b = binaries();
  const summary = { fixture, work, script: steps };

  // 1. Eligibility after lowering; the web directory has no script.
  const web = join(work, "web");
  const report = JSON.parse(run(b.roots, ["app", fixtureDir, "--out", web]).stdout);
  summary.eligible = report.eligible;
  summary.removed = report.removed;
  const html = readFileSync(join(web, "index.html"), "utf8");
  if (/<script/i.test(html)) throw new Error("the VM-free document has a script");

  // 2. Pack and run natively.
  const pack = join(work, "native.oxpak");
  run(b.oxreact, ["pack", web, "--out", pack]);
  const native = join(work, "native.json");
  const shots = join(work, "native-shots");
  run(b.app, [pack, "--headless", "--script", steps, "--out", native, ...(pixels ? ["--screenshots", shots] : [])]);
  const recording = JSON.parse(readFileSync(native, "utf8"));
  summary.native = { frames: recording.frames, inputMessages: recording.input.length, timing: recording.timing };

  // 3. The same input through React on @oxreact/dom's controller.
  const replay = join(work, "replay.json");
  run(process.execPath, [
    join(here, "react-replay.mjs"),
    "--module", join(fixtureDir, decl.module), "--export", decl.export,
    "--recording", native, "--out", replay,
  ]);
  const comparison = join(work, "compare.json");
  const compared = run(b.roots, ["compare", native, replay, "--out", comparison], { allow: [0, 1] });
  const result = JSON.parse(readFileSync(comparison, "utf8"));
  summary.react = {
    equal: result.equal,
    checkpoints: result.checkpoints.map((c) => ({ name: c.name, equal: c.equal, divergence: c.divergence ?? null })),
    stderr: compared.stderr.trim(),
  };

  // 4. Pixels against the V8 runtime running the React build.
  if (v8) summary.v8 = await compareWithV8({ fixtureDir, decl, web, work, steps, shots, b });
  writeFileSync(join(work, "summary.json"), JSON.stringify(summary, null, 2));
  return summary;
}

/** The React build: the same document with the bundled entry in place of the program. */
function reactPack({ fixtureDir, decl, web, work, b }) {
  const reactWeb = join(work, "react-web");
  mkdirSync(reactWeb, { recursive: true });
  for (const entry of readdirSync(web, { withFileTypes: true })) {
    if (entry.isFile() && entry.name !== "index.html") copyFileSync(join(web, entry.name), join(reactWeb, entry.name));
  }
  const esbuild = join(repo, "node_modules/.bin/esbuild");
  execFileSync(esbuild, [
    join(fixtureDir, decl.entry), "--bundle", "--format=esm", "--minify", "--jsx=automatic",
    "--define:process.env.NODE_ENV=\"production\"", "--loader:.css=empty", `--outfile=${join(reactWeb, "main.js")}`,
  ], { cwd: repo, stdio: "pipe", timeout: 120_000 });
  const html = readFileSync(join(web, "index.html"), "utf8")
    .replace("</head>", `  <script type="module" src="/main.js"></script>\n  </head>`);
  writeFileSync(join(reactWeb, "index.html"), html);
  const pack = join(work, "react.oxpak");
  run(b.oxreact, ["pack", reactWeb, "--out", pack]);
  return pack;
}

async function compareWithV8({ fixtureDir, decl, web, work, steps, shots, b }) {
  const { runV8Trace } = await import(join(repo, "tests/aot/traces/src/runners.mjs"));
  const { comparePngBuffers, DEFAULT_TOLERANCE } = await import(join(repo, "tests/reftests/src/compare.mjs"));
  const pack = reactPack({ fixtureDir, decl, web, work, b });
  const script = JSON.parse(readFileSync(steps, "utf8"));
  const v8Shots = join(work, "v8-shots");
  const annotated = [];
  const names = ["mount"];
  annotated.push({ id: "mount", screenshotName: "00-mount", step: { screenshot: join(v8Shots, "00-mount.png") } });
  for (const [index, step] of script.steps.entries()) {
    if (step.op === "click") {
      for (let i = 0; i < (step.repeat ?? 1); i++) {
        annotated.push({ id: `s${index}-${i}`, step: { click: `[data-testid="${step.target}"]` } });
      }
    } else if (step.op === "key") {
      annotated.push({ id: `s${index}`, step: { key: step.shift ? { key: step.key, shift: true } : step.key } });
    } else if (step.op === "checkpoint") {
      const name = `${String(names.length).padStart(2, "0")}-${step.name}`;
      names.push(step.name);
      annotated.push({ id: step.name, screenshotName: name, step: { screenshot: join(v8Shots, `${name}.png`) } });
    } else if (step.op === "unmount") {
      break; // the runtime has no unmount; pixels stop at the last checkpoint
    } else {
      throw new Error(`step ${index} (${step.op}) has no V8 driver equivalent`);
    }
  }
  const trace = await runV8Trace({ runtimeBin: b.runtime, packPath: pack, annotatedSteps: annotated });
  if (trace.error) throw new Error(`V8 run failed: ${trace.error}`);
  const results = [];
  for (const [i, name] of names.entries()) {
    const file = `${String(i).padStart(2, "0")}-${name}.png`;
    const left = readFileSync(join(shots, file));
    const right = readFileSync(join(v8Shots, file));
    const r = comparePngBuffers(right, left, { generateDiff: true });
    if (r.diffPng) writeFileSync(join(work, `diff-${file}`), r.diffPng);
    results.push({
      checkpoint: name, pass: r.pass, diffPixels: r.diffPixels, diffRatio: r.diffRatio,
      maxObservedDelta: r.maxObservedDelta, reason: r.reason ?? null,
    });
  }
  return { tolerance: DEFAULT_TOLERANCE, pass: results.every((r) => r.pass), checkpoints: results };
}

if (import.meta.url === `file://${process.argv[1]}`) {
  const args = process.argv.slice(2);
  const flag = (name) => {
    const i = args.indexOf(name);
    return i >= 0 ? args[i + 1] : undefined;
  };
  const summary = await runFixture({
    fixture: flag("--fixture") ?? "counter",
    script: flag("--script") && resolve(flag("--script")),
    outDir: resolve(flag("--out-dir") ?? join(repo, "target/aot/roots/runs")),
    v8: args.includes("--v8"),
    pixels: args.includes("--v8") || args.includes("--pixels"),
  });
  process.stdout.write(`${JSON.stringify(summary, null, 2)}\n`);
  const ok = summary.react.equal && (summary.v8 === undefined || summary.v8.pass);
  process.exit(ok ? 0 : 1);
}
