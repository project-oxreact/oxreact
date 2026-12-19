#!/usr/bin/env node
// SPDX-License-Identifier: MIT
// Build disposable `.oxpak` fixtures for the opt-in AOT release rehearsal:
// two tiny DOM versions for rollback and an unmodified apps/counter pack
// compiled to QuickJS-ng bytecode by the real CLI + compact runtime.

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

import {
  SCHEMA,
  artifactDigest,
  assertOutputFile,
  commandLine,
  excerpt,
  executableSuffix,
  fileDigest,
  hostPlatformId,
  packBytecodeManifest,
  packManifest,
  parseArgs,
  readPack,
  repoRoot,
  resolveBinaryPath,
  runProcess,
  sha256File,
  usageLine,
  writeJsonAtomic,
} from "./release-lib.mjs";

const CLI_SPEC = {
  cli: { type: "string", required: true },
  out: { type: "string", required: true },
  report: { type: "string" },
  compact: { type: "string" },
  "counter-dir": { type: "string" },
  "counter-dist": { type: "string" },
  "skip-counter": { type: "boolean" },
  timeout: { type: "number" },
};

/**
 * Locate the build output produced by the real CLI from the requested `--out`
 * path. macOS Mach-O outputs become `<out>.app` bundles (or a directory if the
 * caller already named one); Windows PE outputs gain `.exe`; Linux outputs are
 * the exact file. Returns the shipped artifact, executable and split pack.
 */
export function resolveBuiltApp(outPath) {
  const requested = path.resolve(outPath);
  const asFile = (candidate) => {
    if (fs.existsSync(candidate) && fs.statSync(candidate).isFile()) return candidate;
    return null;
  };
  const direct = asFile(requested);
  if (direct) return { kind: "file", path: direct, executable: direct, pack: null };
  const withExe = asFile(`${requested}.exe`);
  if (withExe) return { kind: "file", path: withExe, executable: withExe, pack: null };
  const bundle = fs.existsSync(requested) && fs.statSync(requested).isDirectory() && requested.endsWith(".app")
    ? requested
    : `${requested}.app`;
  if (fs.existsSync(bundle) && fs.statSync(bundle).isDirectory()) {
    const plist = path.join(bundle, "Contents", "Info.plist");
    const macosDir = path.join(bundle, "Contents", "MacOS");
    const pack = path.join(bundle, "Contents", "Resources", "app.oxpak");
    if (!fs.existsSync(plist) || !fs.statSync(plist).isFile()) {
      throw new Error(`macOS build output is not an app bundle (missing Info.plist): ${bundle}`);
    }
    if (!fs.existsSync(macosDir) || !fs.statSync(macosDir).isDirectory()) {
      throw new Error(`macOS app bundle has no Contents/MacOS: ${bundle}`);
    }
    const executables = fs.readdirSync(macosDir)
      .map((name) => path.join(macosDir, name))
      .filter((candidate) => fs.statSync(candidate).isFile());
    if (executables.length !== 1) {
      throw new Error(`macOS app bundle must contain one executable, found ${executables.length}: ${bundle}`);
    }
    if (!fs.existsSync(pack) || !fs.statSync(pack).isFile()) {
      throw new Error(`macOS app bundle has no split Contents/Resources/app.oxpak: ${bundle}`);
    }
    return { kind: "bundle", path: bundle, executable: executables[0], pack };
  }
  throw new Error(
    `compact build output not found from ${requested} (expected a file, ${requested}.exe, or ${requested}.app bundle)`,
  );
}

function fixtureHtml(label) {
  return `<!-- SPDX-License-Identifier: MIT -->
<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <title>Oxreact AOT release fixture ${label}</title>
</head>
<body>
  <main id="version" data-fixture="${label}">${label}</main>
  <script>
    document.documentElement.dataset.fixtureReady = document.getElementById("version").textContent;
  </script>
</body>
</html>
`;
}

async function runChecked(log, label, command, args, options) {
  const result = await runProcess(command, args, options);
  const entry = {
    label,
    command: commandLine(command, args),
    exitCode: result.status,
    signal: result.signal,
    timedOut: result.timedOut,
    durationMs: Math.round(result.durationMs),
    stdout: excerpt(result.stdout, 2048),
    stderr: excerpt(result.stderr, 2048),
  };
  log.push(entry);
  if (!result.ok) {
    const detail = result.timedOut
      ? "timed out"
      : result.spawnError
        ? `spawn failed: ${result.spawnError}`
        : `exited with ${result.status}`;
    throw new Error(`${label} ${detail}: ${excerpt(result.stderr, 4096) || excerpt(result.stdout, 4096)}`);
  }
  return result;
}

