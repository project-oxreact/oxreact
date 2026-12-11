// SPDX-License-Identifier: MIT
// How the DevTools tests launch `oxreact dev`. No window or GPU is involved.

import assert from "node:assert/strict";
import test from "node:test";
import { launchOptions } from "./session.mjs";

test("the GPU adapter reaches the runtime through the environment, not as an argument", () => {
  const before = process.env.OXREACT_GPU_ADAPTER;
  process.env.OXREACT_GPU_ADAPTER = "software";
  try {
    const options = launchOptions({ app: "/app", work: "/work", port: 8097, headless: true });
    // The shared driver appends `--gpu-adapter` whenever it is given one, and
    // `oxreact dev` rejects that flag.
    assert.ok(options.gpuAdapter == null, "no gpuAdapter for the driver to turn into a flag");
    assert.equal(options.env.OXREACT_GPU_ADAPTER, "software");
    assert.ok(!options.args.includes("--gpu-adapter"));
  } finally {
    if (before === undefined) delete process.env.OXREACT_GPU_ADAPTER;
    else process.env.OXREACT_GPU_ADAPTER = before;
  }
});

test("without an adapter set, nothing is passed", () => {
  const before = process.env.OXREACT_GPU_ADAPTER;
  delete process.env.OXREACT_GPU_ADAPTER;
  try {
    const options = launchOptions({ app: "/app", work: "/work", port: 8097, headless: true, env: { A: "b" } });
    assert.deepEqual(options.env, { A: "b" });
    assert.deepEqual(options.args.slice(0, 2), ["dev", "/app"]);
    assert.ok(options.args.includes("--react-devtools=127.0.0.1:8097"));
  } finally {
    if (before !== undefined) process.env.OXREACT_GPU_ADAPTER = before;
  }
});
