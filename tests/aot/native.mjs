// SPDX-License-Identifier: MIT
// End-to-end native linking requires the Rust toolchain and an Oxreact source tree.
// node tests/aot/native.mjs target/dist/oxreact target/aot/native-app
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { resolveBuiltApp } from "../../scripts/aot/release-fixtures.mjs";
import { fileURLToPath } from "node:url";

const checkout = fileURLToPath(new URL("../../", import.meta.url));
const cli = path.resolve(process.argv[2] || "target/dist/oxreact");
const parent = path.join(checkout, "target", "aot");
fs.mkdirSync(parent, { recursive: true });
const root = process.argv[3] ? path.resolve(process.argv[3]) : fs.mkdtempSync(path.join(parent,"native-"));
if (fs.existsSync(root) && fs.readdirSync(root).length && !fs.existsSync(path.join(root, ".native-test"))) {
  throw new Error("Use an empty directory or a previous native fixture");
}
function write(name, text) {
  const file = path.join(root, name);
  fs.mkdirSync(path.dirname(file), { recursive: true });
  if (fs.existsSync(file) && fs.readFileSync(file,"utf8") === text) return;
  fs.writeFileSync(file, text);
}
const env = { ...process.env, XDG_DATA_HOME: path.join(root, "data"), OXREACT_SOURCE_DIR: checkout, OXREACT_AOT_DIR: path.join(root,"cache") };
delete env.OXREACT_COMPACT_BIN;
delete env.OXREACT_COMPACT_CATALOG;
function run(exe, args, seconds) {
  const r = spawnSync(exe, args, { cwd: root, env, timeout: seconds * 1000,
    stdio: ["ignore","pipe","inherit"], encoding: "utf8" });
  if (r.error) throw r.error;
  assert.equal(r.status,0,r.stdout);
  return r.stdout;
}
write(".native-test", "compact-native\n");
write("package.json", JSON.stringify({name:"compact-native-test",version:"1.0.0"}));
write("oxreact.config.json",JSON.stringify({
  name:"compact-native-test",
  native:{crate:"commands",modules:["math"]},
  preludes:[{file:"./init.js",globals:{seed:6}},{file:"./second.js"}],
}));
write("init.js","globalThis.steps=[seed];");
write("second.js","steps.push(seed+1);");
write("dist/index.html",'<script>steps.push(8)</script><script type="module" src="/entry.js"></script>');
write("dist/entry.js", `
const native = globalThis[Symbol.for("oxreact.native")];
const folded = 2 * 3 * 7;
globalThis.results = [];
addEventListener("unhandledrejection", event => event.preventDefault());
Promise.reject(new Error("compact fixture error"));
native.invoke("math", "multiply", {left:steps[0], right:steps[1]}).then(value => results.push([value,folded,...steps]));
native.invoke("hidden", "multiply", {left:1,right:2}).then(() => results.push("unexpected"), () => results.push("denied"));
`);
const version = fs.readFileSync(path.join(checkout,"Cargo.toml"),"utf8").match(/^version = "([^"]+)"/m)[1];
write("commands/Cargo.toml",`[package]
name="compact-native-commands"
version="0.1.0"
edition="2024"
[dependencies]
oxreact-native="=${version}"
[workspace]
`);
write("commands/src/lib.rs",`use oxreact_native::{export,handlers,Module};
#[export]
fn multiply(left:i32, right:i32)->i32 {left*right}
#[export]
fn test_failure()->i32 { panic!("recoverable compact fixture panic") }
pub fn modules()->Vec<Module> {
    let math = Module::new("math").commands(handlers![multiply,test_failure]).setup(|app| {
        let reports = app.crash_reports();
        assert_eq!(reports.app().name, "compact-native-test");
        let pending = reports.pending().unwrap();
        for report in &pending {
            assert_eq!(report.kind, "panic");
            assert!(report.recovered && report.message.contains("recoverable compact fixture panic"));
            assert_eq!(report.thread.kind, "native");
            reports.acknowledge(&report.id).unwrap();
        }
        std::fs::write("previous.txt",format!("{} {}",reports.directory().is_some(),pending.len())).unwrap();
        app.on_script_error(|_, report| {
            if report.default_prevented && report.message.contains("compact fixture error") {
                std::fs::write("script-report.txt", &report.message).unwrap();
            }
        });
    });
    vec![math, Module::new("hidden").commands(handlers![multiply])]
}
`);
write("steps.json",JSON.stringify([{wait:12},{eval:"results"}]));
const previous = path.join(root, "previous.txt");
write("failure.json", JSON.stringify([
  {eval:"(()=>{globalThis.recovered=false; globalThis[Symbol.for('oxreact.native')].invoke('math','test_failure',{}).catch(()=>{recovered=true});})()"},
  {wait:1200},{eval:"recovered"},
]));
function verifyRecovery(exe, enabled) {
  const launch = (trace, count) => {
    fs.rmSync(previous, {force:true});
    const result = JSON.parse(run(exe,["--headless","--trace",path.join(root,trace)],45));
    assert.equal(result.shutdown,true);
    assert.equal(fs.readFileSync(previous,"utf8"),enabled+" "+count);
    return result;
  };
  assert.equal(launch("failure.json",0).results.at(-1),true);
  launch("steps.json",enabled ? 1 : 0);
  launch("steps.json",0);
}
const binary = path.join(root, "native-test"+(process.platform==="win32"?".exe":""));
for (const flag of ["--experimental-precalculation","--no-precalculation","--compact-source"]) {
  run(cli, ["build", root, "--runtime","compact",flag,"--explain","--developer-hooks","--skip-app-build","--no-installer","--out",binary],2700);
  const report=JSON.parse(fs.readFileSync(path.join(root,"cache","build-report.json")));
  assert.equal(report.passes.precalculation,flag==="--experimental-precalculation");
  const { executable: exe } = resolveBuiltApp(binary);
  const reportFile = path.join(root, "script-report.txt");
  fs.rmSync(reportFile, { force: true });
  const trace=JSON.parse(run(exe,["--headless","--trace",path.join(root,"steps.json")],45));
  assert.equal(trace.engine,"quickjs-ng");
  assert.equal(trace.shutdown,true);
  assert.match(fs.readFileSync(reportFile, "utf8"), /compact fixture error/);
  const results=trace.results.at(-1);
  assert.equal(results.length,2);
  assert.ok(results.includes("denied"));
  assert.deepEqual(results.find(Array.isArray),[42,42,6,7,8]);
  if (flag==="--no-precalculation") verifyRecovery(exe,true);
  console.log(flag,"passed");
}
const config = JSON.parse(fs.readFileSync(path.join(root,"oxreact.config.json")));
write("oxreact.config.json", JSON.stringify({...config,crashReports:false}));
run(cli, ["build",root,"--runtime","compact","--developer-hooks","--skip-app-build","--no-installer","--out",binary],2700);
verifyRecovery(resolveBuiltApp(binary).executable,false);
console.log("native report opt-out passed");
