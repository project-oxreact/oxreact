#!/usr/bin/env node
// SPDX-License-Identifier: MIT
// Rollback rehearsal with disposable test fixtures. Each built runtime is
// installed into a temporary fixture directory next to two distinct fixture
// packs, updated atomically, verified, rolled back to a byte-identical previous
// fixture, and then subjected to injected swap failure and corrupt-update
// rejection. An ephemeral ML-DSA-65 key signs a disposable artifact and builds
// a manifest through the real CLI; no production key, secret or network is used.

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

import {
  SCHEMA,
  assertOutputFile,
  commandLine,
  copyTree,
  createTempWorkspace,
  excerpt,
  executableSuffix,
  fileDigest,
  hostPlatformId,
  hostTargetString,
  parseArgs,
  readJsonFile,
  readPack,
  repoRoot,
  resolveBinaryPath,
  resolveExistingFile,
  runProcess,
  sha256File,
  sha256Text,
  usageLine,
  writeJsonAtomic,
} from "./release-lib.mjs";

const CLI_SPEC = {
  out: { type: "string", required: true },
  compact: { type: "string" },
  reference: { type: "string" },
  fixtures: { type: "string" },
  "pack-previous": { type: "string" },
  "pack-next": { type: "string" },
  cli: { type: "string" },
  timeout: { type: "number" },
  "work-dir": { type: "string" },
  "keep-work": { type: "boolean" },
  platform: { type: "string" },
  target: { type: "string" },
};

const REQUIRED_ARTIFACT_CASES = [
  "initial-smoke",
  "update-apply",
  "update-smoke",
  "rollback-restore",
  "rollback-smoke",
  "update-failure-keeps-previous",
  "corrupt-update-rejected",
  "staging-cleanup",
];

function layoutFor(dir, artifactName) {
  const exe = `oxreact-${artifactName}${executableSuffix()}`;
  if (process.platform === "darwin") {
    return {
      root: dir,
      executable: path.join(dir, "Contents", "MacOS", exe),
      pack: path.join(dir, "Contents", "Resources", "app.oxpak"),
      metadata: path.join(dir, "Contents", "Resources", "rollback.json"),
      plist: path.join(dir, "Contents", "Info.plist"),
    };
  }
  return {
    root: dir,
    executable: path.join(dir, "bin", exe),
    pack: path.join(dir, "app.oxpak"),
    metadata: path.join(dir, "rollback.json"),
    plist: null,
  };
}

function ensureExecutableMode(filePath) {
  if (process.platform !== "win32") fs.chmodSync(filePath, 0o755);
}

function copyFileFast(source, destination) {
  fs.mkdirSync(path.dirname(destination), { recursive: true });
  try {
    fs.copyFileSync(source, destination, fs.constants.COPYFILE_FICLONE);
  } catch {
    fs.copyFileSync(source, destination);
  }
}

function writeLiveFixture(dir, { artifactName, binaryPath, packPath, versionLabel, packSha256 }) {
  const layout = layoutFor(dir, artifactName);
  fs.mkdirSync(path.dirname(layout.executable), { recursive: true });
  fs.mkdirSync(path.dirname(layout.pack), { recursive: true });
  copyFileFast(binaryPath, layout.executable);
  ensureExecutableMode(layout.executable);
  copyFileFast(packPath, layout.pack);
  const metadata = {
    artifact: artifactName,
    versionLabel,
    packSha256,
    executableBytes: fs.statSync(layout.executable).size,
  };
  fs.writeFileSync(layout.metadata, `${JSON.stringify(metadata, null, 2)}\n`);
  if (layout.plist) {
    fs.writeFileSync(
      layout.plist,
      `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleIdentifier</key><string>org.oxreact.aot.rollback-fixture</string>
  <key>CFBundleName</key><string>OxreactRollbackFixture</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>1.0</string>
</dict>
</plist>
`,
    );
  }
  return layout;
}

function copyFixtureTree(source, destination, artifactName) {
  copyTree(source, destination);
  const layout = layoutFor(destination, artifactName);
  if (fs.existsSync(layout.executable)) ensureExecutableMode(layout.executable);
}

