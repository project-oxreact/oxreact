// SPDX-License-Identifier: MIT
// React's own source configuration with the oxreact-dom environment in place
// of jsdom. It serves every lane: React 18.3 runs Jest 26, 19.0 Jest 29 and
// 19.3 Jest 30, all from the checkout's own node_modules.

const { resolve } = require("node:path");
const root = resolve(process.env.OXREACT_REACT_SOURCE ?? process.cwd());
const sourceConfig = require(resolve(root, "scripts/jest/config.source.js"));
const { namePatternConfig } = require("./name-pattern.cjs");
const jestMajor = Number(require(resolve(root, "node_modules/jest-cli/package.json")).version.split(".")[0]);

module.exports = {
  ...sourceConfig,
  rootDir: root,
  testEnvironment: require.resolve("./environment.cjs"),
  // Jest 26 copies these options onto the test global and has no export
  // conditions; Jest 28 and later read customExportConditions from them.
  testEnvironmentOptions: jestMajor >= 28
    ? { ...sourceConfig.testEnvironmentOptions, customExportConditions: ["browser"] }
    : {},
  ...namePatternConfig(),
};
