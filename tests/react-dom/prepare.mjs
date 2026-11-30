// SPDX-License-Identifier: MIT
// Ensures each unmodified React checkout and its pinned Jest dependencies
// exist under target/react-<version> before running tests/react-dom.
//
//   node tests/react-dom/prepare.mjs [--react VERSION[,VERSION...]|all] [--source PATH]
//
// Without --react it prepares the lanes SQUARK_REACT_VERSIONS names, or the
// default lane. --source (or SQUARK_REACT_SOURCE) names an existing checkout
// of a single version, which is used as it is.

import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, rmSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { parseArgs } from "node:util";
import { npmCommand } from "../../scripts/npm/npm-command.mjs";
import {
  DEFAULT_REACT_VERSION, REACT_VERSIONS, VERSIONS_ENV, reactCheckout, reactTag, selectVersions,
} from "./versions.mjs";

const root = fileURLToPath(new URL("../../", import.meta.url));

function run(tool, toolArgs, opts = {}) {
  // npx is a .cmd shim on Windows; npmCommand runs its script with Node there.
  const { command: cmd, args } = npmCommand(tool, toolArgs);
  const res = spawnSync(cmd, args, { stdio: "inherit", ...opts });
  if (res.error) throw res.error;
  if (res.status !== 0) {
    throw new Error(`${cmd} ${args.join(" ")} exited with status ${res.status}`);
  }
}

function headCommit(dir) {
  if (!existsSync(dir)) return undefined;
  const rev = spawnSync("git", ["rev-parse", "HEAD"], { cwd: dir, encoding: "utf8" });
  return rev.status === 0 ? rev.stdout.trim() : undefined;
}

function hasJest(dir) {
  return existsSync(resolve(dir, "node_modules/jest-cli/bin/jest.js"));
}

/**
 * The `git clone` arguments for a pinned React checkout. On Windows the
 * clone turns on long paths, since React's compiler fixtures pass the
 * 260-character MAX_PATH under target/, and turns off CRLF conversion, so
 * the sources match upstream byte for byte whatever core.autocrlf says.
 * Other platforms use a plain clone.
 */
export function cloneArgs(source, { version = DEFAULT_REACT_VERSION, platform = process.platform } = {}) {
  const windowsConfig =
    platform === "win32" ? ["-c", "core.longpaths=true", "-c", "core.autocrlf=false"] : [];
  return [
    "clone",
    ...windowsConfig,
    "--depth",
    "1",
    "--branch",
    reactTag(version),
    "https://github.com/facebook/react.git",
    source,
  ];
}

/**
 * The npx arguments that install a checkout's locked test dependencies with
 * the Yarn the version pins. They run from the Strange Quark root, so current
 * npm starts Yarn without parsing the older checkout's `devEngines` field.
 */
export function installArgs(source, version = DEFAULT_REACT_VERSION) {
  return [
    "--yes",
    `yarn@${REACT_VERSIONS[version].yarn}`,
    "--cwd",
    source,
    "install",
    "--frozen-lockfile",
    "--ignore-scripts",
    "--ignore-engines",
    "--non-interactive",
  ];
}

/**
 * Returns the checkout of `version`, cloning it at its pinned commit and
 * installing its dependencies first when either is missing. An explicit
 * `source` is returned without being changed.
 */
export function ensureReactSource(version = DEFAULT_REACT_VERSION, { source: explicit } = {}) {
  if (explicit !== undefined) return resolve(explicit);
  const { commit } = REACT_VERSIONS[version];
  const tag = reactTag(version);
  const source = reactCheckout(root, version);
  if (headCommit(source) === commit && hasJest(source)) return source;

  mkdirSync(dirname(source), { recursive: true });
  if (headCommit(source) !== commit) {
    rmSync(source, { recursive: true, force: true });
    console.log(`Cloning unmodified React ${tag} into ${source}...`);
    run("git", cloneArgs(source, { version }));
    const cloned = headCommit(source);
    if (cloned !== commit) {
      throw new Error(`React ${tag} cloned at ${cloned}, not the pinned ${commit}. Has the tag moved?`);
    }
  }
  if (!hasJest(source)) {
    console.log(`Installing pinned React ${tag} test dependencies via Yarn ${REACT_VERSIONS[version].yarn}...`);
    run("npx", installArgs(source, version), { cwd: root });
  }
  return source;
}

/**
 * The versions and explicit checkout a command line asks for. `--source` or
 * SQUARK_REACT_SOURCE applies only when exactly one version is selected.
 */
export function laneOptions(values, env = process.env) {
  const versions = selectVersions(values.react ?? env[VERSIONS_ENV]);
  const source = values.source ?? env.SQUARK_REACT_SOURCE;
  if (source !== undefined && versions.length !== 1) {
    throw new Error("--source and SQUARK_REACT_SOURCE name a single checkout; select one React version with --react.");
  }
  return { versions, source };
}

const isMain = process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url);
if (isMain) {
  const { values } = parseArgs({ options: { react: { type: "string" }, source: { type: "string" } } });
  const { versions, source } = laneOptions(values);
  for (const version of versions) ensureReactSource(version, { source });
}
