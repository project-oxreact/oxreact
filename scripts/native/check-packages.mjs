// SPDX-License-Identifier: MIT
// Rehearse the first release of the native API and compile its README as a
// registry consumer. Cargo's multi-package dry run stages both archives.
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const root = fileURLToPath(new URL("../../", import.meta.url));
const crates = ["squark-native-macros", "squark-native"];
const packages = crates.flatMap(name => ["-p", name]);
const consumer = fs.mkdtempSync(path.join(os.tmpdir(), "squark-native-consumer-"));
// Cargo caches registry packages by source and version. Each rehearsal stages
// new bytes at the same version, so its temporary registry needs a fresh path.
const output = path.join(consumer, "target");
const timeout = 600_000;
function cargo(args, cwd = root, capture = false) {
  return execFileSync("cargo", args, {
    cwd, encoding: "utf8", timeout, stdio: ["ignore", capture ? "pipe" : "inherit", "inherit"],
  });
}

try {
  const runtimeTree = cargo(["tree", "--locked", "--target", "all", "--edges", "normal,build", "-p", "squark-host", "-p", "squark-native"], root, true);
  assert.doesNotMatch(runtimeTree, /\bspecta(?:-[-\w]+)? v/, "type exporters entered the runtime build");
  for (const name of crates) {
    const files = cargo(["package", "--locked", "--list", "-p", name], root, true).trim().split(/\r?\n/);
    for (const file of ["Cargo.toml", "README.md", "LICENSE", "src/lib.rs"]) {
      assert.ok(files.includes(file), `${name}: missing ${file}`);
    }
  }
  cargo(["publish", "--dry-run", "--locked", "--target-dir", output, ...packages]);

  const registry = path.join(consumer, "registry");
  const staged = path.join(output, "package", "tmp-registry");
  const version = JSON.parse(fs.readFileSync(path.join(root, "packages/strange-quark/package.json"))).version;
  for (const name of crates) {
    const archive = `${name}-${version}.crate`;
    const indexFile = path.join("index", "sq", "ua", name);
    const entry = JSON.parse(fs.readFileSync(path.join(staged, indexFile), "utf8"));
    assert.equal(entry.vers, version);
    for (const dep of entry.deps) {
      if (!dep.name.startsWith("squark-")) continue;
      assert.ok(crates.includes(dep.name), `${name} requires private crate ${dep.name}`);
      assert.equal(dep.req, `=${version}`);
      // Cargo prepared this record for crates.io. In the local rehearsal the
      // two public packages live together in the alternate registry.
      dep.registry = null;
    }
    fs.mkdirSync(path.dirname(path.join(registry, indexFile)), { recursive: true });
    fs.copyFileSync(path.join(staged, archive), path.join(registry, archive));
    fs.writeFileSync(path.join(registry, indexFile), JSON.stringify(entry) + "\n");
  }

  fs.mkdirSync(path.join(consumer, ".cargo"));
  fs.writeFileSync(path.join(consumer, ".cargo/config.toml"), `
[registries.staged]
index = "sparse+https://native-check.invalid/"
[source.staged]
registry = "sparse+https://native-check.invalid/"
replace-with = "packages"
[source.packages]
local-registry = ${JSON.stringify(registry)}
`);
  fs.copyFileSync(path.join(root, "rust-toolchain.toml"), path.join(consumer, "rust-toolchain.toml"));
  fs.writeFileSync(path.join(consumer, "Cargo.toml"), `
[package]
name = "native-api-consumer"
version = "0.0.0"
edition = "2024"
[features]
bindings = ["squark-native/type-export"]
[dependencies]
serde = { version = "1", features = ["derive"] }
squark-native = { version = "=${version}", registry = "staged" }
`);
  const readme = fs.readFileSync(path.join(root, "crates/squark-native/README.md"), "utf8");
  const examples = [...readme.matchAll(/^```rust\r?\n([\s\S]*?)^```/gm)].map(match => match[1]);
  assert.equal(examples.length, 2, "expected command and typed event README examples");
  fs.mkdirSync(path.join(consumer, "src"));
  fs.writeFileSync(path.join(consumer, "src/main.rs"),
    `${examples[0]}
mod scan {
${examples[1]}
}
fn main() {
    let mut registrations = modules();
    registrations.push(scan::scan_module());
    assert_eq!(registrations.len(), 2);
    #[cfg(feature = "bindings")]
    {
        let description = squark_native::types::describe(registrations, &["greetings".into(), "scan".into()]).unwrap();
        let greet = &description.modules["greetings"]["greet"];
        assert_eq!(greet.arguments["name"].ty, "string");
        assert_eq!(greet.result, "string");
        assert!(description.events["scan:progress"].ends_with("Progress"));
        assert!(description.definitions.contains("completedSteps: number"));
    }
}
`);
  cargo(["run", "--target-dir", path.join(output, "consumer")], consumer);
  cargo(["run", "--locked", "--features", "bindings", "--target-dir", path.join(output, "consumer")], consumer);
  // The release workflow retains the exact crate archives that passed verification.
  if (process.argv[2]) fs.cpSync(registry, path.resolve(process.argv[2]), { recursive: true });
  console.log("Both staged native crates built in an external registry consumer.");
} finally {
  fs.rmSync(consumer, { recursive: true, force: true });
}
