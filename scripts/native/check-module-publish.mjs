// SPDX-License-Identifier: MIT
// Rehearse a module author's publish against the verified release .crate files.
import { execFile } from "node:child_process";
import { once } from "node:events";
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import { promisify } from "node:util";
import { fileURLToPath } from "node:url";

const inputs = path.dirname(fileURLToPath(import.meta.url));
const { version } = JSON.parse(fs.readFileSync(path.join(inputs, "inputs.json")));
const registry = path.join(inputs, "registry");
const moduleDir = path.resolve(process.argv[2]);
fs.cpSync(path.join(inputs, "app/module"), moduleDir, { recursive: true });
const files = new Map();
for (const name of ["oxreact-native", "oxreact-native-macros"]) {
  for (const file of [`index/ox/re/${name}`, `${name}-${version}.crate`]) files.set("/" + file, fs.readFileSync(path.join(registry, file)));
}
const server = http.createServer((req, res) => {
  const bytes = req.method === "GET" ? files.get(req.url) : undefined;
  res.writeHead(bytes ? 200 : 404);
  res.end(bytes);
});
server.listen(0, "127.0.0.1");
await once(server, "listening");
try {
  const url = `http://127.0.0.1:${server.address().port}`;
  files.set("/index/config.json", JSON.stringify({ dl: url + "/{crate}-{version}.crate", api: url }));
  fs.writeFileSync(path.join(moduleDir, "Cargo.toml"), `[package]
name = "example-native-greetings"
version = "0.1.0"
edition = "2024"
license = "MIT"
description = "Example greeting module for native apps"
[dependencies]
oxreact-native = { version = "=${version}", registry = "rehearsal" }
`);
  fs.mkdirSync(path.join(moduleDir, ".cargo"), { recursive: true });
  fs.writeFileSync(path.join(moduleDir, ".cargo/config.toml"), `[registries.rehearsal]\nindex = "sparse+${url}/index/"\n`);
  const { stderr } = await promisify(execFile)("cargo", ["publish", "--dry-run", "--registry", "rehearsal"], {
    cwd: moduleDir, timeout: 600_000, encoding: "utf8",
  });
  process.stdout.write(stderr);
} finally {
  server.close();
}