function treeDigest(root) {
  const files = [];
  const visit = (dir) => {
    for (const name of fs.readdirSync(dir).sort()) {
      const full = path.join(dir, name);
      const stat = fs.lstatSync(full);
      const relative = path.relative(root, full).split(path.sep).join("/");
      if (stat.isDirectory()) {
        visit(full);
      } else if (stat.isFile()) {
        files.push({ path: relative, size: stat.size, sha256: sha256File(full) });
      } else {
        throw new Error(`fixture tree contains unsupported entry: ${relative}`);
      }
    }
  };
  visit(root);
  const digest = sha256Text(JSON.stringify(files));
  return { digest, files };
}

function listStagingEntries(parent) {
  if (!fs.existsSync(parent)) return [];
  return fs.readdirSync(parent).filter((name) => name.startsWith(".oxreact-aot-update-")).sort();
}

/**
 * Validate a staged fixture before any swap. Returns metadata and pack entry
 * count; throws on missing/foreign files, metadata mismatch or malformed pack.
 */
function validateFixtureDir(dir, artifactName) {
  if (!fs.existsSync(dir) || !fs.statSync(dir).isDirectory()) {
    throw new Error(`staged fixture directory is missing: ${dir}`);
  }
  const layout = layoutFor(dir, artifactName);
  for (const [label, file] of [
    ["executable", layout.executable],
    ["pack", layout.pack],
    ["metadata", layout.metadata],
  ]) {
    if (!fs.existsSync(file) || !fs.statSync(file).isFile()) {
      throw new Error(`staged fixture is missing ${label}: ${file}`);
    }
  }
  if (fs.statSync(layout.executable).size === 0) throw new Error("staged fixture executable is empty");
  const metadata = JSON.parse(fs.readFileSync(layout.metadata, "utf8"));
  if (metadata.artifact !== artifactName) {
    throw new Error(`staged fixture metadata names artifact ${JSON.stringify(metadata.artifact)}, expected ${JSON.stringify(artifactName)}`);
  }
  if (typeof metadata.versionLabel !== "string" || metadata.versionLabel.length === 0) {
    throw new Error("staged fixture metadata has no versionLabel");
  }
  const packSha256 = sha256File(layout.pack);
  if (metadata.packSha256 !== packSha256) {
    throw new Error(`staged fixture pack digest mismatch: metadata ${metadata.packSha256}, actual ${packSha256}`);
  }
  const entries = readPack(layout.pack);
  return { metadata, packEntryCount: entries.length, packSha256 };
}

/**
 * Atomically replace `targetDir` with `sourceDir` via a hidden sibling staging
 * directory and backup rename. On failure (including an injected failure after
 * the backup rename), the backup is restored and staging is removed. On success
 * the old fixture is removed like the product updater's successful swap.
 */
function applyUpdate({ sourceDir, targetDir, parentDir, artifactName, injectFailure = null }) {
  fs.mkdirSync(parentDir, { recursive: true });
  if (!fs.existsSync(targetDir)) throw new Error(`update target does not exist: ${targetDir}`);
  const nonce = `${Date.now().toString(16)}${process.pid.toString(16)}${Math.random().toString(16).slice(2, 10)}`;
  const staging = path.join(parentDir, `.oxreact-aot-update-${nonce}.tmp`);
  const backup = path.join(parentDir, `.oxreact-aot-update-${nonce}.old`);
  let movedOld = false;
  try {
    copyFixtureTree(sourceDir, staging, artifactName);
    if (injectFailure === "before-swap") throw new Error("injected failure before swap");
    fs.renameSync(targetDir, backup);
    movedOld = true;
    if (injectFailure === "after-backup") throw new Error("injected failure after backup rename");
    fs.renameSync(staging, targetDir);
  } catch (error) {
    if (!fs.existsSync(targetDir) && movedOld && fs.existsSync(backup)) {
      try {
        fs.renameSync(backup, targetDir);
        movedOld = false;
      } catch (restoreError) {
        throw new Error(`${error.message}; rollback of previous fixture also failed: ${restoreError.message}`);
      }
    }
    fs.rmSync(staging, { recursive: true, force: true });
    if (movedOld && fs.existsSync(backup)) fs.rmSync(backup, { recursive: true, force: true });
    throw error;
  }
  fs.rmSync(backup, { recursive: true, force: true });
  return {
    stagingRemoved: !fs.existsSync(staging),
    backupRemoved: !fs.existsSync(backup),
  };
}

function parseSingleJson(stdout) {
  try {
    return JSON.parse(stdout.trim());
  } catch (error) {
    throw new Error(`stdout is not a single JSON object: ${error.message}; first bytes: ${excerpt(stdout.trim(), 400)}`);
  }
}

