// SPDX-License-Identifier: MIT
// Exercise real launch arguments and the interaction driver with a local
// protocol fixture. No GPU, desktop compositor or application required.
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";

import {
  classifyControlSupportError,
  isPresentationReceipt,
  runFirstInteractionSample,
  runStartupSample,
} from "../../../scripts/aot/benchmark-workloads.mjs";

function fixture(t, source, compact = false) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-launch-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  const resolvedPath = path.join(root, "runtime.mjs");
  fs.writeFileSync(resolvedPath, "#!/usr/bin/env node\n" + source, { mode: 0o755 });
  return {
    resolvedPath,
    variant: compact ? "C" : "A",
    engineId: compact ? "quickjs-ng" : "v8",
    runtimeKind: compact ? "compact" : "v8",
  };
}

const posix = { skip: process.platform === "win32", timeout: 20_000 };

test("windowed startup forwards adapter constraints and records the actual selection separately", posix, async (t) => {
  const startup = `
    const args = process.argv.slice(2);
    if (!args.includes("--exit-after-first-frame")) process.exit(2);
    const at = args.indexOf("--gpu-adapter");
    if ((at < 0 ? "auto" : args[at + 1]) !== process.env.EXPECTED) process.exit(3);
    if (process.env.SELECTION) console.error(process.env.SELECTION);
    if (process.env.OXREACT_REPORT_REFRESH) console.error("oxreact-display 60000 mHz");
    console.error("oxreact-runtime presented its first frame");
  `;
  for (const compact of [false, true]) {
    const artifact = fixture(t, startup, compact);
    for (const adapter of ["hardware", "software", "auto"]) {
      const type = adapter === "hardware" ? "IntegratedGpu" : "Cpu";
      const sample = await runStartupSample({
        artifact, adapter, timeoutMs: 3000,
        extraEnv: { EXPECTED: adapter, SELECTION: compact ? "" : `oxreact-gpu: selected Vulkan adapter "test" (${type})` },
      });
      assert.equal(sample.valid, true, sample.invalidReasons.join(", "));
      assert.equal(sample.requestedAdapter, adapter);
      assert.equal(sample.observedAdapterType, compact ? null : type);
      assert.equal(sample.args.includes("--gpu-adapter"), adapter !== "auto");
    }
  }
  const conflict = await runStartupSample({
    artifact: fixture(t, startup), adapter: "hardware", timeoutMs: 3000,
    extraEnv: { EXPECTED: "hardware", SELECTION: 'oxreact-gpu: using fallback Vulkan adapter "test" (Cpu)' },
  });
  assert.equal(conflict.valid, false);
  assert.match(conflict.invalidReasons.join(" "), /hardware.*Cpu/);
  const oldRuntime = fixture(t, `
    if (process.argv.includes("--gpu-adapter")) {
      console.error("unexpected argument --gpu-adapter");
      process.exit(2);
    }
    if (process.env.OXREACT_REPORT_REFRESH) console.error("oxreact-display 60000 mHz");
    console.error("oxreact-compact presented its first frame");
  `, true);
  const rejected = await runStartupSample({ artifact: oldRuntime, adapter: "hardware", timeoutMs: 3000 });
  assert.equal(rejected.valid, false);
  assert.match(rejected.stderrTail, /unexpected argument --gpu-adapter/);
});

test("compact headless diagnostics claim neither a GPU choice nor a frame receipt", posix, async (t) => {
  const artifact = fixture(t, `
    if (!process.argv.includes("--headless") || process.argv.includes("--gpu-adapter")) process.exit(2);
    console.log(JSON.stringify({ engine: "quickjs-ng", results: [null, true], shutdown: true }));
  `, true);
  const options = { artifact, headless: true, timeoutMs: 3000 };
  const start = await runStartupSample(options);
  assert.equal(start.valid, true);
  assert.equal(start.requestedAdapter, null);
  assert.equal(start.observedAdapterType, null);
  const interaction = await runFirstInteractionSample(options);
  assert.equal(interaction.valid, true);
  assert.equal(interaction.presentation, null);
});

