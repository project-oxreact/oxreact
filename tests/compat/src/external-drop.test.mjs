// SPDX-License-Identifier: MIT
// End-to-end headless runtime test for external OS file drops routed through
// test-control `input.drop` -> DropInput -> squark-js -> squark-dom DragController.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { SquarkDriver } from "./squark-driver.mjs";

const suffix = process.platform === "win32" ? ".exe" : "";
const squarkBin =
  process.env.SQUARK_BIN ||
  fileURLToPath(new URL(`../../../target/debug/squark${suffix}`, import.meta.url));
const runtimeBin =
  process.env.SQUARK_RUNTIME_BIN ||
  fileURLToPath(new URL(`../../../target/debug/squark-runtime${suffix}`, import.meta.url));

const FIXTURE_HTML = `<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8">
<style>
  html, body { margin: 0; padding: 0; width: 400px; height: 300px; background: #ffffff; }
  #accept { position: absolute; left: 20px; top: 20px; width: 160px; height: 120px; background: #d0f0d0; }
  #reject { position: absolute; left: 210px; top: 20px; width: 160px; height: 120px; background: #f0d0d0; }
</style>
</head>
<body>
  <div id="accept">Accept</div>
  <div id="reject">Reject</div>
  <script>
    window.__log = [];
    window.__dropped = [];
    window.__pendingReads = 0;

    const accept = document.getElementById("accept");
    const reject = document.getElementById("reject");

    function record(zone, e) {
      const dt = e.dataTransfer;
      window.__log.push({
        zone,
        type: e.type,
        types: Array.from(dt.types),
        filesLen: dt.files.length,
        items: Array.from(dt.items).map((item) => ({ kind: item.kind, type: item.type })),
      });
    }

    accept.addEventListener("dragenter", (e) => {
      e.preventDefault();
      record("accept", e);
    });
    accept.addEventListener("dragover", (e) => {
      e.preventDefault();
      record("accept", e);
    });
    accept.addEventListener("dragleave", (e) => {
      record("accept", e);
    });
    accept.addEventListener("drop", (e) => {
      e.preventDefault();
      record("accept", e);
      const files = Array.from(e.dataTransfer.files);
      window.__pendingReads += files.length;
      for (const file of files) {
        file.text().then((text) => {
          window.__dropped.push({
            name: file.name,
            type: file.type,
            lastModified: file.lastModified,
            text,
          });
          window.__pendingReads -= 1;
        });
      }
    });

    reject.addEventListener("dragenter", (e) => record("reject", e));
    reject.addEventListener("dragover", (e) => record("reject", e));
    reject.addEventListener("drop", (e) => record("reject", e));
  </script>
</body>
</html>
`;

test(
  "external file drops deliver File objects when dragover calls preventDefault, reject otherwise, and fire dragleave",
  { skip: process.env.SQUARK_GPU_TESTS !== "1", timeout: 60_000 },
  async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "sq-ext-drop-"));
    const webDir = path.join(dir, "web");
    fs.mkdirSync(webDir, { recursive: true });
    fs.writeFileSync(path.join(webDir, "index.html"), FIXTURE_HTML);

    const sqpak = path.join(dir, "drop-fixture.sqpak");
    execFileSync(squarkBin, ["pack", webDir, "--out", sqpak], { timeout: 20_000 });

    const fileA = path.join(dir, "alpha.txt");
    const fileB = path.join(dir, "beta.json");
    fs.writeFileSync(fileA, "hello alpha");
    fs.writeFileSync(fileB, '{"ok":true}');

    const driver = await SquarkDriver.launch({
      binaryPath: runtimeBin,
      args: [sqpak],
      headless: true,
      width: 400,
      height: 300,
      gpuAdapter: process.env.SQUARK_GPU_ADAPTER || "auto",
    });
    try {
      await driver.waitForIdle();

      // 1. Accepted multi-file drop on #accept (center 100, 80).
      await driver.dropHover(100, 80, [fileA, fileB]);
      await driver.waitForIdle();

      const afterHover = await driver.eval("window.__log");
      assert.ok(afterHover.some((e) => e.zone === "accept" && e.type === "dragenter"));
      const hoverOver = afterHover.find((e) => e.zone === "accept" && e.type === "dragover");
      assert.ok(hoverOver, "dragover must fire on accept zone");
      assert.deepEqual(hoverOver.types, ["Files"]);
      assert.equal(hoverOver.filesLen, 0, "DataTransfer.files must be protected during hover");
      assert.deepEqual(hoverOver.items, [
        { kind: "file", type: "text/plain" },
        { kind: "file", type: "application/json" },
      ]);

      await driver.dropFiles(100, 80, [fileA, fileB]);
      await driver.waitForIdle();
      // Allow File.text() promises to settle.
      for (let i = 0; i < 10; i += 1) {
        if ((await driver.eval("window.__pendingReads")) === 0) break;
        await driver.waitForIdle(1);
      }

      const dropped = await driver.eval("window.__dropped");
      assert.equal(dropped.length, 2);
      assert.equal(dropped[0].name, "alpha.txt");
      assert.equal(dropped[0].type, "text/plain");
      assert.ok(dropped[0].lastModified > 0);
      assert.equal(dropped[0].text, "hello alpha");
      assert.equal(dropped[1].name, "beta.json");
      assert.equal(dropped[1].type, "application/json");
      assert.equal(dropped[1].text, '{"ok":true}');

      // 2. Rejected drop on #reject (center 290, 80): dragover does NOT call preventDefault.
      await driver.eval("window.__log = []");
      await driver.dropHover(290, 80, [fileA]);
      await driver.dropFiles(290, 80, [fileA]);
      await driver.waitForIdle();
      const rejectLog = await driver.eval("window.__log");
      assert.ok(rejectLog.some((e) => e.zone === "reject" && e.type === "dragenter"));
      assert.ok(rejectLog.some((e) => e.zone === "reject" && e.type === "dragover"));
      assert.equal(
        rejectLog.some((e) => e.type === "drop"),
        false,
        "drop must not fire when dragover did not call preventDefault",
      );

      // 3. Hover followed by leave fires dragleave and no drop.
      await driver.eval("window.__log = []");
      await driver.dropHover(100, 80, [fileA]);
      await driver.dropLeave(0, 0);
      await driver.waitForIdle();
      const leaveLog = await driver.eval("window.__log");
      assert.ok(leaveLog.some((e) => e.zone === "accept" && e.type === "dragenter"));
      assert.ok(leaveLog.some((e) => e.zone === "accept" && e.type === "dragleave"));
      assert.equal(
        leaveLog.some((e) => e.type === "drop"),
        false,
      );
    } finally {
      await driver.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  },
);
