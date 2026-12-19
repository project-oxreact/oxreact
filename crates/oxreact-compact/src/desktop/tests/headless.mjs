// SPDX-License-Identifier: MIT
// Replay the two long software-adapter cases from tests/aot/packaged.mjs.
// Usage inside a timeout: node headless.mjs COMPACT FIXTURES B|C OUTPUT
// FIXTURES is a trusted comparison directory from scripts/aot/fixtures.mjs.
import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import { once } from "node:events";
import fs from "node:fs";
import path from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { PNG } from "pngjs";
import { OxreactDriver } from "../../../../../tests/compat/src/oxreact-driver.mjs";

const [binaryPath, fixtures, variant, out] = process.argv.slice(2);
assert.ok(["B", "C"].includes(variant));
const work = fs.mkdtempSync(path.resolve(out, `headless-${variant}-`));
console.log(work);
const env = { ...process.env, XDG_DATA_HOME: path.join(work, "data"), OXREACT_COMPACT_WORKERS: "1" };
const warp = process.platform === "win32" && env.OXREACT_GPU_BACKEND === "dx12";
if (warp) env.OXREACT_GPU_LOG = "1";
const pack = name => path.resolve(fixtures, name, variant, name + ".oxpak");
const adapter = process.platform === "darwin" ? [] : ["--gpu-adapter", "software"];
const timeout = process.platform === "win32" ? 300_000 : 45_000;
const status = [];

function trace(name, id, steps) {
  const image = path.join(work, id + ".png");
  const tracePath = path.join(work, id + ".json");
  fs.writeFileSync(tracePath, JSON.stringify([...steps, { screenshot: image }]));
  if (warp) console.log(`WARP ${variant} ${name}/${id} starting (limit ${timeout} ms)`);
  const start = performance.now();
  const result = spawnSync(binaryPath, [...adapter, "--pack", pack(name), "--width", "800", "--height", "600", "--trace", tracePath],
    { timeout, env, encoding: "utf8" });
  fs.writeFileSync(path.join(work, id + ".log"), result.stderr);
  if (warp) {
    for (const line of result.stderr.split(/\r?\n/)) {
      if (line.startsWith("oxreact-gpu:")) console.log(`WARP ${variant} ${id} ${line}`);
    }
  }
  assert.equal(result.status, 0, String(result.error ?? result.stderr));
  const output = JSON.parse(result.stdout.trim().split("\n").at(-1));
  assert.equal(output.bytecodeManifest, variant === "C");
  assert.equal(output.shutdown, true);
  const { width, height } = PNG.sync.read(fs.readFileSync(image));
  assert.deepEqual([width, height], [800, 600]);
  status.push({ id, ms: Math.round(performance.now() - start), results: output.results });
  console.log(status.at(-1));
  return output.results;
}

assert.deepEqual(trace("workbench", "diff", [
  {wait: 1000}, {eval: "document.querySelectorAll('.monaco-editor').length > 0"},
  {eval: "Array.from(document.querySelectorAll('button')).find(b=>b.textContent.includes('Compare with saved')).click()"},
  {wait: 1200}, {wait: 600},
  {eval: "window.__workbench.diff()?.computed && window.__workbench.terminal()?.pendingWrites === 0 && document.fonts.status === 'loaded'"},
  {eval: "document.querySelectorAll('.monaco-diff-editor').length"},
]), [null, true, null, null, null, true, 1, null]);

assert.equal(trace("excalidraw", "welcome", [
  {wait: 1000}, {wait: 600}, {wait: 600},
  {eval: "!!document.querySelector('[data-testid=toolbar-rectangle]') && document.fonts.status === 'loaded'"},
])[3], true);
const shapes = {eval: "JSON.parse(localStorage.getItem('excalidraw') || '[]').map(e=>[e.type,e.x,e.y,e.width,e.height])"};
const expected = [["rectangle", 300, 195, 250, 180]];
assert.deepEqual(trace("excalidraw", "draw", [
  {wait: 400}, {click: "[data-testid=toolbar-rectangle]"},
  {drag: [[300,195],[320,215],[440,295],[550,375]]}, {wait: 1100}, shapes,
])[4], expected);
assert.deepEqual(trace("excalidraw", "reopen", [{wait: 800}, shapes])[1], expected);

// No more requests arrive until after the callback should have run.
// A timer followed by rAF must wake the renderer without a controller tick.
const driver = await OxreactDriver.launch({
  binaryPath, args: [...adapter, "--pack", pack("counter")], stdioControl: true,
  headless: true, width: 800, height: 600, env, timeoutMs: timeout,
});
try {
  await driver.eval("((window.done=false),setTimeout(()=>requestAnimationFrame(()=>window.done=true),50),true)");
  await delay(500);
  assert.equal(await driver.eval("window.done"), true);
  const before = await driver.nextPresented();
  await driver.waitForIdle(3);
  const after = await driver.nextPresented();
  assert.ok(after.frameId > before.frameId);
  assert.ok(after.presentedAtMs > before.presentedAtMs);
  // An idle counter has neither animation nor timers. Only our explicit
  // nextPresented should advance the document during this interval.
  await delay(500);
  assert.equal((await driver.nextPresented()).frameId, after.frameId + 1);
  const gpu = (await driver.request("memory.sample")).gpu;
  assert.ok(gpu.adapter);
  if (warp) {
    console.log(`WARP ${variant} controller: ${gpu.backend} ${gpu.deviceType} ${gpu.adapter}`);
    assert.equal(gpu.backend, "Dx12");
    assert.equal(gpu.deviceType, "Cpu");
  }
  assert.equal(PNG.sync.read(await driver.screenshot()).width, 800);
} finally {
  await driver.close();
}
assert.equal(driver._child.exitCode, 0, driver.stderrText());
const eof = spawn(binaryPath, [...adapter, "--pack", pack("counter"), "--headless", "--test-control", "-"],
  { stdio: ["pipe", "ignore", "inherit"], env, timeout });
eof.stdin.end();
assert.deepEqual(await once(eof, "close"), [0, null]);
fs.writeFileSync(path.join(work, "results.json"), JSON.stringify(status, null, 2));
console.log("controller timer, rAF, presentation, idle, screenshot, quit and EOF passed");
