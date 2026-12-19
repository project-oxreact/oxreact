// SPDX-License-Identifier: MIT
// Produce A, B and C from a single web build. Keep all generated data outside
// the workspaces, especially the unmodified Excalidraw submodule.
import { createHash } from "node:crypto";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { parseArgs } from "node:util";
import { resolveBuiltApp } from "./release-fixtures.mjs";
import { hostPlatformId, measureDistributionSize } from "./distribution-size.mjs";
import { npmCommand } from "../npm/npm-command.mjs";
import { appDir, assertSubmoduleClean, buildDir, buildWithYarn, repoRoot } from "../../tests/excalidraw/src/build.mjs";

const suffix = process.platform === "win32" ? ".exe" : "";
const fixtures = ["shell", "counter", "virtual-list", "shadcn", "workbench", "excalidraw"];

function run(cmd, args, env = process.env) {
  return execFileSync(cmd, args, { cwd: repoRoot, timeout: 300_000, encoding: "utf8", env,
    maxBuffer: 16 * 1024 * 1024, stdio: ["ignore", "pipe", "pipe"] });
}

function hash(file) {
  const h = createHash("sha256");
  const fd = fs.openSync(file, "r");
  try {
    const buffer = Buffer.allocUnsafe(1 << 20);
    let n;
    while ((n = fs.readSync(fd, buffer)) > 0) h.update(buffer.subarray(0, n));
    return h.digest("hex");
  } finally {
    fs.closeSync(fd);
  }
}

function prepare(name, dir, reuseExcalidraw) {
  const web = path.join(dir, "dist");
  if (name === "excalidraw") {
    assertSubmoduleClean();
    if (!reuseExcalidraw) buildWithYarn();
    assertSubmoduleClean();
    return { project: appDir, web: buildDir, config: ["--config", path.join(repoRoot, "apps/excalidraw/oxreact.config.ts")] };
  }
  if (name === "shell") {
    fs.mkdirSync(web, { recursive: true });
    fs.writeFileSync(path.join(web, "index.html"), "<!DOCTYPE html><html><body></body></html>\n");
    fs.writeFileSync(path.join(dir, "package.json"), JSON.stringify({ name, version: "1.0.0" }));
    return { project: dir, web, config: [] };
  }
  const { command, args } = npmCommand("npm", ["run", "build", "--workspace", "@oxreact/app-" + name, "--", "--outDir", web]);
  run(command, args);
  return { project: path.join(repoRoot, "apps", name), web, config: [] };
}

export function packageFixture({ cli, reference, compact, dir, name, variant, input, hooks }) {
  const dest = path.join(dir, variant);
  fs.mkdirSync(dest, { recursive: true });
  const out = path.join(dest, name);
  const pack = out + ".oxpak";
  const runtime = variant === "A" ? reference : compact;
  const start = performance.now();
  run(cli, ["build", input.project, "--skip-app-build", "--dist", input.web, ...input.config,
    "--no-installer", "--explain", "--out", out, "--oxpak-out", pack,
    "--runtime", variant === "A" ? reference : "compact",
    ...(variant === "B" ? ["--compact-source"] : []), ...(hooks ? ["--developer-hooks"] : [])],
    { ...process.env, OXREACT_COMPACT_BIN: compact, OXREACT_AOT_DIR: dest });
  const buildMs = performance.now() - start;
  const report = JSON.parse(fs.readFileSync(path.join(dest, "build-report.json")));
  if (report.selectedRuntime.templateSha256 !== hash(runtime)) throw Error("selected runtime digest mismatch");
  if (variant !== "A" && report.selectedRuntime.descriptor.engine !== "quickjs-ng") throw Error("wrong compact runtime");
  const compiled = Object.keys(report.artifactBytes).length > 0;
  if (compiled !== (variant === "C" && name !== "shell")) throw Error("unexpected compilation mode");
  const built = resolveBuiltApp(out);
  const { executable: binary, pack: bundlePack } = built;
  const packSha256 = hash(pack);
  const platform = hostPlatformId();
  if (!platform) throw Error(`unsupported host platform ${process.platform}-${process.arch} for distribution size measurement`);
  const distributionSize = measureDistributionSize(built.path, {
    platform,
    expectedExecutable: binary,
    expectedPack: bundlePack ?? undefined,
  });
  if (bundlePack && distributionSize.splitPackSha256 !== packSha256) {
    throw Error("bundle resources differ from the standalone pack");
  }
  if (distributionSize.executableBytes !== fs.statSync(binary).size) {
    throw Error("distribution measurement executable size differs from resolved executable");
  }
  const packInspection = JSON.parse(run(cli, ["inspect", "--dump-pack", pack, "--json"])).pack;
  if (Boolean(packInspection.compact) !== compiled) throw Error("pack differs from the compiler report");
  return { name, variant, buildMs, hooks, input: report.inputSha256, binary, pack,
    templateSha256: hash(runtime), runtimeBytes: fs.statSync(runtime).size, packBytes: fs.statSync(pack).size,
    wholeExecutableBytes: fs.statSync(binary).size, outputBytes: report.outputBytes,
    executableSha256: distributionSize.executableSha256, packSha256, bundlePack, compiled,
    distributionSize,
    installedDistributionBytes: distributionSize.totalInstalledBytes,
    compressedDownloadProxyBytes: distributionSize.compressedDownloadProxyBytes };
}

export function main(args) {
  const { values } = parseArgs({ args, options: {
    variants: { type: "string", default: "ABC" }, fixtures: { type: "string", default: fixtures.join(",") },
    "reuse-excalidraw": { type: "boolean" }, "developer-hooks": { type: "boolean" },
  } });
  const names = values.fixtures.split(",");
  if (names.some(n => !fixtures.includes(n)) || !/^(?=.)A?B?C?$/.test(values.variants)) throw Error("invalid fixture or variant");
  const base = path.join(repoRoot, "target", "aot");
  fs.mkdirSync(base, { recursive: true });
  const output = fs.mkdtempSync(path.join(base, "comparison-"));
  const dist = path.join(repoRoot, "target/dist");
  const cli = path.resolve(process.env.OXREACT_BIN || path.join(dist, "oxreact" + suffix));
  const reference = path.resolve(process.env.OXREACT_RUNTIME_BIN || path.join(dist, "oxreact-runtime" + suffix));
  const compact = path.resolve(process.env.OXREACT_COMPACT_BIN || path.join(dist, "oxreact-compact" + suffix));
  const results = [];
  console.log(output);
  for (const name of names) {
    const dir = path.join(output, name);
    const input = prepare(name, dir, values["reuse-excalidraw"]);
    let expected;
    for (const variant of values.variants) {
      try {
        const record = packageFixture({ cli, reference, compact, dir, name, variant, input, hooks: !!values["developer-hooks"] });
        expected ??= record.input;
        if (!expected || record.input !== expected) throw Error("fixture inputs changed between variants");
        results.push(record);
        console.log(name, variant, record.runtimeBytes, record.packBytes, record.outputBytes);
      } catch (err) {
        const error = (err.stderr || err.message).toString().slice(0, 2000);
        results.push({ name, variant, error });
        console.error(name, variant, error);
        process.exitCode = 1;
      }
      fs.writeFileSync(path.join(output, "fixtures.json"), JSON.stringify(results, null, 2) + "\n");
    }
  }
  return output;
}

if (import.meta.main) main(process.argv.slice(2));