async function smokeFixture({ targetDir, artifactName, kind, expectedVersion, timeoutMs }) {
  const layout = layoutFor(targetDir, artifactName);
  if (!fs.existsSync(layout.executable)) throw new Error(`installed executable missing: ${layout.executable}`);
  if (!fs.existsSync(layout.pack)) throw new Error(`installed pack missing: ${layout.pack}`);
  if (kind === "compact") {
    const expression = "({version: document.getElementById('version')?.textContent ?? null})";
    const result = await runProcess(
      layout.executable,
      ["--pack", layout.pack, "--headless", "--width", "320", "--height", "240", "--eval", expression],
      { timeoutMs, cwd: repoRoot },
    );
    if (!result.ok) {
      throw new Error(`compact smoke ${result.timedOut ? "timed out" : `exited with ${result.status}`}: ${excerpt(result.stderr, 1024)}`);
    }
    const output = parseSingleJson(result.stdout);
    if (output.engine !== "quickjs-ng") throw new Error(`unexpected engine ${JSON.stringify(output.engine)}`);
    if (output.shutdown !== true) throw new Error("compact smoke reported shutdown false");
    const version = output.results?.[0]?.version;
    if (version !== expectedVersion) {
      throw new Error(`compact smoke observed version ${JSON.stringify(version)}, expected ${JSON.stringify(expectedVersion)}`);
    }
    return {
      detail: `compact ran version ${version} from restored fixture`,
      observed: { kind, version, engine: output.engine, shutdown: output.shutdown, exitCode: result.status },
    };
  }
  const result = await runProcess(layout.executable, ["--version"], { timeoutMs, cwd: repoRoot });
  if (!result.ok) {
    throw new Error(`reference smoke ${result.timedOut ? "timed out" : `exited with ${result.status}`}: ${excerpt(result.stderr, 1024)}`);
  }
  if (result.stdout.trim().length === 0) throw new Error("reference --version printed nothing");
  const metadata = JSON.parse(fs.readFileSync(layout.metadata, "utf8"));
  if (metadata.versionLabel !== expectedVersion) {
    throw new Error(`reference fixture metadata version ${JSON.stringify(metadata.versionLabel)}, expected ${JSON.stringify(expectedVersion)}`);
  }
  return {
    detail: `reference launched (${result.stdout.trim()}) with fixture version ${metadata.versionLabel}`,
    observed: { kind, version: metadata.versionLabel, launchVersion: result.stdout.trim(), exitCode: result.status },
  };
}

