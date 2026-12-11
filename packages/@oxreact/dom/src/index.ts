// SPDX-License-Identifier: MIT
export * from "./runtime.js";

import { installInput as installRuntimeInput } from "./input.js";
import { performAccessibility } from "./accessibility.js";

/** Standalone DOM callers use the same synchronous action endpoint as the native runtime. */
export function installInput(...args: Parameters<typeof installRuntimeInput>) {
  const input = installRuntimeInput(...args);
  return Object.assign(input, {
    performAccessibility: performAccessibility.bind(undefined, args[0], input.checkpoint),
  });
}
