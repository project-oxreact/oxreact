// SPDX-License-Identifier: MIT
// Tests for OxreactDriver speaking the 8-method NDJSON test-control protocol
// against the mock Unix-socket server.

import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { PNG } from "pngjs";
import { OxreactDriver, controlSocketPath, encodeModifiers, keyToCode } from "./oxreact-driver.mjs";
import { appScrollbarOptions, platformModifiers } from "./driver.mjs";
import { startMockTestControlServer } from "./mock-server.mjs";
import { runCounterScript } from "./scripts/counter.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const mockServerScript = path.join(__dirname, "mock-server.mjs");

test("platformModifiers maps primary to Command on macOS and Control elsewhere", () => {
  assert.deepEqual(platformModifiers({ primary: true, shift: true }, "darwin"), { shift: true, meta: true });
  assert.deepEqual(platformModifiers({ primary: true, shift: true }, "linux"), { shift: true, ctrl: true });
  assert.deepEqual(platformModifiers({ primary: true }, "win32"), { ctrl: true });
  assert.deepEqual(platformModifiers({ ctrl: true }, "darwin"), { ctrl: true });
});

function tempSock(tag) {
  return controlSocketPath(`test-${tag}`);
}

test("headless macOS app comparisons request the same classic gutter in both engines", () => {
  assert.deepEqual(appScrollbarOptions(true, "darwin"), {
    nativeEnv: { OXREACT_TEST_CLASSIC_SCROLLBARS: "1" },
    classicScrollbars: true,
  });
  for (const platform of ["darwin", "linux", "win32"]) {
    for (const headless of [false, true]) {
      if (headless && platform === "darwin") continue;
      assert.deepEqual(appScrollbarOptions(headless, platform), {
        nativeEnv: {},
        classicScrollbars: false,
      });
    }
  }
});

test("OxreactDriver runs the shared counter script over NDJSON Unix socket", async () => {
  const sock = tempSock("counter");
  const screenshotDir = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-driver-shots-"));
  const server = await startMockTestControlServer(sock, { screenshotMode: "base64" });
  const driver = await OxreactDriver.connect({ socketPath: sock });
  try {
    const result = await runCounterScript(driver, { screenshotDir });
    assert.equal(result.finalCount, "0");
    assert.ok(fs.existsSync(result.screenshots["counter-initial"]));
    assert.ok(fs.existsSync(result.screenshots["counter-after-ops"]));
    const png = PNG.sync.read(fs.readFileSync(result.screenshots["counter-after-ops"]));
    assert.equal(png.width, 800);
    assert.equal(png.height, 600);

    const methods = new Set(server.calls.map((c) => c.method));
    assert.ok(methods.has("input.pointer"));
    assert.ok(methods.has("frame.waitIdle"));
    assert.ok(methods.has("frame.screenshot"));
    assert.ok(methods.has("dom.queryRect"));
    assert.ok(methods.has("dom.eval"));
  } finally {
    await driver.close();
    assert.equal(server.state.quit, true);
    await server.close();
    fs.rmSync(screenshotDir, { recursive: true, force: true });
  }
});

test("OxreactDriver covers drag, wheel, type, press, modifiers, and JSON-RPC error propagation", async () => {
  const sock = tempSock("inputs");
  const server = await startMockTestControlServer(sock);
  const driver = await OxreactDriver.connect({ socketPath: sock });
  try {
    await driver.move(10, 20);
    await driver.drag({ x: 0, y: 0 }, { x: 100, y: 50 }, 2);
    await driver.wheel(50, 50, 0, -120, { ctrl: true, shift: true });
    await driver.type("Hi");
    await driver.press("Enter", { meta: true });
    await driver.press("a", { primary: true });

    const wheelCall = server.calls.find((c) => c.method === "input.wheel");
    assert.deepEqual(wheelCall.params, {
      x: 50,
      y: 50,
      dx: 0,
      dy: -120,
      modifiers: encodeModifiers({ ctrl: true, shift: true }),
    });

    const keyCalls = server.calls.filter((c) => c.method === "input.key");
    assert.equal(keyCalls.length, 8); // H down/up, i down/up, Enter down/up, a down/up
    assert.equal(keyCalls[0].params.code, keyToCode("H"));
    assert.equal(keyCalls[0].params.text, "H");
    assert.equal(keyCalls[4].params.key, "Enter");
    assert.equal(keyCalls[4].params.modifiers, encodeModifiers({ meta: true }));
    assert.equal(keyCalls[6].params.modifiers, encodeModifiers(platformModifiers({ primary: true })));
    assert.equal(keyCalls[7].params.modifiers, encodeModifiers(platformModifiers({ primary: true })));

    await assert.rejects(() => driver.request("unknown.method", {}), /Method not found/);
  } finally {
    await driver.close();
    await server.close();
  }
});

test("a request can target a window without changing subsequent requests", async () => {
  const sock = tempSock("windows");
  const server = await startMockTestControlServer(sock);
  const driver = await OxreactDriver.connect({ socketPath: sock });
  try {
    await driver.request("frame.waitIdle", { frames: 0 }, { windowId: "2" });
    await driver.waitForIdle(0);
    assert.deepEqual(server.calls.map(call => call.windowId), ["2", undefined]);
  } finally {
    await driver.close();
    await server.close();
  }
});

