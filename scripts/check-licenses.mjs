#!/usr/bin/env node
// SPDX-License-Identifier: MIT
// Verifies that every installed npm package in the workspace uses a licence
// permitted by AGENTS.md ("Licences"). Scans node_modules/ excluding vendor/.

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const ALLOWED_LICENSES = new Set([
  "MIT",
  "Apache-2.0",
  "BSD-2-Clause",
  "BSD-3-Clause",
  "ISC",
  "Zlib",
  "Unicode-3.0",
  "CC0-1.0",
  "0BSD",
  "BSL-1.0",
  "MPL-2.0",
  // Data packages such as caniuse-lite, which Babel's browserslist reads.
  "CC-BY-4.0",
]);

// Packages allowed under a licence the list above lacks, because only test
// apps under apps/ install them and no build output contains them. Each
// names the one licence it is allowed under and why. The check fails if a
// workspace outside apps/ comes to depend on one.
export const APP_ONLY_EXCEPTIONS = new Map([
  [
    "isbot",
    {
      license: "Unlicense",
      reason:
        "@tanstack/react-router depends on it for its server renderer only; apps/lib-tanstack-router " +
        "renders on the client, so its build never imports it.",
    },
  ],
]);

// Parse simple SPDX expressions supporting OR, AND, WITH, parentheses.
// Returns true iff the licence expression can be satisfied using only ALLOWED_LICENSES.
export function isSpdxAllowed(raw) {
  if (!raw || typeof raw !== "string") return false;
  const trimmed = raw.trim();
  if (!trimmed) return false;

  // Tokenize parentheses, AND, OR, WITH, and identifiers.
  const tokens = trimmed.match(/\(|\)|\bAND\b|\bOR\b|\bWITH\b|[A-Za-z0-9.+_-]+/g);
  if (!tokens || tokens.length === 0) return false;
  let pos = 0;

  function parseOr() {
    let val = parseAnd();
    while (tokens[pos] === "OR") {
      pos++;
      const rhs = parseAnd();
      val = val || rhs;
    }
    return val;
  }

  function parseAnd() {
    let val = parseAtom();
    while (tokens[pos] === "AND") {
      pos++;
      const rhs = parseAtom();
      val = val && rhs;
    }
    return val;
  }

  function parseAtom() {
    if (tokens[pos] === "(") {
      pos++;
      const val = parseOr();
      if (tokens[pos] !== ")") return false;
      pos++;
      return val;
    }
    const id = tokens[pos++];
    if (!id) return false;
    // Strip optional "WITH <exception>" (e.g., Apache-2.0 WITH LLVM-exception)
    if (tokens[pos] === "WITH") {
      pos += 2;
    }
    return ALLOWED_LICENSES.has(id);
  }

  const ok = parseOr();
  return ok && pos === tokens.length;
}

function normalizeLicenseField(pkg) {
  if (typeof pkg.license === "string") return pkg.license;
  if (pkg.license && typeof pkg.license.type === "string") return pkg.license.type;
  if (Array.isArray(pkg.licenses) && pkg.licenses.length > 0) {
    return pkg.licenses.map((l) => (typeof l === "string" ? l : l.type)).filter(Boolean).join(" OR ");
  }
  return null;
}

/**
 * The workspaces (the root as "", or paths such as "apps/lib-x") whose
 * dependencies, as package-lock.json resolves them, reach the package
 * `name`.
 */
export function workspacesReaching(lock, name) {
  const packages = lock?.packages ?? {};
  const resolve = (from, dependency) => {
    let dir = from;
    for (;;) {
      const candidate = dir === "" ? `node_modules/${dependency}` : `${dir}/node_modules/${dependency}`;
      const entry = packages[candidate];
      if (entry) return entry.link ? entry.resolved : candidate;
      if (dir === "") return null;
      const parent = dir.lastIndexOf("/node_modules/");
      dir = parent === -1 ? "" : dir.slice(0, parent);
    }
  };
  const isWorkspace = (key) => key === "" || !key.startsWith("node_modules/") && !key.includes("/node_modules/");
  const isTarget = (key) => key === `node_modules/${name}` || key.endsWith(`/node_modules/${name}`);
  const reaches = (workspace) => {
    const seen = new Set([workspace]);
    const queue = [workspace];
    while (queue.length > 0) {
      const key = queue.shift();
      if (isTarget(key)) return true;
      const entry = packages[key] ?? {};
      const names = [
        ...Object.keys(entry.dependencies ?? {}),
        ...Object.keys(entry.optionalDependencies ?? {}),
        ...Object.keys(entry.peerDependencies ?? {}),
        ...(isWorkspace(key) ? Object.keys(entry.devDependencies ?? {}) : []),
      ];
      for (const dependency of names) {
        const target = resolve(key, dependency);
        if (target !== null && !seen.has(target)) {
          seen.add(target);
          queue.push(target);
        }
      }
    }
    return false;
  };
  return Object.keys(packages).filter(isWorkspace).filter(reaches).sort();
}