async function rehearseArtifact({
  name,
  binaryPath,
  packPrevious,
  packNext,
  previousVersion,
  nextVersion,
  workspaceDir,
  timeoutMs,
}) {
  const cases = [];
  const artifactRoot = path.join(workspaceDir, "artifacts", name);
  const payloadRoot = path.join(artifactRoot, "payloads");
  const installRoot = path.join(artifactRoot, "install");
  const targetDir = process.platform === "darwin"
    ? path.join(installRoot, "OxreactRollbackFixture.app")
    : path.join(installRoot, "current");
  const parentDir = path.dirname(targetDir);

  const record = (id, expectation, outcome) => {
    cases.push({
      id: `${name}:${id}`,
      artifact: name,
      required: true,
      status: "pass",
      passed: true,
      durationMs: outcome.durationMs ?? 0,
      expectation,
      detail: outcome.detail ?? null,
      observed: outcome.observed ?? null,
      command: outcome.command ?? null,
    });
  };
  const recordFailure = (id, expectation, error, extra = {}) => {
    cases.push({
      id: `${name}:${id}`,
      artifact: name,
      required: true,
      status: "fail",
      passed: false,
      durationMs: extra.durationMs ?? 0,
      expectation,
      detail: error.message,
      observed: extra.observed ?? null,
      command: extra.command ?? null,
    });
  };
  const runCase = async (id, expectation, fn) => {
    const start = performance.now();
    try {
      const outcome = await fn();
      record(id, expectation, { ...outcome, durationMs: Math.round(performance.now() - start) });
      return { ok: true, outcome };
    } catch (error) {
      recordFailure(id, expectation, error, { durationMs: Math.round(performance.now() - start) });
      return { ok: false, error };
    }
  };

  const summary = {
    artifact: name,
    kind: name === "compact" ? "compact" : "reference",
    passed: false,
    restoredMatchesPrevious: false,
    initialDigest: null,
    updatedDigest: null,
    restoredDigest: null,
    finalVersionLabel: null,
    noStaleStaging: false,
    requiredCases: REQUIRED_ARTIFACT_CASES.map((id) => `${name}:${id}`),
    cases: [],
  };

  try {
    const binaryDigest = fileDigest(binaryPath);
    const previousDigest = fileDigest(packPrevious);
    const nextDigest = fileDigest(packNext);
    const v1Payload = path.join(payloadRoot, "v1");
    const v2Payload = path.join(payloadRoot, "v2");
    if (!fs.existsSync(v1Payload)) {
      writeLiveFixture(v1Payload, {
        artifactName: name,
        binaryPath,
        packPath: packPrevious,
        versionLabel: previousVersion,
        packSha256: previousDigest.sha256,
      });
      writeLiveFixture(v2Payload, {
        artifactName: name,
        binaryPath,
        packPath: packNext,
        versionLabel: nextVersion,
        packSha256: nextDigest.sha256,
      });
    }
    const baseline = treeDigest(v1Payload);
    summary.initialDigest = baseline.digest;
    const updatedExpected = treeDigest(v2Payload);
    summary.updatedDigest = updatedExpected.digest;

    // Install v1 into the disposable fixture location.
    if (fs.existsSync(targetDir)) fs.rmSync(targetDir, { recursive: true, force: true });
    copyFixtureTree(v1Payload, targetDir, name);
    if (treeDigest(targetDir).digest !== baseline.digest) {
      throw new Error("initial fixture installation is not byte-identical to the prepared v1 payload");
    }
    const snapshotDir = path.join(artifactRoot, "snapshot-v1");

    await runCase("initial-smoke", "installed v1 fixture launches and reports the previous version", async () => {
      const smoke = await smokeFixture({
        targetDir,
        artifactName: name,
        kind: name,
        expectedVersion: previousVersion,
        timeoutMs,
      });
      return { ...smoke, observed: { ...smoke.observed, initialDigest: baseline.digest } };
    });

    await runCase("update-apply", "validate v2, snapshot previous, atomically apply v2 and verify its digest", async () => {
      const validation = validateFixtureDir(v2Payload, name);
      copyFixtureTree(targetDir, snapshotDir, name);
      if (treeDigest(snapshotDir).digest !== baseline.digest) {
        throw new Error("previous fixture snapshot does not match the baseline digest");
      }
      applyUpdate({ sourceDir: v2Payload, targetDir, parentDir, artifactName: name });
      const after = treeDigest(targetDir);
      if (after.digest !== updatedExpected.digest) {
        throw new Error(`updated fixture digest ${after.digest} does not match prepared v2 digest ${updatedExpected.digest}`);
      }
      return {
        detail: `atomic update applied ${validation.packEntryCount} pack entries; digest ${after.digest.slice(0, 16)}…`,
        observed: {
          previousDigest: baseline.digest,
          updatedDigest: after.digest,
          versionLabel: validation.metadata.versionLabel,
          packEntryCount: validation.packEntryCount,
          stagingEntries: listStagingEntries(parentDir),
        },
      };
    });

    await runCase("update-smoke", "updated v2 fixture launches and reports the next version", async () => {
      const smoke = await smokeFixture({
        targetDir,
        artifactName: name,
        kind: name,
        expectedVersion: nextVersion,
        timeoutMs,
      });
      if (treeDigest(targetDir).digest !== updatedExpected.digest) {
        throw new Error("updated fixture changed before smoke completed");
      }
      return smoke;
    });

    await runCase("rollback-restore", "replace v2 with the saved v1 snapshot and verify byte-identical restoration", async () => {
      const saved = treeDigest(snapshotDir);
      if (saved.digest !== baseline.digest) {
        throw new Error("saved previous snapshot no longer matches baseline");
      }
      applyUpdate({ sourceDir: snapshotDir, targetDir, parentDir, artifactName: name });
      const restored = treeDigest(targetDir);
      if (restored.digest !== baseline.digest) {
        throw new Error(`restored fixture digest ${restored.digest} does not match original ${baseline.digest}`);
      }
      summary.restoredDigest = restored.digest;
      summary.restoredMatchesPrevious = true;
      return {
        detail: `restored byte-identical previous fixture (${baseline.digest.slice(0, 16)}…)`,
        observed: {
          previousDigest: baseline.digest,
          restoredDigest: restored.digest,
          stagingEntries: listStagingEntries(parentDir),
        },
      };
    });

    await runCase("rollback-smoke", "restored previous fixture launches and reports the previous version", async () => {
      const smoke = await smokeFixture({
        targetDir,
        artifactName: name,
        kind: name,
        expectedVersion: previousVersion,
        timeoutMs,
      });
      if (treeDigest(targetDir).digest !== baseline.digest) {
        throw new Error("restored fixture changed before smoke completed");
      }
      summary.finalVersionLabel = smoke.observed.version;
      return smoke;
    });

    await runCase("update-failure-keeps-previous", "injected failure after backup rename restores v1 cleanly with no leftovers", async () => {
      const faultPayload = path.join(payloadRoot, "v2-fault");
      fs.rmSync(faultPayload, { recursive: true, force: true });
      copyFixtureTree(v2Payload, faultPayload, name);
      let injected = false;
      try {
        applyUpdate({
          sourceDir: faultPayload,
          targetDir,
          parentDir,
          artifactName: name,
          injectFailure: "after-backup",
        });
      } catch (error) {
        injected = error.message.includes("injected failure after backup rename");
      }
      if (!injected) throw new Error("injected update failure did not propagate");
      if (!fs.existsSync(targetDir)) throw new Error("failed update left no previous fixture installed");
      const after = treeDigest(targetDir);
      if (after.digest !== baseline.digest) {
        throw new Error(`failed update changed previous fixture: ${after.digest} != ${baseline.digest}`);
      }
      const leftovers = listStagingEntries(parentDir);
      if (leftovers.length > 0) throw new Error(`failed update left staging entries: ${leftovers.join(", ")}`);
      const smoke = await smokeFixture({
        targetDir,
        artifactName: name,
        kind: name,
        expectedVersion: previousVersion,
        timeoutMs,
      });
      return {
        detail: "injected swap failure rolled back to byte-identical v1 with no staging leftovers",
        observed: { restoredDigest: after.digest, leftoverStaging: leftovers, smoke: smoke.observed },
      };
    });

    await runCase("corrupt-update-rejected", "corrupt update payload is rejected during preflight without touching v1", async () => {
      const corruptPayload = path.join(payloadRoot, "v2-corrupt");
      fs.rmSync(corruptPayload, { recursive: true, force: true });
      copyFixtureTree(v2Payload, corruptPayload, name);
      const corruptLayout = layoutFor(corruptPayload, name);
      const originalPack = fs.readFileSync(v2Payload ? layoutFor(v2Payload, name).pack : corruptLayout.pack);
      const truncated = originalPack.subarray(0, Math.max(8, Math.floor(originalPack.length / 2)));
      fs.writeFileSync(corruptLayout.pack, truncated);
      let rejected = false;
      let rejection = null;
      try {
        validateFixtureDir(corruptPayload, name);
      } catch (error) {
        rejected = true;
        rejection = error.message;
      }
      if (!rejected) throw new Error("corrupt staged fixture unexpectedly passed validation");
      const after = treeDigest(targetDir);
      if (after.digest !== baseline.digest) {
        throw new Error("corrupt update changed the installed previous fixture");
      }
      const smoke = await smokeFixture({
        targetDir,
        artifactName: name,
        kind: name,
        expectedVersion: previousVersion,
        timeoutMs,
      });
      return {
        detail: `corrupt staged fixture rejected before swap: ${rejection}`,
        observed: { rejection, restoredDigest: after.digest, smoke: smoke.observed },
      };
    });

    await runCase("staging-cleanup", "no hidden update staging or backup directories remain next to the fixture", async () => {
      const leftovers = listStagingEntries(parentDir);
      if (leftovers.length > 0) throw new Error(`leftover staging entries: ${leftovers.join(", ")}`);
      summary.noStaleStaging = true;
      return {
        detail: "no .oxreact-aot-update-* entries remain in fixture parent",
        observed: { parentEntries: fs.readdirSync(parentDir).sort() },
      };
    });

    const passed = summary.requiredCases.every((id) => cases.some((entry) => entry.id === id && entry.status === "pass"));
    summary.passed = passed;
    summary.cases = cases.map((entry) => entry.id);
    summary.binary = binaryDigest;
    summary.previousPack = previousDigest;
    summary.nextPack = nextDigest;
    return { cases, summary };
  } catch (error) {
    if (cases.length === 0) {
      for (const id of REQUIRED_ARTIFACT_CASES) {
        recordFailure(id, "fixture rehearsal setup", error);
      }
    } else {
      for (const id of REQUIRED_ARTIFACT_CASES) {
        if (!cases.some((entry) => entry.id === `${name}:${id}`)) {
          recordFailure(id, "fixture rehearsal step", new Error(`not reached after earlier failure: ${error.message}`));
        }
      }
    }
    summary.passed = false;
    summary.cases = cases.map((entry) => entry.id);
    return { cases, summary, setupError: error.message };
  }
}