test("OxreactDriver.contextClick presses and releases the secondary button", async () => {
  const sock = tempSock("context");
  const server = await startMockTestControlServer(sock);
  const driver = await OxreactDriver.connect({ socketPath: sock });
  try {
    await driver.contextClick({ x: 40, y: 30 });
    const pointerCalls = server.calls.filter((c) => c.method === "input.pointer").map((c) => c.params);
    assert.deepEqual(pointerCalls, [
      { kind: "down", x: 40, y: 30, button: 2, buttons: 2, modifiers: 0, pointerId: 1, clickCount: 1 },
      { kind: "up", x: 40, y: 30, button: 2, buttons: 0, modifiers: 0, pointerId: 1, clickCount: 1 },
    ]);
  } finally {
    await driver.close();
    await server.close();
  }
});

test("OxreactDriver drop helpers send input.drop hover, drop, and leave calls", async () => {
  const sock = tempSock("drop");
  const server = await startMockTestControlServer(sock);
  const driver = await OxreactDriver.connect({ socketPath: sock });
  try {
    await driver.dropHover(25, 35, ["/tmp/a.txt"]);
    await driver.dropFiles(25, 35, ["/tmp/a.txt", "/tmp/b.png"]);
    await driver.dropLeave(10, 15);
    const dropCalls = server.calls.filter((c) => c.method === "input.drop").map((c) => c.params);
    assert.deepEqual(dropCalls, [
      { kind: "hover", x: 25, y: 35, paths: ["/tmp/a.txt"] },
      { kind: "drop", x: 25, y: 35, paths: ["/tmp/a.txt", "/tmp/b.png"] },
      { kind: "leave", x: 10, y: 15 },
    ]);
  } finally {
    await driver.close();
    await server.close();
  }
});

test("OxreactDriver.launch spawns a process with --test-control and shuts down on app.quit", async () => {
  const screenshotDir = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-driver-spawn-"));
  const driver = await OxreactDriver.launch({
    binaryPath: process.execPath,
    args: [mockServerScript],
    width: 640,
    height: 480,
    headless: true,
    timeoutMs: 10_000,
  });
  try {
    const frameId = await driver.waitForIdle(3);
    assert.equal(frameId, 3);
    assert.ok(driver._xdgDataHome && fs.existsSync(driver._xdgDataHome));
    const xdgPath = driver._xdgDataHome;
    const outPath = path.join(screenshotDir, "spawned.png");
    const pngBuf = await driver.screenshot(outPath);
    const decoded = PNG.sync.read(pngBuf);
    assert.equal(decoded.width, 640);
    assert.equal(decoded.height, 480);
    await driver.close();
    assert.equal(fs.existsSync(xdgPath), false, "temporary XDG_DATA_HOME must be removed on close");
  } finally {
    await driver.close();
    fs.rmSync(screenshotDir, { recursive: true, force: true });
  }
});

test("controlSocketPath names a pipe on Windows and keeps Unix sockets within sun_path", () => {
  const first = controlSocketPath("unit");
  assert.notEqual(first, controlSocketPath("unit"));
  if (process.platform === "win32") {
    assert.match(first, /^\\\\\.\\pipe\\oxreact-unit-\d+-[0-9a-f]{8}$/);
  } else {
    const expectedDir = process.platform === "darwin" ? "/tmp" : os.tmpdir();
    assert.equal(path.dirname(first), expectedDir);
    assert.match(path.basename(first), /^oxreact-unit-\d+-[0-9a-f]{8}\.sock$/);
    assert.ok(Buffer.byteLength(first) < 104, `socket path must fit macOS sun_path: ${first}`);
  }

  // Platform-explicit checks independent of the host OS.
  const win = controlSocketPath("unit", { platform: "win32" });
  assert.match(win, /^\\\\\.\\pipe\\oxreact-unit-\d+-[0-9a-f]{8}$/);

  const macDeepTmp = "/var/folders/ab/cdefghijklmnopqrstuvwxyz012345/T";
  const mac = controlSocketPath("unit", { platform: "darwin", tmpDir: macDeepTmp });
  assert.equal(path.posix.dirname(mac), "/tmp");
  assert.ok(Buffer.byteLength(mac) < 104);

  const macLongTag = controlSocketPath("x".repeat(120), { platform: "darwin", tmpDir: macDeepTmp });
  assert.equal(path.posix.dirname(macLongTag), "/tmp");
  assert.ok(Buffer.byteLength(macLongTag) < 104);

  const linuxDeepTmp = "/very/deep/" + "nested/".repeat(14) + "tmp";
  const linuxFallback = controlSocketPath("unit", { platform: "linux", tmpDir: linuxDeepTmp });
  assert.equal(path.posix.dirname(linuxFallback), "/tmp");
  assert.ok(Buffer.byteLength(linuxFallback) < 104);

  const linuxShort = controlSocketPath("unit", { platform: "linux", tmpDir: "/tmp" });
  assert.equal(path.posix.dirname(linuxShort), "/tmp");
});
