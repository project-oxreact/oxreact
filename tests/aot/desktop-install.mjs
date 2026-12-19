// SPDX-License-Identifier: MIT
// Exercise the native installer with disposable offline artifacts. NSIS
// also creates per-user registry entries and shortcuts on a disposable runner.
import { randomUUID } from "node:crypto";
import { resolveBuiltApp } from "../../scripts/aot/release-fixtures.mjs";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileDigest, hostTargetString, verifySignedManifest } from "../../scripts/aot/release-lib.mjs";

const windows = process.platform === "win32";
const mac = process.platform === "darwin";
const kind = {linux:"AppImage", win32:"Nsis", darwin:"Dmg"}[process.platform];
assert.ok(kind);
if (windows) assert.equal(process.env.GITHUB_ACTIONS, "true", "NSIS requires a disposable CI runner");
const [cli, compact, web, out] = process.argv.slice(2).map(arg => path.resolve(arg));
assert.ok(out, "usage: node tests/aot/desktop-install.mjs CLI COMPACT COUNTER_DIST OUT.json");
const dir = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-install-"));
const app = "org.oxreact.preview.counter" + randomUUID().replaceAll("-", "");
const suffix = windows ? ".exe" : mac ? ".dmg" : ".AppImage";
const bundle = path.join(dir, "Counter.app");
const winDir = windows ? path.join(process.env.LOCALAPPDATA,"Programs",app,"current") : null;
if (windows) assert.ok(!fs.existsSync(path.dirname(winDir)));
const target = hostTargetString();
const templateSha256 = fileDigest(compact).sha256;
const active = windows ? path.join(winDir,"app.exe") : path.join(dir, "Counter.AppImage");
const key = path.join(dir, "test.key");
const pub = path.join(dir, "test.pub");
const env = {
  ...process.env, OXREACT_COMPACT_BIN: compact, XDG_DATA_HOME: path.join(dir, "data"),
  XDG_CACHE_HOME: path.join(dir, "cache"), OXREACT_AOT_DIR: path.join(dir, "build"),
};
delete env.OXREACT_COMPACT_CATALOG;
function run(bin, ...args) {
  return execFileSync(bin, args, { cwd: dir, env, encoding: "utf8", timeout: 100_000 });
}
function json(file) {
  return JSON.parse(fs.readFileSync(file, "utf8"));
}
function build(version) {
  const project = path.join(dir, version);
  const dist = path.join(project, "dist");
  fs.cpSync(web, dist, {recursive:true});
  const html = path.join(dist,"index.html");
  fs.writeFileSync(html, fs.readFileSync(html,"utf8")
    .replace("</head>", `<meta name="version" content="${version}"></head>`));
  fs.writeFileSync(path.join(project,"oxreact.config.json"),
    JSON.stringify({name:"counter",distribution:{identifier:app,version}}));
  const output = path.join(project,"output",windows ? "counter.exe" : "counter");
  const buildArgs = ["build",project,"--skip-app-build","--dist",dist,"--runtime","compact",
    "--developer-hooks","--out",output];
  const plan = JSON.parse(run(cli,...buildArgs,"--dry-run"));
  assert.equal(plan.kind,kind);
  const image = plan.path;
  run(cli,...buildArgs);
  const built = resolveBuiltApp(output);
  const fragment = path.join(project,"signature.json");
  const manifest = path.join(project,"latest.json");
  const url = `https://updates.invalid/${version}/Counter${suffix}`;
  run(cli,"update","sign",image,"--app",app,"--version",version,"--target",target,"--key",key,"--out",fragment);
  run(cli,"update","manifest","--version",version,"--entry",url+"="+fragment,"--out",manifest);
  return {version,image,manifest:json(manifest),url,sha256:fileDigest(image).sha256,
    imageBytes:fs.statSync(image).size, executableBytes:fs.statSync(built.executable).size,
    executableHash:fileDigest(built.executable).sha256, packHash:built.pack && fileDigest(built.pack).sha256};
}