async function runTool(command, args, { timeoutMs, cwd }) {
  const result = await runProcess(command, args, { timeoutMs, cwd });
  if (!result.ok) {
    throw new Error(
      `${commandLine(command, args)} ${result.timedOut ? "timed out" : `exited with ${result.status}`}: ${excerpt(result.stderr, 2048) || excerpt(result.stdout, 2048)}`,
    );
  }
  return result;
}

async function rehearseSignedFixture({ cli, fixturePack, target, timeoutMs, generatedAt }) {
  const signingWorkspace = createTempWorkspace(null, "oxreact-aot-release-signing-");
  const app = "org.oxreact.aot.rollback-fixture";
  const version = "1.0.0";
  try {
    const keyPath = path.join(signingWorkspace.dir, "release.key");
    const pubPath = path.join(signingWorkspace.dir, "release.pub");
    const sigPath = path.join(signingWorkspace.dir, "release.sig.json");
    const manifestPath = path.join(signingWorkspace.dir, "latest.json");
    // The fresh mkdtemp directory is private to this run; --force only makes
    // keygen tolerate unrelated .git/package.json markers in system temp roots.
    await runTool(cli, ["update", "keygen", "--out", keyPath, "--pub-out", pubPath, "--force"], {
      timeoutMs,
      cwd: signingWorkspace.dir,
    });
    if (!fs.existsSync(keyPath) || !fs.existsSync(pubPath)) {
      throw new Error("ephemeral keygen did not write both key files");
    }
    const publicKey = fs.readFileSync(pubPath, "utf8").trim();
    if (!/^ml-dsa-65:[A-Za-z0-9+/=]+$/.test(publicKey)) {
      throw new Error("ephemeral public key is not ML-DSA-65 encoded");
    }

    const artifactPath = fixturePack;
    const artifact = fileDigest(artifactPath);
    await runTool(
      cli,
      [
        "update", "sign",
        artifactPath,
        "--app", app,
        "--version", version,
        "--target", target,
        "--key", keyPath,
        "--out", sigPath,
      ],
      { timeoutMs, cwd: signingWorkspace.dir },
    );
    const fragment = readJsonFile(sigPath);
    if (fragment.app !== app) throw new Error(`signed fragment app mismatch: ${JSON.stringify(fragment.app)}`);
    if (fragment.version !== version) throw new Error(`signed fragment version mismatch: ${JSON.stringify(fragment.version)}`);
    if (fragment.target !== target) throw new Error(`signed fragment target mismatch: ${JSON.stringify(fragment.target)}`);
    if (fragment.size !== artifact.size) throw new Error("signed fragment size does not match fixture artifact");
    if (fragment.sha256 !== artifact.sha256) throw new Error("signed fragment digest does not match fixture artifact");
    if (typeof fragment.signature !== "string" || !fragment.signature.startsWith("ml-dsa-65:")) {
      throw new Error("signed fragment lacks an ML-DSA-65 signature");
    }

    await runTool(
      cli,
      [
        "update", "manifest",
        "--version", version,
        "--entry", `https://releases.invalid/oxreact-aot-rollback-fixture.oxpak=${sigPath}`,
        "--out", manifestPath,
      ],
      { timeoutMs, cwd: signingWorkspace.dir },
    );
    const manifest = readJsonFile(manifestPath);
    if (manifest.version !== version) throw new Error(`manifest version mismatch: ${JSON.stringify(manifest.version)}`);
    if (!manifest.platforms || !manifest.platforms[target]) {
      throw new Error(`manifest is missing target ${target}`);
    }
    const platform = manifest.platforms[target];
    if (platform.sha256 !== artifact.sha256 || platform.size !== artifact.size) {
      throw new Error("manifest platform entry does not match the signed fixture artifact");
    }
    if (typeof platform.signature !== "string" || !platform.signature.startsWith("ml-dsa-65:")) {
      throw new Error("manifest platform entry lacks an ML-DSA-65 signature");
    }
    signingWorkspace.cleanup();
    return {
      id: "signing:ephemeral-signed-release",
      artifact: "signing",
      required: true,
      status: "pass",
      passed: true,
      durationMs: 0,
      expectation: "ephemeral ML-DSA-65 key signs a disposable artifact and builds a validated manifest with no production secrets",
      detail: `signed ${artifact.size} byte fixture for ${target}; manifest validated; ephemeral key removed`,
      observed: {
        app,
        version,
        target,
        artifactSha256: artifact.sha256,
        artifactSize: artifact.size,
        signaturePrefix: "ml-dsa-65:",
        manifestTargets: Object.keys(manifest.platforms).sort(),
        ephemeralKeyRemoved: signingWorkspace.removed,
      },
      command: null,
      generatedAt,
    };
  } catch (error) {
    try {
      signingWorkspace.cleanup();
    } catch {
      // Best effort cleanup of the ephemeral key directory.
    }
    return {
      id: "signing:ephemeral-signed-release",
      artifact: "signing",
      required: true,
      status: "fail",
      passed: false,
      durationMs: 0,
      expectation: "ephemeral ML-DSA-65 key signs a disposable artifact and builds a validated manifest with no production secrets",
      detail: error.message,
      observed: { ephemeralKeyRemoved: signingWorkspace.removed },
      command: null,
    };
  }
}