export async function createFixtures({
  cli,
  outDir,
  compact,
  counterDir = path.join(repoRoot, "apps/counter"),
  counterDist = path.join(repoRoot, "apps/counter/dist"),
  skipCounter = false,
  timeoutMs = 120_000,
  env = process.env,
  reportPath,
  generatedAt = new Date().toISOString(),
}) {
  const log = [];
  const cliPath = resolveBinaryPath(cli);
  const out = path.resolve(outDir);
  fs.mkdirSync(out, { recursive: true });

  const report = {
    schema: SCHEMA.fixtures,
    ok: false,
    generatedAt,
    platform: hostPlatformId(),
    host: { platform: process.platform, arch: process.arch, node: process.version },
    inputs: {
      cli: fileDigest(cliPath),
      compact: null,
      counterDir: path.resolve(counterDir),
      counterDist: path.resolve(counterDist),
    },
    packs: {},
    counterBuild: null,
    steps: log,
    errors: [],
  };

  const finish = (error) => {
    if (error) {
      report.errors.push(error.message);
      report.ok = false;
    } else {
      report.ok = report.errors.length === 0;
    }
    if (reportPath) writeJsonAtomic(reportPath, report);
    if (error) throw error;
    return report;
  };

  try {
    let compactPath = null;
    if (compact) {
      compactPath = resolveBinaryPath(compact);
    } else {
      const sibling = path.join(
        path.dirname(cliPath),
        `oxreact-compact${executableSuffix()}`,
      );
      if (fs.existsSync(sibling)) compactPath = resolveBinaryPath(sibling);
    }
    if (compactPath) report.inputs.compact = fileDigest(compactPath);

    for (const variant of [
      { key: "previous", label: "rollback-v1", pack: "v1.oxpak", name: "oxreact-aot-release-v1" },
      { key: "next", label: "rollback-v2", pack: "v2.oxpak", name: "oxreact-aot-release-v2" },
    ]) {
      const webDir = path.join(out, `web-${variant.label}`);
      fs.mkdirSync(webDir, { recursive: true });
      fs.writeFileSync(path.join(webDir, "index.html"), fixtureHtml(variant.label));
      const packPath = path.join(out, variant.pack);
      await runChecked(
        log,
        `pack-${variant.label}`,
        cliPath,
        ["pack", webDir, "--out", packPath, "--name", variant.name],
        { timeoutMs, cwd: repoRoot, env },
      );
      const entries = readPack(packPath);
      if (!entries.some((entry) => entry.path === "/index.html")) {
        throw new Error(`${packPath}: fixture pack is missing /index.html`);
      }
      if (!entries.some((entry) => entry.path === "/__oxreact/document.bin")) {
        throw new Error(`${packPath}: fixture pack is missing /__oxreact/document.bin`);
      }
      const manifest = packManifest(entries);
      report.packs[variant.key] = {
        ...fileDigest(packPath),
        label: variant.label,
        versionText: variant.label,
        appName: manifest?.app_name ?? null,
        entryCount: entries.length,
        source: "oxreact pack",
      };
    }

    if (!skipCounter) {
      if (!fs.existsSync(path.join(counterDist, "index.html"))) {
        throw new Error(
          `counter app build output not found at ${counterDist}; run the app's own build before creating fixtures`,
        );
      }
      const counterSourcePack = path.join(out, "counter-source.oxpak");
      await runChecked(
        log,
        "pack-counter-source",
        cliPath,
        ["pack", path.resolve(counterDist), "--out", counterSourcePack, "--name", "app-counter"],
        { timeoutMs, cwd: repoRoot, env },
      );
      const sourceEntries = readPack(counterSourcePack);
      const sourceManifest = packManifest(sourceEntries);
      report.packs.counterSource = {
        ...fileDigest(counterSourcePack),
        label: "counter-source",
        appName: sourceManifest?.app_name ?? null,
        entryCount: sourceEntries.length,
        source: "oxreact pack",
      };

      if (!compactPath) {
        throw new Error(`compact runtime not found next to ${cliPath} and --compact was not given`);
      }
      const bytecodePack = path.join(out, "counter-bytecode.oxpak");
      const compactBinary = path.join(out, `counter-compact-bin${executableSuffix()}`);
      const buildResult = await runChecked(
        log,
        "build-counter-compact-bytecode",
        cliPath,
        [
          "build",
          "--no-installer",
          "--runtime",
          "compact",
          "--developer-hooks",
          "--skip-app-build",
          "--dist",
          path.resolve(counterDist),
          "--out",
          compactBinary,
          "--oxpak-out",
          bytecodePack,
          path.resolve(counterDir),
        ],
        {
          timeoutMs,
          cwd: repoRoot,
          env: { ...env, OXREACT_COMPACT_BIN: compactPath },
        },
      );
      const entries = readPack(bytecodePack);
      const manifest = packBytecodeManifest(entries);
      if (!manifest) {
        throw new Error(`${bytecodePack}: compact build did not include /__oxreact_aot/manifest.json`);
      }
      if (manifest.schema !== 1 || manifest.descriptor?.engine !== "quickjs-ng" || manifest.descriptor?.runtime !== "compact") {
        throw new Error(`${bytecodePack}: invalid compact bytecode manifest descriptor`);
      }
      if (!Array.isArray(manifest.modules) || manifest.modules.length === 0) {
        throw new Error(`${bytecodePack}: compact bytecode manifest contains no modules`);
      }
      report.packs.counterBytecode = {
        ...fileDigest(bytecodePack),
        label: "counter-bytecode",
        source: "oxreact build --runtime compact",
        entryCount: entries.length,
        hasBytecodeManifest: true,
        bytecodeModuleCount: manifest.modules.length,
        entryHtml: manifest.entryHtml ?? null,
        descriptor: manifest.descriptor,
      };
      const builtApp = resolveBuiltApp(compactBinary);
      const executableDigest = fileDigest(builtApp.executable);
      const splitPackDigest = builtApp.pack ? fileDigest(builtApp.pack) : null;
      if (builtApp.kind === "bundle" && splitPackDigest?.sha256 !== report.packs.counterBytecode.sha256) {
        // The split Resources/app.oxpak and the standalone --oxpak-out copy are
        // produced from the same bytes; mismatch means the bundle is stale.
        throw new Error("macOS app bundle split app.oxpak digest does not match the built counter bytecode pack");
      }
      report.counterBuild = {
        binary: artifactDigest(builtApp.path, "compact counter build output"),
        kind: builtApp.kind,
        artifactPath: path.resolve(builtApp.path),
        executablePath: path.resolve(builtApp.executable),
        executable: executableDigest,
        packPath: builtApp.pack ? path.resolve(builtApp.pack) : null,
        pack: splitPackDigest,
        buildOk: buildResult.status === 0,
        bytecodeModules: manifest.modules.length,
      };
    }

    return finish(null);
  } catch (error) {
    return finish(error);
  }
}

