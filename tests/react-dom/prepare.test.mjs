// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import test from "node:test";

import { cloneArgs, installArgs, laneOptions } from "./prepare.mjs";

const upstream = ["--depth", "1", "--branch", "v19.0.0", "https://github.com/facebook/react.git", "dest"];

test("the React clone is unchanged off Windows", () => {
  assert.deepEqual(cloneArgs("dest", { platform: "linux" }), ["clone", ...upstream]);
  assert.deepEqual(cloneArgs("dest", { platform: "darwin" }), ["clone", ...upstream]);
});

test("the React clone on Windows allows long paths and keeps LF endings", () => {
  assert.deepEqual(cloneArgs("dest", { platform: "win32" }), [
    "clone",
    "-c",
    "core.longpaths=true",
    "-c",
    "core.autocrlf=false",
    ...upstream,
  ]);
});

test("each lane clones its own tag", () => {
  assert.deepEqual(cloneArgs("dest", { version: "18.3.1", platform: "linux" }),
    ["clone", "--depth", "1", "--branch", "v18.3.1", "https://github.com/facebook/react.git", "dest"]);
  assert.deepEqual(cloneArgs("dest", { version: "19.3.1", platform: "win32" }).slice(-4),
    ["--branch", "v19.3.1", "https://github.com/facebook/react.git", "dest"]);
});

test("every lane installs its lockfile with Yarn 1, without scripts", () => {
  for (const version of ["19.0.0", "18.3.1", "19.3.1"]) {
    assert.deepEqual(installArgs("dest", version), [
      "--yes", "yarn@1.22.22", "--cwd", "dest", "install",
      "--frozen-lockfile", "--ignore-scripts", "--ignore-engines", "--non-interactive",
    ]);
  }
});

test("lanes come from --react, then OXREACT_REACT_VERSIONS, then the default", () => {
  assert.deepEqual(laneOptions({}, {}), { versions: ["19.0.0"], source: undefined });
  assert.deepEqual(laneOptions({}, { OXREACT_REACT_VERSIONS: "all" }).versions, ["19.0.0", "18.3.1", "19.3.1"]);
  assert.deepEqual(laneOptions({ react: "18.3.1" }, { OXREACT_REACT_VERSIONS: "all" }).versions, ["18.3.1"]);
});

test("an explicit checkout serves exactly one lane", () => {
  assert.deepEqual(laneOptions({ react: "19.3.1", source: "react" }, {}), { versions: ["19.3.1"], source: "react" });
  assert.deepEqual(laneOptions({}, { OXREACT_REACT_SOURCE: "react" }), { versions: ["19.0.0"], source: "react" });
  assert.throws(() => laneOptions({ react: "all", source: "react" }, {}), /single checkout/);
  assert.throws(() => laneOptions({}, { OXREACT_REACT_VERSIONS: "all", OXREACT_REACT_SOURCE: "react" }), /single checkout/);
});
