// SPDX-License-Identifier: MIT
// Use trusted local binaries only. Node, ldd and Bubblewrap run on the host.
// Neither namespace sees the checkout, host home, network or toolchain.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileDigest } from "../../scripts/aot/release-lib.mjs";

assert.equal(process.platform, "linux");
assert.equal(process.arch, "x64");
const [cli, template, web, output] = process.argv.slice(2).map(name => path.resolve(name));
assert.ok(output, "usage: node tests/aot/isolated-linux.mjs CLI COMPACT COUNTER_DIST REPORT");
const dir = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-isolated-"));
const run = (command, args) => execFileSync(command, args, {
  encoding: "utf8", timeout: 60_000, maxBuffer: 4 << 20,
  env: { PATH: process.env.PATH, LC_ALL: "C" },
});
function identify(source) {
  const {size, sha256} = fileDigest(source);
  return {size, sha256};
}
const file = (source, target) => ["--ro-bind", fs.realpathSync(source), target];
const allowed = /^(ld-linux-x86-64|lib(c|m|gcc_s|fontconfig|freetype|expat|z|bz2|png16|brotlidec|brotlicommon|uuid))\.so(\.\d+)*$/;
function dependencies(binaries) {
  const libraries = new Map();
  for (const binary of binaries) {
    for (const raw of run("ldd", [binary]).trim().split("\n")) {
      const line = raw.trim();
      if (line.startsWith("linux-vdso.so.")) continue;
      const match = line.match(/^(?:(\S+) => )?(\/\S+) \(0x[\da-f]+\)$/i);
      assert.ok(match, "unresolved dependency: " + line);
      const [, soname, source] = match;
      const name = path.basename(soname ?? source);
      assert.match(name, allowed);
      const destination = !soname || soname.startsWith("/") ? (soname ?? source) : "/lib/" + name;
      assert.ok(!libraries.has(destination) || libraries.get(destination) === source);
      libraries.set(destination, source);
    }
  }
  return libraries;
}
function sandbox(libraries, mounts, command) {
  return run("bwrap", [
    "--unshare-all", "--die-with-parent", "--new-session", "--clearenv",
    "--setenv", "LD_LIBRARY_PATH", "/lib", "--setenv", "HOME", "/home/test",
    "--setenv", "OXREACT_AOT_DIR", "/tmp/build", "--setenv", "XDG_DATA_HOME", "/tmp/data",
    "--proc", "/proc", "--dev", "/dev", "--tmpfs", "/tmp", "--dir", "/home/test",
    ...Array.from(libraries, ([target, source]) => file(source, target)).flat(),
    ...mounts, "--chdir", "/tmp", "--", ...command,
  ]);
}
const describe = libraries => Array.from(libraries, ([name, source]) => ({
  name, sha256: fileDigest(source).sha256,
}));
try {
  const inputs = dependencies([cli, template]);
  const runtime = dependencies([template]);
  const font = run("fc-match", ["-f", "%{file}", "Liberation Sans"]).trim();
  const config = path.join(dir, "fonts.conf");
  fs.writeFileSync(config, "<fontconfig><dir>/fonts</dir><cachedir>/tmp/fonts</cachedir></fontconfig>");
  const trace = path.join(dir, "trace.json");
  fs.writeFileSync(trace, JSON.stringify([
    {wait:50}, {eval:"document.querySelector('[data-testid=count]').textContent"},
    {click:"[data-testid=inc]"}, {click:"[data-testid=inc]"},
    {eval:"[document.querySelector('[data-testid=count]').textContent,document.activeElement.dataset.testid,document.querySelectorAll('li').length]"},
    {eval:"(()=>{const el=document.querySelector('.card'); el.style.width='407px'; return el.getBoundingClientRect().width})()"},
    {a11y:true},
  ]));
  const project = path.join(dir, "counter");
  fs.mkdirSync(project);
  fs.writeFileSync(path.join(project,"package.json"), JSON.stringify({name:"counter", version:"1.0.0"}));
  fs.cpSync(web, path.join(project,"dist"), {recursive:true});
  const reports = [];
  for (const compiled of [false, true]) {
    const out = path.join(dir, compiled ? "bytecode" : "source");
    fs.mkdirSync(out);
    sandbox(inputs, [
      ...file(cli, "/bin/oxreact"), ...file(template, "/bin/oxreact-compact"),
      ...file(project, "/counter"), "--bind", out, "/out",
    ], ["/bin/oxreact","build","/counter","--skip-app-build","--runtime","compact",
      "--no-installer","--developer-hooks","--out","/out/app",...(compiled ? [] : ["--compact-source"])]);
    const app = path.join(out, "app");
    const result = JSON.parse(sandbox(runtime, [
      ...file(app,"/app"), ...file(trace,"/trace.json"),
      ...file(font,"/fonts/" + path.basename(font)), ...file(config,"/etc/fonts/fonts.conf"),
    ], ["/app","--headless","--trace","/trace.json"]));
    assert.equal(result.engine, "quickjs-ng");
    assert.equal(result.bytecodeManifest, compiled);
    assert.equal(result.shutdown, true);
    const [, initial,,, after, width, tree] = result.results;
    assert.equal(initial, "0");
    assert.deepEqual(after, ["2", "inc", 2]);
    assert.equal(width, 407);
    assert.ok(tree.some(node => node.role === "Button" && node.focused && node.name === "+1"));
    reports.push({compiled, ...identify(app), initial, after, width, focusedButton:"+1", shutdown:true});
  }
  const report = {
    schema:1, platform:"linux-x64", headless:true, developerHooks:true,
    cli:identify(cli), template:identify(template), font:identify(font),
    buildLibraries:describe(inputs), runLibraries:describe(runtime), reports,
  };
  fs.mkdirSync(path.dirname(output), {recursive:true});
  fs.writeFileSync(output, JSON.stringify(report,null,2)+"\n");
  console.log("Isolated packaging and execution passed for source and bytecode", output);
} finally {
  fs.rmSync(dir, {recursive:true,force:true});
}
