// SPDX-License-Identifier: MIT
// End-to-end headless runtime test for external OS file drops routed through
// test-control `input.drop` -> DropInput -> oxreact-js -> oxreact-dom DragController.

import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { OxreactDriver } from "./oxreact-driver.mjs";

const suffix = process.platform === "win32" ? ".exe" : "";
const oxreactBin =
  process.env.OXREACT_BIN ||
  fileURLToPath(new URL(`../../../target/debug/oxreact${suffix}`, import.meta.url));
const runtimeBin =
  process.env.OXREACT_RUNTIME_BIN ||
  fileURLToPath(new URL(`../../../target/debug/oxreact-runtime${suffix}`, import.meta.url));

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
  { skip: process.env.OXREACT_GPU_TESTS !== "1", timeout: 60_000 },
  async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ox-ext-drop-"));
    const webDir = path.join(dir, "web");
    fs.mkdirSync(webDir, { recursive: true });
    fs.writeFileSync(path.join(webDir, "index.html"), FIXTURE_HTML);

    const oxpak = path.join(dir, "drop-fixture.oxpak");
    execFileSync(oxreactBin, ["pack", webDir, "--out", oxpak], { timeout: 20_000 });

    const fileA = path.join(dir, "alpha.txt");
    const fileB = path.join(dir, "beta.json");
    fs.writeFileSync(fileA, "hello alpha");
    fs.writeFileSync(fileB, '{"ok":true}');

    const driver = await OxreactDriver.launch({
      binaryPath: runtimeBin,
      args: [oxpak],
      headless: true,
      width: 400,
      height: 300,
      gpuAdapter: process.env.OXREACT_GPU_ADAPTER || "auto",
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

const IFRAME_DROP_HTML = `<!DOCTYPE html>
<html>
<head>
<meta charset="utf-8">
<style>
  html, body { margin: 0; padding: 0; width: 420px; height: 240px; background: #ffffff; }
  #parent-zone { position: absolute; left: 10px; top: 10px; width: 100px; height: 100px; background: #d0f0d0; }
  #child-a {
    position: absolute;
    left: 130px;
    top: 30px;
    border: 5px solid #222;
    padding: 5px;
    width: 110px;
    height: 100px;
  }
  #child-b {
    position: absolute;
    left: 280px;
    top: 30px;
    border: 0;
    width: 100px;
    height: 100px;
  }
</style>
</head>
<body>
  <div id="parent-zone">Parent</div>
  <iframe id="child-a" srcdoc='<!DOCTYPE html><style>html,body{margin:0;width:110px;height:100px}#zone{width:110px;height:100px;background:#d0d8ff}</style><div id="zone">A</div>'></iframe>
  <iframe id="child-b" srcdoc='<!DOCTYPE html><style>html,body{margin:0;width:100px;height:100px}#zone{width:100px;height:100px;background:#ffe0d0}</style><div id="zone">B</div>'></iframe>
  <script>
    window.__events = [];
    window.__dropped = [];
    window.__pendingReads = 0;

    function wire(name, el) {
      for (const type of ["dragenter", "dragover", "dragleave", "drop"]) {
        el.addEventListener(type, (e) => {
          if (type === "dragenter" || type === "dragover" || type === "drop") {
            e.preventDefault();
          }
          window.__events.push({
            zone: name,
            type,
            clientX: Math.round(e.clientX),
            clientY: Math.round(e.clientY),
          });
          if (type === "drop") {
            const files = Array.from(e.dataTransfer.files);
            window.__pendingReads += files.length;
            for (const file of files) {
              file.text().then((text) => {
                window.__dropped.push({ zone: name, name: file.name, text });
                window.__pendingReads -= 1;
              });
            }
          }
        });
      }
    }

    wire("parent", document.getElementById("parent-zone"));
    let loaded = 0;
    for (const [id, name] of [["child-a", "child-a"], ["child-b", "child-b"]]) {
      const f = document.getElementById(id);
      const attach = () => {
        const z = f.contentDocument?.getElementById("zone");
        if (!z || f.__wired) return;
        f.__wired = true;
        wire(name, z);
        loaded += 1;
        if (loaded === 2) window.__ready = true;
      };
      f.addEventListener("load", attach);
      attach();
    }
  </script>
</body>
</html>
`;

test(
  "external file drops route to srcdoc iframes with child-local coordinates, parent outside, and fire dragleave across frames",
  { skip: process.env.OXREACT_GPU_TESTS !== "1", timeout: 60_000 },
  async () => {
    const dir = fs.mkdtempSync(path.join(os.tmpdir(), "ox-ext-drop-iframe-"));
    const webDir = path.join(dir, "web");
    fs.mkdirSync(webDir, { recursive: true });
    fs.writeFileSync(path.join(webDir, "index.html"), IFRAME_DROP_HTML);

    const oxpak = path.join(dir, "drop-iframe.oxpak");
    execFileSync(oxreactBin, ["pack", webDir, "--out", oxpak], { timeout: 20_000 });

    const fileA = path.join(dir, "alpha.txt");
    const fileB = path.join(dir, "beta.txt");
    fs.writeFileSync(fileA, "into child");
    fs.writeFileSync(fileB, "into parent");

    const driver = await OxreactDriver.launch({
      binaryPath: runtimeBin,
      args: [oxpak],
      headless: true,
      width: 420,
      height: 240,
      gpuAdapter: process.env.OXREACT_GPU_ADAPTER || "auto",
    });
    try {
      for (let i = 0; i < 20; i += 1) {
        if (await driver.eval("!!window.__ready")) break;
        await driver.waitForIdle(1);
      }
      await driver.waitForIdle();

      // 1. Drop over child-a (content origin = 130+5+5=140, 30+5+5=40).
      //    Window (185, 90) -> child-local (45, 50).
      await driver.dropHover(185, 90, [fileA]);
      await driver.dropFiles(185, 90, [fileA]);
      await driver.waitForIdle();
      for (let i = 0; i < 10; i += 1) {
        if ((await driver.eval("window.__pendingReads")) === 0) break;
        await driver.waitForIdle(1);
      }
      const childEvents = await driver.eval("window.__events.splice(0)");
      assert.deepEqual(childEvents, [
        { zone: "child-a", type: "dragenter", clientX: 45, clientY: 50 },
        { zone: "child-a", type: "dragover", clientX: 45, clientY: 50 },
        { zone: "child-a", type: "drop", clientX: 45, clientY: 50 },
      ]);

      // 2. Drop over parent outside iframe at window (50, 60).
      await driver.dropHover(50, 60, [fileB]);
      await driver.dropFiles(50, 60, [fileB]);
      await driver.waitForIdle();
      for (let i = 0; i < 10; i += 1) {
        if ((await driver.eval("window.__pendingReads")) === 0) break;
        await driver.waitForIdle(1);
      }
      const parentEvents = await driver.eval("window.__events.splice(0)");
      assert.deepEqual(parentEvents, [
        { zone: "parent", type: "dragenter", clientX: 50, clientY: 60 },
        { zone: "parent", type: "dragover", clientX: 50, clientY: 60 },
        { zone: "parent", type: "drop", clientX: 50, clientY: 60 },
      ]);

      const dropped = await driver.eval("window.__dropped");
      assert.deepEqual(dropped, [
        { zone: "child-a", name: "alpha.txt", text: "into child" },
        { zone: "parent", name: "beta.txt", text: "into parent" },
      ]);

      // 3. Cross-frame hover transitions + window leave:
      //    parent -> child-a -> child-b -> parent -> child-a -> leave window.
      await driver.dropHover(50, 60, [fileA]);
      await driver.dropHover(185, 90, [fileA]);
      await driver.dropHover(310, 70, [fileA]);
      await driver.dropHover(50, 60, [fileA]);
      await driver.dropHover(185, 90, [fileA]);
      await driver.dropLeave(0, 0);
      await driver.waitForIdle();

      const transitions = await driver.eval(
        "window.__events.splice(0).map((e) => `${e.zone}:${e.type}`)",
      );
      assert.deepEqual(transitions, [
        "parent:dragenter",
        "parent:dragover",
        "child-a:dragenter",
        "parent:dragleave",
        "child-a:dragover",
        "child-b:dragenter",
        "child-a:dragleave",
        "child-b:dragover",
        "parent:dragenter",
        "child-b:dragleave",
        "parent:dragover",
        "child-a:dragenter",
        "parent:dragleave",
        "child-a:dragover",
        "child-a:dragleave",
      ]);
    } finally {
      await driver.close();
      fs.rmSync(dir, { recursive: true, force: true });
    }
  },
);
