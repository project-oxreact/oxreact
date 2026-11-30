// SPDX-License-Identifier: MIT
// Library compat apps: one small app per library the README names, each
// checked against Chromium with the same interaction script.
//
// Each app registers itself with one module in ./library/<name>.mjs whose
// default export is
//
//   { name, dir, libraries, script, width?, height?, timeoutMs?,
//     screenshotsReportOnly? }
//
// `name` matches the module's file name, `dir` is the app's directory under
// apps/, `libraries` names the npm packages the app proves, and `script` is
// the interaction script both drivers run. `screenshotsReportOnly`, a
// sentence naming the open issue, keeps the app's screenshots in the report
// without letting them fail the run; its DOM checkpoints still must match
// exactly.
//
// Listing the directory, rather than a hand-kept map, lets apps be added
// without editing shared lines.

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const repoRoot = path.resolve(here, "../../..");
export const LIBRARY_DIR = path.join(here, "library");

/** Throws when a registration module's default export is malformed. */
export function validateLibraryApp(app, file, root = repoRoot) {
  const where = `library app ${file}`;
  if (!app || typeof app !== "object") throw new Error(`${where}: default export must be an object`);
  const expected = path.basename(file, ".mjs");
  if (app.name !== expected) throw new Error(`${where}: name must be "${expected}", got ${JSON.stringify(app.name)}`);
  if (typeof app.dir !== "string" || !app.dir.startsWith("apps/")) {
    throw new Error(`${where}: dir must be a path under apps/`);
  }
  if (!fs.existsSync(path.join(root, app.dir, "package.json"))) {
    throw new Error(`${where}: ${app.dir}/package.json does not exist`);
  }
  if (
    !Array.isArray(app.libraries) ||
    app.libraries.length === 0 ||
    !app.libraries.every((library) => typeof library === "string" && library.length > 0)
  ) {
    throw new Error(`${where}: libraries must be a non-empty list of package names`);
  }
  if (typeof app.script !== "function") throw new Error(`${where}: script must be a function`);
  if (
    app.screenshotsReportOnly !== undefined &&
    !(typeof app.screenshotsReportOnly === "string" && app.screenshotsReportOnly.trim().length > 0)
  ) {
    throw new Error(`${where}: screenshotsReportOnly must say why, as a non-empty string`);
  }
  for (const key of ["width", "height", "timeoutMs"]) {
    if (app[key] !== undefined && !(Number.isInteger(app[key]) && app[key] > 0)) {
      throw new Error(`${where}: ${key} must be a positive integer`);
    }
  }
}

/** Loads every registration module in `dir`, keyed by app name. */
export async function loadLibraryApps(dir = LIBRARY_DIR, root = repoRoot) {
  const apps = {};
  if (!fs.existsSync(dir)) return apps;
  const files = fs
    .readdirSync(dir)
    .filter((file) => file.endsWith(".mjs") && !file.endsWith(".test.mjs"))
    .sort();
  for (const file of files) {
    const { default: app } = await import(pathToFileURL(path.join(dir, file)).href);
    validateLibraryApp(app, file, root);
    apps[app.name] = app;
  }
  return apps;
}

export const LIBRARY_APPS = await loadLibraryApps();
