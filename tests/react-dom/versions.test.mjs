// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";

import {
  DEFAULT_REACT_VERSION, REACT_VERSIONS, SUITES, reactCheckout, reactTag, readInventory, selectVersions,
} from "./versions.mjs";

test("no selection runs the default lane, and all runs every lane", () => {
  assert.deepEqual(selectVersions(undefined), [DEFAULT_REACT_VERSION]);
  assert.deepEqual(selectVersions(""), [DEFAULT_REACT_VERSION]);
  assert.deepEqual(selectVersions("all"), ["19.0.0", "18.3.1", "19.3.1"]);
  assert.equal(DEFAULT_REACT_VERSION, "19.0.0");
});

test("a selection names versions, with or without the tag's v, once each", () => {
  assert.deepEqual(selectVersions("18.3.1"), ["18.3.1"]);
  assert.deepEqual(selectVersions("v19.3.1, 18.3.1,19.3.1"), ["19.3.1", "18.3.1"]);
  assert.throws(() => selectVersions("19.1.0"), /No react-dom lane for React 19\.1\.0/);
  assert.throws(() => selectVersions("18.3.1,latest"), /latest/);
});

test("each lane is a tag and a checkout of its own", () => {
  assert.equal(reactTag("18.3.1"), "v18.3.1");
  const root = "/ox";
  assert.equal(reactCheckout(root, "19.3.1").replaceAll("\\", "/").replace(/^[A-Z]:/, ""), "/ox/target/react-19.3.1");
  for (const { commit } of Object.values(REACT_VERSIONS)) assert.match(commit, /^[0-9a-f]{40}$/);
});

for (const version of Object.keys(REACT_VERSIONS)) {
  test(`the React ${version} inventory accounts for every case of the ten suites`, () => {
    const inventory = readInventory(version);
    assert.equal(inventory.releaseChannel, "stable");
    assert.deepEqual(Object.keys(inventory.suites), SUITES.map(suite => suite.split("/").pop()));
    let passing = 0, excluded = 0, skipped = 0;
    for (const [file, suite] of Object.entries(inventory.suites)) {
      passing += suite.passing.length;
      excluded += suite.excluded.length;
      skipped += suite.skippedUpstream?.length ?? 0;
      for (const { name, missingFeature } of suite.excluded) {
        assert.ok(Object.hasOwn(inventory.missingFeatures, missingFeature), `${file}: ${name} has an undescribed reason`);
        // The passing-case filter matches names, so an excluded name never passes elsewhere.
        assert.ok(!suite.passing.includes(name), `${file}: ${name} is both passing and excluded`);
      }
    }
    assert.equal(passing, inventory.oxreactDom.passed);
    assert.equal(passing + excluded, inventory.baseline.passed);
    assert.equal(skipped, inventory.baseline.skippedUpstream ?? 0);
    assert.equal(passing + excluded + skipped, inventory.baseline.total);
    assert.equal(inventory.oxreactDom.total, inventory.baseline.total);
    const used = new Set(Object.values(inventory.suites).flatMap(suite => suite.excluded.map(test => test.missingFeature)));
    assert.deepEqual(Object.keys(inventory.missingFeatures).sort(), [...used].sort());
  });
}

test("an inventory must record the version and commit it was taken from", () => {
  const inventory = { reactVersion: "18.3.1", reactCommit: REACT_VERSIONS["18.3.1"].commit, suites: {} };
  const read = files => file => JSON.stringify(files[file]);
  assert.deepEqual(readInventory("18.3.1", read({ "cases-18.3.1.json": inventory })), inventory);
  assert.throws(() => readInventory("19.3.1", read({ "cases-19.3.1.json": inventory })), /records React 18\.3\.1/);
  const moved = { ...inventory, reactCommit: "0".repeat(40) };
  assert.throws(() => readInventory("18.3.1", read({ "cases-18.3.1.json": moved })), /not 18\.3\.1 at f1338f8/);
  assert.throws(() => readInventory("19.4.0"), /No react-dom lane for React 19\.4\.0/);
});
