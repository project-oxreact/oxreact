// SPDX-License-Identifier: MIT
// The React releases whose react-dom test suites run in squark-dom. Each one
// is pinned to the exact commit its tag points at, is checked out unmodified
// under target/react-<version>, and has its own case inventory.

import { readFileSync } from "node:fs";
import { resolve } from "node:path";

/**
 * Every lane, by npm version. `commit` is what the `v<version>` tag points
 * at on github.com/facebook/react. `yarn` is the Yarn that installs the
 * checkout's lockfile: 19.x pins yarn@1.22.22 in package.json, and 18.3.1
 * pins nothing but has a Yarn 1 (lockfile v1) yarn.lock.
 */
export const REACT_VERSIONS = Object.freeze({
  "19.0.0": { commit: "7aa5dda3b3e4c2baa905a59b922ae7ec14734b24", yarn: "1.22.22", inventory: "cases.json" },
  "18.3.1": { commit: "f1338f8080abd1386454a10bbf93d67bfe37ce85", yarn: "1.22.22", inventory: "cases-18.3.1.json" },
  "19.3.1": { commit: "61aa00df822d0eb76d0362eb8b6fdd3527693efe", yarn: "1.22.22", inventory: "cases-19.3.1.json" },
});

/** The lane that runs when no version is named: root `npm test` runs it. */
export const DEFAULT_REACT_VERSION = "19.0.0";

/** The ten upstream react-dom suites each lane runs. All exist in every version. */
export const SUITES = Object.freeze([
  "Root", "Attribute", "Component", "TextComponent", "EventListener",
  "EventPropagation", "NestedEvents", "Input", "Select", "Textarea",
].map(name => `packages/react-dom/src/__tests__/ReactDOM${name}-test.js`));

/** The environment variable that picks the lanes when `--react` is absent. */
export const VERSIONS_ENV = "SQUARK_REACT_VERSIONS";

/**
 * The versions a `--react` value (or SQUARK_REACT_VERSIONS) names: one
 * version, a comma-separated list, or `all`. Nothing named means the
 * default lane.
 */
export function selectVersions(selection) {
  if (selection === undefined || selection.trim() === "") return [DEFAULT_REACT_VERSION];
  if (selection.trim() === "all") return Object.keys(REACT_VERSIONS);
  const versions = [...new Set(selection.split(",").map(version => version.trim().replace(/^v/, "")))];
  for (const version of versions) {
    if (!Object.hasOwn(REACT_VERSIONS, version)) {
      throw new Error(`No react-dom lane for React ${version}; choose from ${Object.keys(REACT_VERSIONS).join(", ")} or all.`);
    }
  }
  return versions;
}

/** The upstream tag of a version. */
export function reactTag(version) {
  return `v${version}`;
}

/** Where a version's checkout lives under the Strange Quark root. */
export function reactCheckout(root, version) {
  return resolve(root, "target", `react-${version}`);
}

/** The case inventory of a version, checked against the version table. */
export function readInventory(version, read = file => readFileSync(new URL(file, import.meta.url), "utf8")) {
  const lane = REACT_VERSIONS[version];
  if (lane === undefined) throw new Error(`No react-dom lane for React ${version}.`);
  const inventory = JSON.parse(read(lane.inventory));
  if (inventory.reactVersion !== version || inventory.reactCommit !== lane.commit) {
    throw new Error(`${lane.inventory} records React ${inventory.reactVersion} at ${inventory.reactCommit}, not ${version} at ${lane.commit}.`);
  }
  return inventory;
}
