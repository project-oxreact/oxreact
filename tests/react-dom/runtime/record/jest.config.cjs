// SPDX-License-Identifier: MIT
// React's upstream jsdom configuration with the recording transform and
// resolver. The record run only learns which modules the cases load.

const { resolve } = require("node:path");
const root = resolve(process.env.OXREACT_REACT_SOURCE);
const sourceConfig = require(resolve(root, "scripts/jest/config.source.js"));
const { namePatternConfig } = require("../../name-pattern.cjs");

module.exports = {
  ...sourceConfig,
  rootDir: root,
  transform: { ".*": require.resolve("./transform.cjs") },
  resolver: require.resolve("./resolver.cjs"),
  ...namePatternConfig(),
};
