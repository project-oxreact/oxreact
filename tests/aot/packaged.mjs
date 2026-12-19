// SPDX-License-Identifier: MIT
// Smoke-test actual packaged executables built by scripts/aot/fixtures.mjs
// with --developer-hooks. Only pass a trusted local build directory.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { createHash } from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { PNG } from "pngjs";
import { OxreactDriver } from "../compat/src/oxreact-driver.mjs";

function pixels(a, b) {
  const [left, right] = [a, b].map(file => PNG.sync.read(fs.readFileSync(file)));
  assert.deepEqual([left.width, left.height], [right.width, right.height]);
  let different = 0;
  for (let i = 0; i < left.data.length; i += 4) {
    for (let c = i; c < i + 4; c++) {
      if (Math.abs(left.data[c] - right.data[c]) > 8) { different++; break; }
    }
  }
  return different / (left.width * left.height);
}

function script(name, image) {
  const steps = [{ wait: 1000 }];
  if (name === "counter") {
    steps.push({ click: "[data-testid=inc]" }, { click: "[data-testid=inc]" },
      { eval: "document.querySelector('[data-testid=count]').textContent" });
  } else if (name === "workbench") {
    steps.push({ eval: "document.querySelectorAll('.monaco-editor').length > 0" },
      { eval: "Array.from(document.querySelectorAll('button')).find(b=>b.textContent.includes('Compare with saved')).click()" },
      { wait: 1200 }, { wait: 600 },
      { eval: "window.__workbench.diff()?.computed && window.__workbench.terminal()?.pendingWrites === 0 && document.fonts.status === 'loaded'" },
      { eval: "document.querySelectorAll('.monaco-diff-editor').length" });
  } else if (name === "excalidraw") {
    // Let the app finish its initial resource loads before comparing the
    // welcome screen. Both engines must present the toolbar and loaded fonts.
    steps.push({ wait: 600 }, { wait: 600 },
      { eval: "!!document.querySelector('[data-testid=toolbar-rectangle]') && document.fonts.status === 'loaded'" });
  } else {
    steps.push({ eval: "document.body.innerText.slice(0,100)" });
  }
  steps.push({ screenshot: image });
  return steps;
}

// Windows CI renders with the software adapter. Bound its slow frames
// independently of the startup and latency budgets in the benchmark.
const windows = process.platform === "win32";

async function reference(binaryPath, env, steps) {
  // The reference can queue behind two WARP submissions and its 12 s
  // reply budget. Let the host report which operation exceeded its bound.
  const timeoutMs = windows ? 270_000 : 30_000;
  const d = await OxreactDriver.launch({ binaryPath, env, width: 800, height: 600, timeoutMs });
  try {
    const data = [];
    for (const s of steps) {
      if (s.wait) await delay(s.wait);
      if (s.click) await d.click(s.click);
      if (s.eval) data.push((await d.eval(s.eval)) ?? null);
      if (s.screenshot) {
        await d.nextPresented();
        await d.screenshot(s.screenshot);
      }
    }
    return data;
  } finally { await d.close(); }
}

function compact(row, env, steps, trace) {
  fs.writeFileSync(trace, JSON.stringify(steps, null, 2));
  const stdout = execFileSync(row.binary, ["--width", "800", "--height", "600", "--trace", trace],
    { env: { ...process.env, ...env }, timeout: windows ? 300_000 : 45_000, encoding: "utf8", stdio: ["ignore", "pipe", "inherit"] });
  const result = JSON.parse(stdout.trim().split("\n").at(-1));
  assert.equal(result.shutdown, true);
  assert.equal(result.engine, "quickjs-ng");
  assert.equal(result.bytecodeManifest, row.compiled);
  return result.results.filter((_, i) => steps[i].eval);
}

function drawing(row, env, prefix) {
  // Persistence is tested with a second process, not a second read from
  // the same realm. Use an isolated storage root for each app and variant.
  const shapes = "JSON.parse(localStorage.getItem('excalidraw') || '[]').map(e=>e.type)";
  const draw = [{wait: 400}, {click: "[data-testid=toolbar-rectangle]"},
    {drag: [[300,195],[320,215],[440,295],[550,375]]}, {wait: 1100},
    {eval: shapes}, {screenshot: prefix + "-draw.png"}];
  const reopen = [{wait: 800}, {eval: shapes}, {screenshot: prefix + "-reopen.png"}];
  for (const [key, steps] of [["draw", draw], ["reopen", reopen]]) {
    assert.deepEqual(compact(row, env, steps, prefix + "-" + key + ".json"), [["rectangle"]]);
  }
}

export async function run(dir) {
  // Both storage backends honor an absolute XDG_DATA_HOME override on
  // all three platforms. Never fall through to the user's data directory.
  dir = path.resolve(dir);
  const rows = JSON.parse(fs.readFileSync(path.join(dir, "fixtures.json")));
  const out = fs.mkdtempSync(path.join(dir, "smoke-"));
  const results = [];
  for (const name of ["shell","counter","virtual-list","shadcn","workbench","excalidraw"]) {
    let referenceImage, expected, input;
    for (const variant of ["A","B","C"]) {
      const row = rows.find(x => x.name === name && x.variant === variant);
      const prefix = path.join(out, name + "-" + variant);
      const image = prefix + ".png";
      const env = { XDG_DATA_HOME: prefix + "-data", OXREACT_COMPACT_WORKERS: "1" };
      const result = {name,variant};
      try {
        assert(row?.hooks && row.input && !row.error, "missing packaged fixture with developer hooks");
        const hash = createHash("sha256").update(fs.readFileSync(row.binary)).digest("hex");
        assert.equal(hash, row.executableSha256);
        if (process.platform === "darwin") {
          const resource = path.resolve(path.dirname(row.binary), "../Resources/app.oxpak");
          assert.equal(row.bundlePack, resource);
          assert.equal(createHash("sha256").update(fs.readFileSync(resource)).digest("hex"), row.packSha256);
        }
        input ??= row.input;
        assert.equal(row.input, input);
        result.sha256 = hash;
        const steps = script(name, image);
        if (variant === "A") {
          expected = await reference(row.binary, env, steps);
          referenceImage = image;
          if (name === "counter") assert.deepEqual(expected, ["2"]);
          if (name === "workbench") assert.deepEqual(expected, [true, null, true, 1]);
          if (name === "excalidraw") assert.deepEqual(expected, [true]);
        } else {
          const observed = compact(row, env, steps, prefix + ".json");
          if (name === "excalidraw") {
            drawing(row, env, prefix);
            result.reopened = true;
          }
          assert.deepEqual(observed, expected);
          result.diffRatio = pixels(referenceImage, image);
          assert(result.diffRatio <= 0.005, "screenshot exceeds 0.5% tolerance");
        }
        result.passed = true;
      } catch (e) {
        result.passed = false;
        result.error = e.message.slice(0, 500);
      }
      results.push(result);
      console.log(name, variant, result.passed, result.diffRatio ?? "", result.error ?? "");
      fs.writeFileSync(path.join(out, "report.json"), JSON.stringify(results, null, 2) + "\n");
    }
  }
  console.log(out);
  if (results.some(r => !r.passed)) process.exitCode = 1;
  return out;
}
if (import.meta.main) await run(path.resolve(process.argv[2]));
