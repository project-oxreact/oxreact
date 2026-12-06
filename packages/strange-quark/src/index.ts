// SPDX-License-Identifier: MIT
export {
  defineConfig,
  findConfigFile,
  resolveConfig,
  validateConfig,
} from "./config.js";
export type {
  SquarkBuildConfig,
  SquarkDistributionConfig,
  SquarkConfig,
  SquarkNetworkConfig,
  SquarkWindowConfig,
  ResolvedSquarkConfig,
} from "./config.js";
export type {SquarkFileAssociation, SquarkShellConfig, ResolvedShellConfig} from "./shell-config.js";
