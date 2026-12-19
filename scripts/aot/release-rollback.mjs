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
  REQUIRED_SIGNING_CASES,
  SCHEMA,
  assertOutputFile,
  canonicalUpdatePayload,
  commandLine,
  copyTree,
  createTempWorkspace,
  excerpt,
  executableSuffix,
  fileDigest,
  hostPlatformId,
  hostTargetString,
  parseArgs,
  parseMlDsa65PublicKey,
  readJsonFile,
  readPack,
  repoRoot,
  resolveBinaryPath,
  resolveExistingFile,
  runProcess,
  sha256File,
  sha256Text,
  usageLine,
  verifyMlDsa65Payload,
  verifySignedFragment,
  verifySignedManifest,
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

function expectRejected(label, fn) {
  let rejected = false;
  let reason = null;
  try {
    fn();
  } catch (error) {
    rejected = true;
    reason = error.message;
  }
  if (!rejected) throw new Error(`${label} unexpectedly passed verification`);
  return reason;
}

async function rehearseSignedFixture({
  cli,
  runtimes,
  previousPack,
  nextPack,
  previousVersion,
  nextVersion,
  target,
  timeoutMs,
  generatedAt,
}) {
  const signingWorkspace = createTempWorkspace(null, "oxreact-aot-release-signing-");
  const app = "org.oxreact.aot.rollback-fixture";
  const signedVersions = { v1: "1.0.0", v2: "1.1.0" };
  const cases = [];
  const observed = {
    app,
    target,
    versions: { ...signedVersions },
    ephemeralKeyRemoved: false,
    signatureVerified: false,
    tamperChecks: {},
    signedInstall: null,
  };
  const recordCase = (id, expectation, outcome) => {
    cases.push({
      id,
      artifact: "signing",
      required: true,
      status: outcome.pass ? "pass" : "fail",
      passed: outcome.pass === true,
      durationMs: outcome.durationMs ?? 0,
      expectation,
      detail: outcome.detail ?? null,
      observed: outcome.observed ?? null,
      command: null,
      generatedAt,
    });
  };
  const runCase = async (id, expectation, fn) => {
    const start = performance.now();
    try {
      const outcome = await fn();
      recordCase(id, expectation, { ...outcome, pass: true, durationMs: Math.round(performance.now() - start) });
      return { ok: true, outcome };
    } catch (error) {
      recordCase(id, expectation, { pass: false, detail: error.message, durationMs: Math.round(performance.now() - start) });
      return { ok: false, error };
    }
  };

  let fatalError = null;
  try {
    const keyPath = path.join(signingWorkspace.dir, "release.key");
    const pubPath = path.join(signingWorkspace.dir, "release.pub");
    const otherKeyPath = path.join(signingWorkspace.dir, "other.key");
    const otherPubPath = path.join(signingWorkspace.dir, "other.pub");
    const artifactPaths = {
      v1: path.join(signingWorkspace.dir, "update-v1.oxpak"),
      v2: path.join(signingWorkspace.dir, "update-v2.oxpak"),
    };
    const sigPaths = {
      v1: path.join(signingWorkspace.dir, "v1.sig.json"),
      v2: path.join(signingWorkspace.dir, "v2.sig.json"),
    };
    const manifestPaths = {
      v1: path.join(signingWorkspace.dir, "latest-v1.json"),
      v2: path.join(signingWorkspace.dir, "latest-v2.json"),
    };
    const manifestUrls = {
      v1: `https://releases.invalid/oxreact-aot-rollback-fixture-${signedVersions.v1}.oxpak`,
      v2: `https://releases.invalid/oxreact-aot-rollback-fixture-${signedVersions.v2}.oxpak`,
    };
    const state = {};

    await runCase(
      "signing:ephemeral-signed-release",
      "ephemeral ML-DSA-65 key signs disposable update artifacts, builds validated manifests, and signatures verify independently",
      async () => {
        copyFileFast(previousPack, artifactPaths.v1);
        copyFileFast(nextPack, artifactPaths.v2);
        // The fresh mkdtemp directory is private to this run; --force only makes
        // keygen tolerate unrelated .git/package.json markers in system temp roots.
        await runTool(cli, ["update", "keygen", "--out", keyPath, "--pub-out", pubPath, "--force"], {
          timeoutMs,
          cwd: signingWorkspace.dir,
        });
        await runTool(cli, ["update", "keygen", "--out", otherKeyPath, "--pub-out", otherPubPath, "--force"], {
          timeoutMs,
          cwd: signingWorkspace.dir,
        });
        if (!fs.existsSync(keyPath) || !fs.existsSync(pubPath)) {
          throw new Error("ephemeral keygen did not write both key files");
        }
        if (process.platform !== "win32") {
          const mode = fs.statSync(keyPath).mode & 0o777;
          if ((mode & 0o077) !== 0) throw new Error(`ephemeral private key is readable by others (mode ${mode.toString(8)})`);
        }
        const publicKey = parseMlDsa65PublicKey(fs.readFileSync(pubPath, "utf8"));
        const otherPublicKey = parseMlDsa65PublicKey(fs.readFileSync(otherPubPath, "utf8"));
        if (publicKey.encoded === otherPublicKey.encoded) throw new Error("two ephemeral keys are identical");
        state.publicKey = publicKey;
        state.otherPublicKey = otherPublicKey;
        state.keyPath = keyPath;

        const artifacts = {};
        const fragments = {};
        const manifests = {};
        for (const key of ["v1", "v2"]) {
          const sourcePack = key === "v1" ? previousPack : nextPack;
          const artifact = fileDigest(artifactPaths[key]);
          if (artifact.sha256 !== fileDigest(sourcePack).sha256) {
            throw new Error(`copied signed artifact ${key} does not match fixture pack`);
          }
          await runTool(
            cli,
            [
              "update", "sign",
              artifactPaths[key],
              "--app", app,
              "--version", signedVersions[key],
              "--target", target,
              "--key", keyPath,
              "--out", sigPaths[key],
            ],
            { timeoutMs, cwd: signingWorkspace.dir },
          );
          const fragment = readJsonFile(sigPaths[key]);
          verifySignedFragment({
            publicKey: publicKey.encoded,
            fragment,
            artifactFile: artifactPaths[key],
            app,
            version: signedVersions[key],
            target,
          });
          if (!fragment.signature.startsWith("ml-dsa-65:")) {
            throw new Error("signed fragment lacks an ML-DSA-65 signature prefix");
          }
          const payload = canonicalUpdatePayload({
            app,
            target,
            version: signedVersions[key],
            size: artifact.size,
            sha256: artifact.sha256,
          });
          if (!verifyMlDsa65Payload({ publicKey: publicKey.encoded, payload, signature: fragment.signature })) {
            throw new Error(`independent ML-DSA-65 verification failed for ${key}`);
          }
          await runTool(
            cli,
            [
              "update", "manifest",
              "--version", signedVersions[key],
              "--entry", `${manifestUrls[key]}=${sigPaths[key]}`,
              "--out", manifestPaths[key],
            ],
            { timeoutMs, cwd: signingWorkspace.dir },
          );
          const manifest = readJsonFile(manifestPaths[key]);
          verifySignedManifest({
            publicKey: publicKey.encoded,
            manifest,
            artifactFile: artifactPaths[key],
            app,
            version: signedVersions[key],
            target,
            expectedUrl: manifestUrls[key],
          });
          artifacts[key] = artifact;
          fragments[key] = fragment;
          manifests[key] = manifest;
        }
        state.artifacts = artifacts;
        state.fragments = fragments;
        state.manifests = manifests;
        observed.signatureVerified = true;
        observed.artifactSha256 = artifacts.v1.sha256;
        observed.artifactSize = artifacts.v1.size;
        observed.artifactV2Sha256 = artifacts.v2.sha256;
        observed.manifestTargets = Object.keys(manifests.v2.platforms).sort();
        return {
          detail: `signed ${artifacts.v1.size} B v1 and ${artifacts.v2.size} B v2 fixture artifacts for ${target}; independent ML-DSA-65 verification and manifests passed`,
          observed: {
            app,
            versions: { ...signedVersions },
            artifactV1: artifacts.v1,
            artifactV2: artifacts.v2,
            manifestTargets: observed.manifestTargets,
            signaturePrefix: "ml-dsa-65:",
          },
        };
      },
    );

    await runCase(
      "signing:tamper-artifact-rejected",
      "a modified signed artifact is rejected by digest and ML-DSA-65 verification",
      async () => {
        if (!state.manifests) throw new Error("prerequisite signing setup failed");
        const tampered = path.join(signingWorkspace.dir, "tampered-update-v2.oxpak");
        const bytes = fs.readFileSync(artifactPaths.v2);
        bytes[Math.floor(bytes.length / 2)] ^= 0x01;
        fs.writeFileSync(tampered, bytes);
        const reason = expectRejected("tampered artifact", () =>
          verifySignedManifest({
            publicKey: state.publicKey.encoded,
            manifest: state.manifests.v2,
            artifactFile: tampered,
            app,
            version: signedVersions.v2,
            target,
          }),
        );
        observed.tamperChecks.artifact = true;
        return { detail: `tampered artifact rejected: ${reason}`, observed: { rejection: reason } };
      },
    );

    await runCase(
      "signing:tamper-manifest-rejected",
      "a manifest with modified digest or size is rejected before installation",
      async () => {
        if (!state.manifests) throw new Error("prerequisite signing setup failed");
        const tampered = JSON.parse(JSON.stringify(state.manifests.v2));
        tampered.platforms[target].sha256 = "0".repeat(64);
        const reason = expectRejected("tampered manifest digest", () =>
          verifySignedManifest({
            publicKey: state.publicKey.encoded,
            manifest: tampered,
            artifactFile: artifactPaths.v2,
            app,
            version: signedVersions.v2,
            target,
          }),
        );
        const tamperedSize = JSON.parse(JSON.stringify(state.manifests.v2));
        tamperedSize.platforms[target].size += 1;
        expectRejected("tampered manifest size", () =>
          verifySignedManifest({
            publicKey: state.publicKey.encoded,
            manifest: tamperedSize,
            artifactFile: artifactPaths.v2,
            app,
            version: signedVersions.v2,
            target,
          }),
        );
        observed.tamperChecks.manifest = true;
        return { detail: `tampered manifest rejected: ${reason}`, observed: { rejection: reason } };
      },
    );

    await runCase(
      "signing:tamper-signature-rejected",
      "a manifest with a modified ML-DSA-65 signature is rejected",
      async () => {
        if (!state.manifests) throw new Error("prerequisite signing setup failed");
        const tampered = JSON.parse(JSON.stringify(state.manifests.v2));
        const encoded = tampered.platforms[target].signature.slice("ml-dsa-65:".length);
        const raw = Buffer.from(encoded, "base64");
        raw[Math.floor(raw.length / 2)] ^= 0x01;
        tampered.platforms[target].signature = `ml-dsa-65:${raw.toString("base64")}`;
        const reason = expectRejected("tampered signature", () =>
          verifySignedManifest({
            publicKey: state.publicKey.encoded,
            manifest: tampered,
            artifactFile: artifactPaths.v2,
            app,
            version: signedVersions.v2,
            target,
          }),
        );
        observed.tamperChecks.signature = true;
        return { detail: `tampered signature rejected: ${reason}`, observed: { rejection: reason } };
      },
    );

    await runCase(
      "signing:wrong-key-rejected",
      "the same signed manifest is rejected under a different ephemeral public key",
      async () => {
        if (!state.manifests) throw new Error("prerequisite signing setup failed");
        const reason = expectRejected("wrong public key", () =>
          verifySignedManifest({
            publicKey: state.otherPublicKey.encoded,
            manifest: state.manifests.v2,
            artifactFile: artifactPaths.v2,
            app,
            version: signedVersions.v2,
            target,
          }),
        );
        observed.tamperChecks.wrongKey = true;
        return { detail: `wrong key rejected: ${reason}`, observed: { rejection: reason } };
      },
    );

    await runCase(
      "signing:wrong-app-rejected",
      "the signed artifact is rejected for a different application identifier",
      async () => {
        if (!state.manifests) throw new Error("prerequisite signing setup failed");
        const reason = expectRejected("wrong app", () =>
          verifySignedManifest({
            publicKey: state.publicKey.encoded,
            manifest: state.manifests.v2,
            artifactFile: artifactPaths.v2,
            app: "org.oxreact.evil",
            version: signedVersions.v2,
            target,
          }),
        );
        observed.tamperChecks.wrongApp = true;
        return { detail: `wrong app rejected: ${reason}`, observed: { rejection: reason } };
      },
    );

    await runCase(
      "signing:wrong-version-rejected",
      "the signed artifact is rejected for a substituted release version",
      async () => {
        if (!state.manifests) throw new Error("prerequisite signing setup failed");
        const reason = expectRejected("wrong version", () =>
          verifySignedManifest({
            publicKey: state.publicKey.encoded,
            manifest: state.manifests.v2,
            artifactFile: artifactPaths.v2,
            app,
            version: signedVersions.v1,
            target,
          }),
        );
        observed.tamperChecks.wrongVersion = true;
        return { detail: `wrong version rejected: ${reason}`, observed: { rejection: reason } };
      },
    );

    await runCase(
      "signing:wrong-target-rejected",
      "the signed artifact is rejected for a different updater target or cross-target substitution",
      async () => {
        if (!state.manifests) throw new Error("prerequisite signing setup failed");
        const otherTarget = target === "darwin-aarch64" ? "linux-x86_64" : "darwin-aarch64";
        const missingReason = expectRejected("wrong target", () =>
          verifySignedManifest({
            publicKey: state.publicKey.encoded,
            manifest: state.manifests.v2,
            artifactFile: artifactPaths.v2,
            app,
            version: signedVersions.v2,
            target: otherTarget,
          }),
        );
        const crossTarget = JSON.parse(JSON.stringify(state.manifests.v2));
        crossTarget.platforms[otherTarget] = { ...crossTarget.platforms[target] };
        const signatureReason = expectRejected("cross-target substitution", () =>
          verifySignedManifest({
            publicKey: state.publicKey.encoded,
            manifest: crossTarget,
            artifactFile: artifactPaths.v2,
            app,
            version: signedVersions.v2,
            target: otherTarget,
          }),
        );
        observed.tamperChecks.wrongTarget = true;
        return {
          detail: `wrong target rejected: ${missingReason}; cross-target substitution rejected: ${signatureReason}`,
          observed: { missingReason, signatureReason },
        };
      },
    );

    await runCase(
      "signing:signed-install-update-rollback",
      "verified signed v1 installs, tampered v2 is rejected without changing v1, verified v2 updates, and verified rollback restores v1",
      async () => {
        if (!state.manifests) throw new Error("prerequisite signing setup failed");
        const runtime = runtimes.find((item) => item.name === "compact") ?? runtimes[0];
        if (!runtime) throw new Error("no runtime available for signed install rehearsal");
        const installRoot = path.join(signingWorkspace.dir, "signed-install");
        const targetDir = process.platform === "darwin"
          ? path.join(installRoot, "OxreactSignedFixture.app")
          : path.join(installRoot, "current");
        const parentDir = path.dirname(targetDir);
        fs.mkdirSync(parentDir, { recursive: true });

        // Install v1 only after independent signature/manifest verification.
        verifySignedManifest({
          publicKey: state.publicKey.encoded,
          manifest: state.manifests.v1,
          artifactFile: previousPack,
          app,
          version: signedVersions.v1,
          target,
        });
        writeLiveFixture(targetDir, {
          artifactName: runtime.name,
          binaryPath: runtime.binaryPath,
          packPath: previousPack,
          versionLabel: previousVersion,
          packSha256: fileDigest(previousPack).sha256,
        });
        const baseline = treeDigest(targetDir);
        const snapshotDir = path.join(installRoot, "snapshot-v1");
        copyFixtureTree(targetDir, snapshotDir, runtime.name);
        const installSmoke = await smokeFixture({
          targetDir,
          artifactName: runtime.name,
          kind: runtime.name,
          expectedVersion: previousVersion,
          timeoutMs,
        });

        // A tampered update artifact must fail verification before any swap.
        const tampered = path.join(signingWorkspace.dir, "tampered-install-v2.oxpak");
        const bytes = fs.readFileSync(nextPack);
        bytes[Math.floor(bytes.length / 2)] ^= 0x01;
        fs.writeFileSync(tampered, bytes);
        let tamperReason = null;
        let tamperedUpdateRejected = false;
        try {
          verifySignedManifest({
            publicKey: state.publicKey.encoded,
            manifest: state.manifests.v2,
            artifactFile: tampered,
            app,
            version: signedVersions.v2,
            target,
          });
        } catch (error) {
          tamperedUpdateRejected = true;
          tamperReason = error.message;
        }
        if (!tamperedUpdateRejected) throw new Error("tampered update artifact was not rejected before install");
        if (treeDigest(targetDir).digest !== baseline.digest) {
          throw new Error("rejected tampered update changed the installed v1 fixture");
        }
        if (listStagingEntries(parentDir).length > 0) throw new Error("rejected update left staging entries");

        // Verified v2 update and launch.
        verifySignedManifest({
          publicKey: state.publicKey.encoded,
          manifest: state.manifests.v2,
          artifactFile: nextPack,
          app,
          version: signedVersions.v2,
          target,
        });
        const v2Payload = path.join(installRoot, "payload-v2");
        writeLiveFixture(v2Payload, {
          artifactName: runtime.name,
          binaryPath: runtime.binaryPath,
          packPath: nextPack,
          versionLabel: nextVersion,
          packSha256: fileDigest(nextPack).sha256,
        });
        const expectedUpdated = treeDigest(v2Payload).digest;
        applyUpdate({ sourceDir: v2Payload, targetDir, parentDir, artifactName: runtime.name });
        if (treeDigest(targetDir).digest !== expectedUpdated) {
          throw new Error("signed update did not install verified v2 bytes");
        }
        const updateSmoke = await smokeFixture({
          targetDir,
          artifactName: runtime.name,
          kind: runtime.name,
          expectedVersion: nextVersion,
          timeoutMs,
        });

        // Roll back to the byte-identical verified v1 snapshot.
        applyUpdate({ sourceDir: snapshotDir, targetDir, parentDir, artifactName: runtime.name });
        const restored = treeDigest(targetDir);
        if (restored.digest !== baseline.digest) {
          throw new Error(`signed rollback digest mismatch: ${restored.digest} != ${baseline.digest}`);
        }
        const rollbackSmoke = await smokeFixture({
          targetDir,
          artifactName: runtime.name,
          kind: runtime.name,
          expectedVersion: previousVersion,
          timeoutMs,
        });
        const leftoverStaging = listStagingEntries(parentDir);
        if (leftoverStaging.length > 0) throw new Error(`signed install left staging entries: ${leftoverStaging.join(", ")}`);
        observed.signedInstall = {
          runtime: runtime.name,
          initialDigest: baseline.digest,
          updatedDigest: expectedUpdated,
          restoredDigest: restored.digest,
          restoredMatchesInitial: true,
          tamperRejectedBeforeInstall: true,
          noStaleStaging: true,
          versions: { ...signedVersions },
          tamperReason,
        };
        return {
          detail: `signed v1 installed, tampered v2 rejected, signed v2 updated, signed rollback restored byte-identical v1 on ${runtime.name}`,
          observed: {
            runtime: runtime.name,
            initialDigest: baseline.digest,
            updatedDigest: expectedUpdated,
            restoredDigest: restored.digest,
            tamperReason,
            installSmoke: installSmoke.observed,
            updateSmoke: updateSmoke.observed,
            rollbackSmoke: rollbackSmoke.observed,
          },
        };
      },
    );
  } catch (error) {
    fatalError = error;
  }

  let cleanupError = null;
  let keyRemoved = false;
  try {
    keyRemoved = signingWorkspace.cleanup();
  } catch (error) {
    cleanupError = error.message;
  }
  observed.ephemeralKeyRemoved = keyRemoved;
  recordCase(
    "signing:ephemeral-key-removed",
    "disposable ephemeral signing workspace and private key are removed after the rehearsal",
    keyRemoved
      ? { pass: true, detail: "ephemeral signing workspace removed; no private key retained", observed: { removed: true } }
      : { pass: false, detail: cleanupError ?? "ephemeral signing workspace still exists", observed: { removed: false } },
  );
  for (const id of REQUIRED_SIGNING_CASES) {
    if (!cases.some((entry) => entry.id === id)) {
      recordCase(id, "required signing rehearsal case", {
        pass: false,
        detail: fatalError ? `not reached after setup failure: ${fatalError.message}` : "not executed",
      });
    }
  }
  const signingCases = cases.filter((entry) => REQUIRED_SIGNING_CASES.includes(entry.id));
  const passed = signingCases.length > 0 && signingCases.every((entry) => entry.status === "pass") && !fatalError && keyRemoved;
  const signedFixture = {
    id: "signing:ephemeral-signed-release",
    artifact: "signing",
    required: true,
    status: passed ? "pass" : "fail",
    passed,
    durationMs: signingCases.reduce((sum, entry) => sum + (entry.durationMs ?? 0), 0),
    expectation: "ephemeral ML-DSA-65 key signs, installs, updates and rolls back disposable fixtures with tamper rejection and no production secrets",
    detail: passed
      ? `signed fixture artifacts for ${target}; independent ML-DSA-65 verification, tamper rejection and signed install/update/rollback passed; ephemeral key removed`
      : (fatalError?.message ?? signingCases.find((entry) => entry.status !== "pass")?.detail ?? "signing rehearsal failed"),
    observed,
    command: null,
    generatedAt,
  };
  return { cases, signedFixture };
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
  const signedRuntimes = [];

  try {
    if (compact) {
      const compactPath = resolveBinaryPath(compact);
      inputs.compact = fileDigest(compactPath);
      signedRuntimes.push({ name: "compact", binaryPath: compactPath });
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
      signedRuntimes.push({ name: "reference", binaryPath: referencePath });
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
      const signingRehearsal = await rehearseSignedFixture({
        cli: cliPath,
        runtimes: signedRuntimes,
        previousPack: previousPackPath,
        nextPack: nextPackPath,
        previousVersion,
        nextVersion,
        target: inputs.target,
        timeoutMs,
        generatedAt,
      });
      signedFixture = signingRehearsal.signedFixture;
      cases.push(...signingRehearsal.cases);
      if (signedFixture.status !== "pass") errors.push(`signed fixture rehearsal: ${signedFixture.detail}`);
    } else {
      signedFixture = {
        id: "signing:ephemeral-signed-release",
        artifact: "signing",
        required: true,
        status: "skipped",
        passed: false,
        durationMs: 0,
        expectation: "ephemeral ML-DSA-65 key signs, installs, updates and rolls back disposable fixtures with tamper rejection",
        detail: "no --cli supplied; signing rehearsal not executed",
        observed: null,
        command: null,
      };
      for (const id of REQUIRED_SIGNING_CASES) {
        cases.push({
          ...signedFixture,
          id,
          status: "skipped",
          passed: false,
          detail: "no --cli supplied; signing rehearsal not executed",
        });
      }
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
