// SPDX-License-Identifier: MIT
// Read-only with respect to all fixtures and references. Only the native
// matrix lane is authoritative. Host Chromium is a separate diagnostic.
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
import { createHash } from "node:crypto";

const [step, work, output] = process.argv.slice(2);
const load = name => import(pathToFileURL(path.resolve(name)).href);
const { buildDir, buildWithYarn, assertSubmoduleClean, repoRoot } = await load("tests/excalidraw/src/build.mjs");
const { canonicalScenes, fixturesDir } = await load("tests/excalidraw/src/fixtures.mjs");
const { expectedDir, SCREENSHOT_TOLERANCE } = await load("tests/excalidraw/src/scenes.mjs");
const { comparePngBuffers } = await load("tests/reftests/src/compare.mjs");
const scenes = canonicalScenes();
if (scenes.length !== 10) throw new Error("expected ten canonical scenes");
const dest = (...p) => path.resolve(output, ...p);
const file = (dir,id) => path.join(dir, id + ".png");
const json = (name, data) => fs.writeFileSync(dest(name+".json"), JSON.stringify(data,null,2)+"\n");
const fixture = id => path.join(fixturesDir, id+".excalidraw");
const hash = bytes => createHash("sha256").update(bytes).digest("hex");

if (step === "prepare") {
  assertSubmoduleClean();
  if (!fs.existsSync(path.join(buildDir,"index.html"))) buildWithYarn();
  assertSubmoduleClean();
  fs.mkdirSync(dest("reference"));
  for (const {id} of scenes) {
    fs.accessSync(fixture(id));
    fs.copyFileSync(file(expectedDir,id),file(dest("reference"),id));
  }
  json("inputs", {platform:process.platform, arch:process.arch, tolerance:SCREENSHOT_TOLERANCE,
    app:hash(fs.readFileSync(path.join(buildDir,"index.html"))),
    scenes:scenes.map(({id})=>({id,fixture:hash(fs.readFileSync(fixture(id))),reference:hash(fs.readFileSync(file(expectedDir,id)))}))});
} else if (step === "native") {
  const { parseMatrixArgs, verifyMatrixRuntime } = await load("scripts/aot/matrix.mjs");
  const { runExcalidrawLane } = await load("scripts/aot/matrix-lanes.mjs");
  const exe = process.platform === "win32" ? ".exe" : "";
  const opts = parseMatrixArgs(["run","--preset","m8","--lanes","excalidraw","--runtime-kind","compact","--variant","C",
    "--runtime","target/dist/oxreact-compact"+exe,"--v8-runtime","target/dist/oxreact-runtime"+exe,
    "--oxreact-bin","target/dist/oxreact"+exe,"--out",work,"--timeout-ms","900000"]);
  const preflight = await verifyMatrixRuntime(opts);
  json("preflight",preflight);
  if (!preflight.pass) throw new Error("runtime preflight failed, see preflight.json");
  const lane = await runExcalidrawLane({...opts,runtimeVerification:preflight.runtime.verification,
    runE2e:opts.excalidrawE2e,runScenes:opts.excalidrawScenes,timeoutMs:opts.buildTimeoutMs});
  json("lane",lane);
  console.log(lane.status,lane.e2e?.status,lane.scenes?.passed,lane.firstDivergence);
  if (lane.status!=="passing" || lane.e2e?.status!=="passing" || lane.scenes?.passed!==10) process.exitCode=1;
} else if (step === "chromium") {
  const { ChromiumExcalidraw, sleep } = await load("tests/excalidraw/src/flow/drivers.mjs");
  const { waitForScene, elementTypes } = await load("tests/excalidraw/src/flow/state.mjs");
  const { scratchTempDir } = await load("tests/excalidraw/src/platform.mjs");
  fs.mkdirSync(dest("chromium"));
  const rows=[];
  // Same launch/open/wait sequence as renderScenes(check=true), scratch path only.
  for (const {id,data} of scenes) {
    const profile=scratchTempDir(repoRoot,"visual-control-");
    let driver;
    try {
      driver=await ChromiumExcalidraw.launch({buildDir,userDataDir:profile});
      await driver.openFile(fixture(id));
      await waitForScene(driver,state=>elementTypes(state).length===data.elements.length,
        {label:id,timeoutMs:120000});
      await sleep(600);
      await driver.screenshot(file(dest("chromium"),id));
      rows.push({id,ok:true});
    } catch(error) {
      rows.push({id,error:String(error)});process.exitCode=1;
    } finally {
      await driver?.close().catch(()=>{});
      fs.rmSync(profile,{recursive:true,force:true});
      json("chromium",rows);
    }
  }
} else if (step === "compare") {
  const rows=[];
  for (const [label,left,right] of [
    ["gate","reference","scenes"],["host","chromium","scenes"],["browser","reference","chromium"]]) {
    fs.mkdirSync(dest(label+"-diff"));
    for (const {id} of scenes) {
      try {
        const a=fs.readFileSync(file(dest(left),id)), b=fs.readFileSync(file(dest(right),id));
        const {diffPng,...metrics}=comparePngBuffers(a,b,{...SCREENSHOT_TOLERANCE,generateDiff:true});
        if (diffPng) fs.writeFileSync(file(dest(label+"-diff"),id),diffPng);
        rows.push({label,id,left,right,hashes:[hash(a),hash(b)],...metrics});
        console.log(label,id,metrics.diffPixels,metrics.pass);
        if (label==="gate" && !metrics.pass) process.exitCode=1;
      } catch(error) {
        rows.push({label,id,error:String(error)});process.exitCode=1;
      }
    }
  }
  json("comparisons",rows);
} else throw new Error("expected prepare, native, chromium or compare");