function installDiskImage(image) {
  run("hdiutil","verify",image);
  const mount = path.join(dir,"mount");
  fs.mkdirSync(mount,{recursive:true});
  run("hdiutil","attach","-readonly","-nobrowse","-noautoopen","-mountpoint",mount,image);
  const staged = path.join(dir,"Next.app");
  try {
    const apps = fs.readdirSync(mount).filter(file => file.endsWith(".app"));
    assert.equal(apps.length,1);
    const source = path.join(mount,apps[0]);
    assert.ok(fs.lstatSync(source).isDirectory());
    run("ditto",source,staged);
    run("codesign","--verify","--strict","--deep",staged);
  } finally {
    run("hdiutil","detach",mount);
  }
  const backup = path.join(dir,"Previous.app");
  if (fs.existsSync(bundle)) fs.renameSync(bundle,backup);
  try {
    fs.renameSync(staged,bundle);
  } catch (error) {
    if (fs.existsSync(backup)) fs.renameSync(backup,bundle);
    throw error;
  }
  fs.rmSync(backup,{force:true,recursive:true});
}

function uninstall() {
  if (windows) {
    const uninstaller = path.join(winDir,"uninstall.exe");
    if (!fs.existsSync(uninstaller)) return;
    run(uninstaller,"/S");
    const until = Date.now()+30_000;
    while ((fs.existsSync(active) || fs.existsSync(uninstaller)) && Date.now()<until) {
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)),0,0,150);
    }
    assert.ok(!fs.existsSync(active) && !fs.existsSync(uninstaller));
  } else fs.rmSync(mac ? bundle : active,{recursive:true,force:true});
}

function install(release, download = release.image) {
  const stage = path.join(dir,"download"+suffix);
  fs.copyFileSync(download,stage,fs.constants.COPYFILE_EXCL);
  try {
    verifySignedManifest({publicKey:fs.readFileSync(pub,"utf8"), manifest:release.manifest,
      artifactFile:stage,app,version:release.version,target,expectedUrl:release.url});
    fs.chmodSync(stage,0o700);
    if (mac) installDiskImage(stage);
    else if (windows) run(stage,"/S");
    else fs.renameSync(stage,active);
  } finally {
    fs.rmSync(stage,{force:true});
  }
}
const launches = [];
function launch(release) {
  const trace = path.join(dir,"steps.json");
  fs.writeFileSync(trace,JSON.stringify([
    {wait:200},{click:"[data-testid=inc]"},{wait:50},
    {eval:`[document.querySelector('meta[name=version]').content,
      document.querySelector('[data-testid=count]').textContent,localStorage.getItem('note')]`},
    {eval:"localStorage.setItem('note','preserved')"},
  ]));
  const installed = resolveBuiltApp(mac ? bundle : active);
  const appImage = kind === "AppImage";
  assert.equal(fileDigest(installed.executable).sha256,appImage ? release.sha256 : release.executableHash);
  if (mac) assert.equal(fileDigest(installed.pack).sha256,release.packHash);
  const args = appImage ? ["--appimage-extract-and-run"] : [];
  const result = JSON.parse(run(installed.executable,...args,"--headless","--trace",trace));
  assert.equal(result.shutdown,true);
  assert.equal(result.engine,"quickjs-ng");
  assert.equal(result.bytecodeManifest,true);
  assert.deepEqual(result.results[3],[release.version,"1",launches.length ? "preserved" : null]);
  launches.push(release.version);
}

try {
  run(cli,"update","keygen","--out",key,"--pub-out",pub,"--force");
  const previous = build("1.0.0");
  const next = build("1.1.0");
  assert.notEqual(previous.sha256,next.sha256);
  install(previous);
  launch(previous);
  const damaged = path.join(dir,"damaged.AppImage");
  fs.copyFileSync(next.image,damaged);
  fs.truncateSync(damaged,next.imageBytes - 1);
  assert.throws(() => install(next,damaged),/size|digest|sha256/i);
  launch(previous);
  install(next);
  launch(next);
  install(previous);
  launch(previous);
  uninstall();
  install(previous);
  launch(previous);
  assert.equal(fileDigest(compact).sha256, templateSha256);
  const report = {schema:1, target, templateSha256, ephemeralOnly:true, developerHooks:true, offline:true,
    kind, method:mac ? "verified DMG mount and bundle copy" : windows ?
      "per-user NSIS silent setup" : "AppImage extract-and-run with verified local file replacement",
    releases:[previous,next].map(({version,sha256,imageBytes,executableBytes}) =>
      ({version,sha256,imageBytes,executableBytes})),
    launches, damagedUpdateRejected:true, storagePreserved:true};
  fs.mkdirSync(path.dirname(out),{recursive:true});
  fs.writeFileSync(out,JSON.stringify(report,null,2)+"\n");
  console.log("Verified",kind,"install, failed update, upgrade, rollback and reinstall", launches);
} finally {
  try { uninstall(); } finally { fs.rmSync(dir,{recursive:true,force:true}); }
}
