// SPDX-License-Identifier: MIT
// Helpers for exercising desktop-size evidence provenance across lockfile
// drift. No helper ever bypasses validation: the default validator must use
// the current checkout, and historical reports are reproducible only with an
// explicitly materialized exact historical lockfile directory.

import { spawnSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import zlib from "node:zlib";

import {
  PLATFORMS,
  REQUIRED_LOCKFILES,
} from "../../../scripts/aot/desktop-size.mjs";

export const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
export const realEvidenceDir = path.join(repoRoot, "target/aot/gates");
export const finalCiEvidenceDir = path.join(repoRoot, "target/aot/gates/final-ci");
const snapshotPath = path.join(repoRoot, "tests/aot/ledger/fixtures/historical-locks.json");

const sha256 = (bytes) => crypto.createHash("sha256").update(bytes).digest("hex");

export function hasDesktopEvidence(evidenceDir, platforms = PLATFORMS) {
  if (!evidenceDir || !fs.existsSync(evidenceDir)) return false;
  return platforms.every((platformId) => {
    const dir = path.join(evidenceDir, platformId);
    return ["evidence.json", "apps/fixtures.json", "installation.json"]
      .every((relative) => fs.existsSync(path.join(dir, relative)));
  });
}

export function readEvidence(evidenceDir, platformId = "linux-x64") {
  return JSON.parse(fs.readFileSync(path.join(evidenceDir, platformId, "evidence.json"), "utf8"));
}

export function evidenceRevision(evidenceDir, platformId = "linux-x64") {
  const revision = readEvidence(evidenceDir, platformId).source?.gitRevision;
  if (typeof revision !== "string" || !/^[0-9a-f]{40}$/.test(revision)) {
    throw new Error(`evidence ${evidenceDir} has no valid git revision`);
  }
  return revision;
}

export function evidenceCoversRequiredLockfiles(evidenceDir, platforms = PLATFORMS) {
  return platforms.every((platformId) => {
    const lockfiles = readEvidence(evidenceDir, platformId).source?.lockfiles;
    return REQUIRED_LOCKFILES.every((name) => lockfiles && Object.prototype.hasOwnProperty.call(lockfiles, name));
  });
}

export function currentCheckoutLockDrift(evidenceDir, platforms = PLATFORMS) {
  const drifted = [];
  const details = {};
  for (const name of REQUIRED_LOCKFILES) {
    const currentPath = path.join(repoRoot, name);
    let local = null;
    try {
      local = fs.readFileSync(currentPath);
    } catch {
      local = null;
    }
    const lf = local && local.includes(Buffer.from("\r\n"))
      ? Buffer.from(local.toString("utf8").replaceAll("\r\n", "\n"))
      : local;
    const crlf = lf ? Buffer.from(lf.toString("utf8").replaceAll("\n", "\r\n")) : null;
    const matches = [];
    let allMatch = local !== null;
    for (const platformId of platforms) {
      const raw = readEvidence(evidenceDir, platformId).source?.lockfiles?.[name];
      const matched = Boolean(lf && crlf && raw?.present === true &&
        ((raw.sha256 === sha256(lf) && raw.size === lf.length) ||
          (raw.sha256 === sha256(crlf) && raw.size === crlf.length)));
      matches.push({ platformId, matched });
      if (!matched) allMatch = false;
    }
    details[name] = { current: local === null ? null : { size: local.length, sha256: sha256(local) }, platforms: matches };
    if (!allMatch) drifted.push(name);
  }
  return { matches: drifted.length === 0, driftedLockfiles: drifted, details };
}

function loadHistoricalSnapshot() {
  if (!fs.existsSync(snapshotPath)) return null;
  const snapshot = JSON.parse(fs.readFileSync(snapshotPath, "utf8"));
  if (!snapshot || snapshot.schema !== 1 || !snapshot.files || typeof snapshot.files !== "object") return null;
  return snapshot;
}

function snapshotBytes(snapshot, revision, name) {
  if (!snapshot || !Array.isArray(snapshot.revisions) || !snapshot.revisions.includes(revision)) return null;
  const entry = snapshot.files[name];
  if (!entry || typeof entry.gzipBase64 !== "string") return null;
  let bytes;
  try {
    bytes = zlib.gunzipSync(Buffer.from(entry.gzipBase64, "base64"));
  } catch {
    return null;
  }
  if (bytes.length !== entry.size || sha256(bytes) !== entry.sha256) return null;
  return bytes;
}

function gitShowLockfile(revision, name) {
  let result;
  try {
    result = spawnSync("git", ["-C", repoRoot, "show", `${revision}:${name}`], {
      encoding: null,
      timeout: 10_000,
      maxBuffer: 16 * 1024 * 1024,
    });
  } catch {
    return null;
  }
  if (result.error || result.status !== 0 || !Buffer.isBuffer(result.stdout)) return null;
  return result.stdout;
}

/**
 * Writes exact historical lockfiles into a fresh directory for explicit
 * `repoRoot` reproduction. Without git it uses the checked-in compressed
 * snapshot of the historical revisions; if a future required lockfile is not
 * available for the revision it returns null (the test skips only the
 * historical reproduction, never the default-validation drift check).
 */
export function materializeHistoricalLockRepo(t, revision, options = {}) {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-historical-locks-"));
  const cleanup = () => fs.rmSync(dir, { recursive: true, force: true });
  if (typeof t?.after === "function") t.after(cleanup);
  const snapshot = loadHistoricalSnapshot();
  const used = {};
  for (const name of options.files ?? REQUIRED_LOCKFILES) {
    let bytes = snapshotBytes(snapshot, revision, name);
    let source = "snapshot";
    if (!bytes && options.useGit !== false) {
      bytes = gitShowLockfile(revision, name);
      source = "git";
    }
    if (!bytes) {
      cleanup();
      return null;
    }
    fs.writeFileSync(path.join(dir, name), bytes);
    used[name] = { source, size: bytes.length, sha256: sha256(bytes) };
  }
  return { repoRoot: dir, lockfiles: used, cleanup };
}

/**
 * Returns the exact historical lock repo when the downloaded evidence predates
 * any later-required lockfile set and exact locks are available without
 * bypassing validation.
 */
export function matchingHistoricalLocks(t, evidenceDir, platforms = PLATFORMS) {
  if (!evidenceCoversRequiredLockfiles(evidenceDir, platforms)) {
    return { available: false, reason: "historical evidence predates the current required lockfile set" };
  }
  const revision = evidenceRevision(evidenceDir);
  const materialized = materializeHistoricalLockRepo(t, revision);
  if (!materialized) {
    return { available: false, reason: "exact historical lockfiles are unavailable in this environment" };
  }
  return { available: true, revision, ...materialized };
}