async function main(argv) {
  let args;
  try {
    args = parseArgs(argv, CLI_SPEC);
  } catch (error) {
    console.error(`release-fixtures: ${error.message}\n${usageLine("release-fixtures.mjs", "--cli <oxreact> --out <dir> [--report <file>] [--compact <oxreact-compact>] [--counter-dir <dir>] [--counter-dist <dir>] [--skip-counter] [--timeout <seconds>]")}`);
    return 2;
  }
  const reportPath = args.report
    ? assertOutputFile(args.report)
    : path.join(path.resolve(args.out), "fixtures.json");
  try {
    const report = await createFixtures({
      cli: args.cli,
      outDir: args.out,
      compact: args.compact,
      counterDir: args["counter-dir"] ?? path.join(repoRoot, "apps/counter"),
      counterDist: args["counter-dist"] ?? path.join(repoRoot, "apps/counter/dist"),
      skipCounter: args["skip-counter"],
      timeoutMs: (args.timeout ?? 120) * 1000,
      reportPath,
    });
    console.log(`fixtures: ok (${Object.keys(report.packs).length} packs) -> ${reportPath}`);
    return 0;
  } catch (error) {
    console.error(`release-fixtures: ${error.message}`);
    if (fs.existsSync(reportPath)) {
      console.error(`partial report: ${reportPath} (${sha256File(reportPath)})`);
    }
    return 1;
  }
}

const isMain = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  process.exitCode = await main(process.argv.slice(2));
}