export async function runRollback({
  out,
  compact,
  reference,
  fixtures,
  packPrevious,
  packNext,
  cli,
  timeoutMs = 60_000,
  workDir,
  keepWork = false,
  platform,
  target,
  generatedAt = new Date().toISOString(),
}) {
  if (!compact && !reference) throw new Error("at least one of --compact or --reference is required");
  const hostPlatform = hostPlatformId();
  if (platform && platform !== hostPlatform) {
    throw new Error(`platform label ${platform} does not match host ${hostPlatform}`);
  }

  let previousPackPath = null;
  let nextPackPath = null;
  let previousVersion = "rollback-v1";
  let nextVersion = "rollback-v2";
  if (fixtures) {
    const fixturePath = resolveExistingFile(fixtures, "fixture report");
    const fixtureReport = readJsonFile(fixturePath);
    if (fixtureReport.schema !== SCHEMA.fixtures) {
      throw new Error(`${fixturePath}: expected schema ${SCHEMA.fixtures}`);
    }
    if (!fixtureReport.ok || !fixtureReport.packs?.previous || !fixtureReport.packs?.next) {
      throw new Error(`${fixturePath}: fixture report lacks previous/next packs or is not ok`);
    }
    const base = path.dirname(fixturePath);
    const resolve = (candidate) => (path.isAbsolute(candidate) ? candidate : path.resolve(base, candidate));
    previousPackPath = resolveExistingFile(resolve(fixtureReport.packs.previous.path), "previous fixture pack");
    nextPackPath = resolveExistingFile(resolve(fixtureReport.packs.next.path), "next fixture pack");
    previousVersion = fixtureReport.packs.previous.versionText ?? previousVersion;
    nextVersion = fixtureReport.packs.next.versionText ?? nextVersion;
  } else if (packPrevious && packNext) {
    previousPackPath = resolveExistingFile(packPrevious, "previous fixture pack");
    nextPackPath = resolveExistingFile(packNext, "next fixture pack");
  } else {
    throw new Error("provide --fixtures <fixtures.json> or both --pack-previous and --pack-next");
  }

  const errors = [];
  const cases = [];
  const artifacts = {};
  const inputs = {
    compact: null,
    reference: null,
    cli: null,
    previousPack: fileDigest(previousPackPath),
    nextPack: fileDigest(nextPackPath),
    target: target ?? hostTargetString(),
  };
  const workspace = createTempWorkspace(workDir, "oxreact-aot-rollback-");
  let signedFixture = null;

  try {
    if (compact) {
      const compactPath = resolveBinaryPath(compact);
      inputs.compact = fileDigest(compactPath);
      const rehearsal = await rehearseArtifact({
        name: "compact",
        binaryPath: compactPath,
        packPrevious: previousPackPath,
        packNext: nextPackPath,
        previousVersion,
        nextVersion,
        workspaceDir: workspace.dir,
        timeoutMs,
      });
      cases.push(...rehearsal.cases);
      artifacts.compact = rehearsal.summary;
      if (rehearsal.setupError) errors.push(`compact rehearsal: ${rehearsal.setupError}`);
    }
    if (reference) {
      const referencePath = resolveBinaryPath(reference);
      inputs.reference = fileDigest(referencePath);
      const rehearsal = await rehearseArtifact({
        name: "reference",
        binaryPath: referencePath,
        packPrevious: previousPackPath,
        packNext: nextPackPath,
        previousVersion,
        nextVersion,
        workspaceDir: workspace.dir,
        timeoutMs,
      });
      cases.push(...rehearsal.cases);
      artifacts.reference = rehearsal.summary;
      if (rehearsal.setupError) errors.push(`reference rehearsal: ${rehearsal.setupError}`);
    }

    if (cli) {
      const cliPath = resolveBinaryPath(cli);
      inputs.cli = fileDigest(cliPath);
      signedFixture = await rehearseSignedFixture({
        cli: cliPath,
        fixturePack: previousPackPath,
        target: inputs.target,
        timeoutMs,
        generatedAt,
      });
      cases.push(signedFixture);
      if (signedFixture.status !== "pass") errors.push(`signed fixture rehearsal: ${signedFixture.detail}`);
    } else {
      signedFixture = {
        id: "signing:ephemeral-signed-release",
        artifact: "signing",
        required: true,
        status: "skipped",
        passed: false,
        durationMs: 0,
        expectation: "ephemeral ML-DSA-65 key signs a disposable artifact and builds a validated manifest",
        detail: "no --cli supplied; signing rehearsal not executed",
        observed: null,
        command: null,
      };
      cases.push(signedFixture);
      errors.push("signed fixture rehearsal skipped because --cli was not supplied");
    }

    const summary = {
      total: cases.length,
      passed: cases.filter((entry) => entry.status === "pass").length,
      failed: cases.filter((entry) => entry.status === "fail").length,
      skipped: cases.filter((entry) => entry.status === "skipped").length,
    };
    const ok = summary.failed === 0 && errors.length === 0;
    const complete = ok && cases.every((entry) => !entry.required || entry.status === "pass");
    const report = {
      schema: SCHEMA.rollback,
      ok,
      complete,
      generatedAt,
      platform: platform ?? hostPlatform,
      host: { platform: process.platform, arch: process.arch, node: process.version },
      inputs,
      artifacts,
      signedFixture,
      cases,
      summary,
      cleanup: { workDirRemoved: false },
      errors,
    };
    if (!keepWork) {
      try {
        report.cleanup.workDirRemoved = workspace.cleanup();
      } catch (error) {
        errors.push(`workspace cleanup failed: ${error.message}`);
        report.ok = false;
        report.complete = false;
      }
    }
    if (out) writeJsonAtomic(assertOutputFile(out), report);
    return report;
  } finally {
    if (!keepWork && !workspace.removed) {
      try {
        workspace.cleanup();
      } catch {
        // The report records cleanup failures when writing above.
      }
    }
  }
}

