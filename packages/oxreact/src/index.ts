// SPDX-License-Identifier: MIT
export {
  defineConfig,
  findConfigFile,
  resolveConfig,
  validateConfig,
} from "./config.js";
export type {
  OxreactBuildConfig,
  OxreactDistributionConfig,
  OxreactConfig,
  OxreactNetworkConfig,
  OxreactUpdaterConfig,
  OxreactWindowConfig,
  ResolvedOxreactConfig,
} from "./config.js";
export type {OxreactFileAssociation, OxreactShellConfig, ResolvedShellConfig} from "./shell-config.js";