test("a verified click requires a positive frame ID and finite presentation timestamp", () => {
  assert.ok(isPresentationReceipt({ frameId: 1, presentedAtMs: 0, commitSequence: 2 }));
  assert.ok(isPresentationReceipt({ frameId: 2, presentedAtMs: 3.25, windowId: "1" }));
  for (const result of [null, {}, { frameId: 1 }, { frameId: 0, presentedAtMs: 0 },
    { frameId: 1, presentedAtMs: -1 }, { frameId: 1, presentedAtMs: Infinity },
    { frameId: "1", presentedAtMs: 4 }, { frameId: 1.25, presentedAtMs: 42 }]) {
    assert.equal(isPresentationReceipt(result), false);
  }
  assert.equal(classifyControlSupportError("test-control RPC frame.nextPresented timed out after 3000ms"), null);
  assert.ok(classifyControlSupportError("use --headless --test-control - on this platform"));
});

test("test-control returns frame evidence or rejects the interaction without a timing sample", posix, async (t) => {
  for (const mode of ["presented", "unsupported", "malformed", "timeout", "alreadyTrue", "retry"]) {
    const artifact = fixture(t, `
      import net from "node:net";
      import { createInterface } from "node:readline";
      const mode = ${JSON.stringify(mode)};
      const server = net.createServer(socket => {
        let clicks = 0;
        const lines = createInterface({ input: socket });
        lines.on("line", line => {
          const { id, method, params } = JSON.parse(line);
          const reply = { jsonrpc: "2.0", id, result: {} };
          if (method === "dom.queryRect") reply.result.rect = { x: 0, y: 0, width: 24, height: 24 };
          if (method === "input.pointer" && params.kind === "up") clicks += 1;
          if (method === "dom.eval") reply.result.value = mode === "alreadyTrue" || clicks >= (mode === "retry" ? 2 : 1);
          if (method === "frame.nextPresented") {
            if (mode === "timeout") return;
            if (mode === "unsupported") {
              delete reply.result;
              reply.error = { code: -32601, message: "method not found" };
            } else if (mode === "presented" || mode === "retry") reply.result = { frameId: 8, presentedAtMs: 12.5 };
          }
          socket.write(JSON.stringify(reply) + "\\n");
          if (method === "app.quit") {
            server.close();
            socket.end();
          }
        });
      });
      server.listen(process.argv[process.argv.indexOf("--test-control") + 1]);
    `);
    const sample = await runFirstInteractionSample({ artifact, headless: true, timeoutMs: 5000 });
    const expected = mode === "presented" || mode === "retry";
    assert.equal(sample.valid, expected, sample.invalidReasons.join(", "));
    assert.equal(sample.unsupportedControl, mode === "unsupported");
    if (mode === "alreadyTrue") {
      assert.deepEqual(sample.attempts, []);
      assert.equal(sample.firstWorkingInteractionMs, null);
      assert.match(sample.invalidReasons.join(" "), /already truthy/);
      continue;
    }
    assert.equal(sample.attempts.length, mode === "retry" ? 2 : 1);
    const last = sample.attempts.at(-1);
    assert.ok(last.clickStartedMs >= sample.mountReadyMs);
    assert.ok(last.clickAcknowledgedMs >= last.clickStartedMs);
    assert.ok(last.polls > 0);
    assert.ok(last.verifiedMs >= last.clickAcknowledgedMs);
    if (mode === "retry") {
      const first = sample.attempts[0];
      assert.equal(first.verifiedMs, null);
      assert.ok(last.clickStartedMs - first.clickAcknowledgedMs >= 4000);
    }
    if (expected) {
      assert.deepEqual(sample.presentation, { frameId: 8, presentedAtMs: 12.5 });
      assert.ok(sample.firstWorkingInteractionMs >= last.verifiedMs);
    } else {
      assert.equal(sample.presentation, null);
      assert.equal(sample.firstWorkingInteractionMs, null);
      assert.match(sample.invalidReasons.join(" "), /frame\.nextPresented/);
    }
  }
});