async function main(argv) {
  let args;
  try {
    args = parseArgs(argv, CLI_SPEC);
  } catch (error) {
    console.error(`release-rollback: ${error.message}\n${usageLine("release-rollback.mjs", "--out <rollback.json> [--fixtures <fixtures.json>] [--compact <bin>] [--reference <oxreact-runtime>] [--cli <oxreact>] [--timeout <seconds>] [--work-dir <dir>] [--keep-work] [--target <updater-target>]")}`);
    return 2;
  }
  try {
    const report = await runRollback({
      out: args.out,
      compact: args.compact,
      reference: args.reference,
      fixtures: args.fixtures,
      packPrevious: args["pack-previous"],
      packNext: args["pack-next"],
      cli: args.cli,
      timeoutMs: (args.timeout ?? 60) * 1000,
      workDir: args["work-dir"],
      keepWork: args["keep-work"],
      platform: args.platform,
      target: args.target,
    });
    if (!report.ok) {
      console.error(`release-rollback: failed (${report.summary.failed} failed, ${report.summary.passed} passed, ${report.summary.skipped} skipped)`);
      for (const entry of report.cases.filter((item) => item.status !== "pass")) {
        console.error(`  - ${entry.id}: ${entry.detail ?? entry.status}`);
      }
      return 1;
    }
    console.log(`release-rollback: ${report.complete ? "complete" : "incomplete"} (${report.summary.passed} passed) -> ${assertOutputFile(args.out)} (${sha256File(assertOutputFile(args.out))})`);
    if (!report.complete) return 1;
    return 0;
  } catch (error) {
    console.error(`release-rollback: ${error.message}`);
    return 1;
  }
}

const isMain = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  process.exitCode = await main(process.argv.slice(2));
}