function collectNodeModulesDirs(repoRoot) {
  const dirs = [];
  const rootNm = path.join(repoRoot, "node_modules");
  if (fs.existsSync(rootNm)) dirs.push(rootNm);

  for (const base of ["packages", "apps", "tests"]) {
    const abs = path.join(repoRoot, base);
    if (!fs.existsSync(abs)) continue;
    for (const ent of fs.readdirSync(abs, { withFileTypes: true })) {
      if (!ent.isDirectory()) continue;
      const candidate = path.join(abs, ent.name, "node_modules");
      if (fs.existsSync(candidate)) dirs.push(candidate);
      if (ent.name.startsWith("@")) {
        for (const sub of fs.readdirSync(path.join(abs, ent.name), { withFileTypes: true })) {
          if (!sub.isDirectory()) continue;
          const scopedNm = path.join(abs, ent.name, sub.name, "node_modules");
          if (fs.existsSync(scopedNm)) dirs.push(scopedNm);
        }
      }
    }
  }
  return dirs;
}

function scanNodeModules(nmDir, visited, violations, checked, lock) {
  for (const ent of fs.readdirSync(nmDir, { withFileTypes: true })) {
    if (ent.name.startsWith(".")) continue;
    const full = path.join(nmDir, ent.name);
    if (ent.name.startsWith("@") && ent.isDirectory()) {
      scanNodeModules(full, visited, violations, checked);
      continue;
    }
    const pkgPath = path.join(full, "package.json");
    if (!fs.existsSync(pkgPath)) continue;
    const real = fs.realpathSync(full);
    if (visited.has(real)) continue;
    visited.add(real);

    // Skip local workspace symlinks (they are MIT in this repo).
    const pkg = JSON.parse(fs.readFileSync(pkgPath, "utf8"));
    const lic = normalizeLicenseField(pkg);
    const id = `${pkg.name ?? ent.name}@${pkg.version ?? "?"}`;
    checked.push({ id, license: lic });
    const exception = APP_ONLY_EXCEPTIONS.get(pkg.name);
    if (exception !== undefined && lic === exception.license) {
      const outside = workspacesReaching(lock, pkg.name).filter((workspace) => !workspace.startsWith("apps/"));
      if (outside.length > 0) {
        violations.push({
          id,
          license: `${lic}, allowed only for apps/ but reached from ${outside.map((w) => w || "the root").join(", ")}`,
          path: full,
        });
      }
    } else if (!isSpdxAllowed(lic)) {
      violations.push({ id, license: lic ?? "(missing)", path: full });
    }

    const nested = path.join(full, "node_modules");
    if (fs.existsSync(nested)) {
      scanNodeModules(nested, visited, violations, checked, lock);
    }
  }
}

export function checkWorkspaceLicenses(repoRoot) {
  const visited = new Set();
  const violations = [];
  const checked = [];
  const lockPath = path.join(repoRoot, "package-lock.json");
  const lock = fs.existsSync(lockPath) ? JSON.parse(fs.readFileSync(lockPath, "utf8")) : {};
  for (const nmDir of collectNodeModulesDirs(repoRoot)) {
    scanNodeModules(nmDir, visited, violations, checked, lock);
  }
  return { checked, violations };
}

const isMain = process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "..");
  const { checked, violations } = checkWorkspaceLicenses(repoRoot);
  if (violations.length > 0) {
    console.error(`npm licence check FAILED (${violations.length} violation(s) out of ${checked.length} packages):`);
    for (const v of violations) {
      console.error(`  - ${v.id}: ${v.license} (${path.relative(repoRoot, v.path)})`);
    }
    process.exit(1);
  }
  console.log(`npm licence check passed (${checked.length} packages checked).`);
}
