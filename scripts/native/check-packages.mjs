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
const output = path.join(root, "target", "native-package-check");
const consumer = fs.mkdtempSync(path.join(os.tmpdir(), "squark-native-consumer-"));
const timeout = 600_000;
function cargo(args, cwd = root, capture = false) {
  return execFileSync("cargo", args, {
    cwd, encoding: "utf8", timeout, stdio: ["ignore", capture ? "pipe" : "inherit", "inherit"],
  });
}

try {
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
[dependencies]
squark-native = { version = "=${version}", registry = "staged" }
`);
  const readme = fs.readFileSync(path.join(root, "crates/squark-native/README.md"), "utf8");
  const example = readme.match(/^```rust\r?\n([\s\S]*?)^```/m);
  assert.ok(example, "native API README has no Rust example");
  fs.mkdirSync(path.join(consumer, "src"));
  fs.writeFileSync(path.join(consumer, "src/main.rs"),
    `${example[1]}\nfn main() { assert_eq!(modules().len(), 1); }\n`);
  cargo(["run", "--target-dir", path.join(output, "consumer")], consumer);
  console.log("Both staged native crates built in an external registry consumer.");
} finally {
  fs.rmSync(consumer, { recursive: true, force: true });
}
