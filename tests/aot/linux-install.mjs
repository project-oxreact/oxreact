// SPDX-License-Identifier: MIT
// Exercise actual AppImage packaging and a disposable offline installation.
// Nothing is published. Only the temporary installation directory is modified.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileDigest, hostTargetString, verifySignedManifest } from "../../scripts/aot/release-lib.mjs";

assert.equal(process.platform, "linux");
const [cli, compact, web, out] = process.argv.slice(2).map(arg => path.resolve(arg));
assert.ok(out, "usage: node tests/aot/linux-install.mjs CLI COMPACT COUNTER_DIST OUT.json");
const dir = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-appimage-"));
const app = "org.oxreact.preview.counter";
const target = hostTargetString();
const active = path.join(dir, "Counter.AppImage");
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
  const output = path.join(project,"output","counter");
  const buildArgs = ["build",project,"--skip-app-build","--dist",dist,"--runtime","compact",
    "--developer-hooks","--out",output];
  const plan = JSON.parse(run(cli,...buildArgs,"--dry-run"));
  assert.equal(plan.kind,"AppImage");
  const image = plan.path;
  run(cli,...buildArgs);
  const fragment = path.join(project,"signature.json");
  const manifest = path.join(project,"latest.json");
  const url = `https://updates.invalid/${version}/Counter.AppImage`;
  run(cli,"update","sign",image,"--app",app,"--version",version,"--target",target,"--key",key,"--out",fragment);
  run(cli,"update","manifest","--version",version,"--entry",url+"="+fragment,"--out",manifest);
  return {version,image,manifest:json(manifest),url,sha256:fileDigest(image).sha256,
    imageBytes:fs.statSync(image).size, executableBytes:fs.statSync(output).size};
}

function install(release, download = release.image) {
  const stage = path.join(dir,"download.AppImage");
  fs.copyFileSync(download,stage,fs.constants.COPYFILE_EXCL);
  try {
    verifySignedManifest({publicKey:fs.readFileSync(pub,"utf8"), manifest:release.manifest,
      artifactFile:stage,app,version:release.version,target,expectedUrl:release.url});
    fs.chmodSync(stage,0o700);
    fs.renameSync(stage,active);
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
  assert.equal(fileDigest(active).sha256,release.sha256);
  const result = JSON.parse(run(active,"--appimage-extract-and-run","--headless","--trace",trace));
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
  fs.unlinkSync(active);
  install(previous);
  launch(previous);
  const report = {schema:1, target, ephemeralOnly:true, developerHooks:true, offline:true,
    method:"AppImage extract-and-run with verified local file replacement",
    releases:[previous,next].map(({version,sha256,imageBytes,executableBytes}) =>
      ({version,sha256,imageBytes,executableBytes})),
    launches, damagedUpdateRejected:true, storagePreserved:true};
  fs.mkdirSync(path.dirname(out),{recursive:true});
  fs.writeFileSync(out,JSON.stringify(report,null,2)+"\n");
  console.log("Verified AppImage install, failed update, upgrade, rollback and reinstall", launches);
} finally {
  fs.rmSync(dir,{recursive:true,force:true});
}
