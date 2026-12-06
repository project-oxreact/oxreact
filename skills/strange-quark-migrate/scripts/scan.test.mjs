// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";

test("inventory distinguishes desktop notification availability and responsive image selection", (t) => {
  const repo = fs.mkdtempSync(path.join(os.tmpdir(), "sqm-scan-"));
  t.after(() => fs.rmSync(repo, { recursive: true, force: true }));
  fs.writeFileSync(path.join(repo, "notify.js"), 'if (Notification.permission === "granted") new Notification("Saved");');
  fs.writeFileSync(path.join(repo, "image.html"), '<img src="photo.avif">');
  fs.writeFileSync(path.join(repo, "responsive.tsx"), '<img src="photo.avif" srcSet="large.avif 2x" />');
  const output = path.join(repo, "inventory.json");
  const scanner = fileURLToPath(new URL("./scan.mjs", import.meta.url));
  execFileSync(process.execPath, [scanner, repo, "--out", output], { timeout: 10000 });

  const { findings } = JSON.parse(fs.readFileSync(output, "utf8"));
  assert.equal(findings.find(f => f.id === "notifications")?.status, "limited");
  const selection = findings.find(f => f.id === "responsive-image-source");
  assert.equal(selection.status, "limited");
  assert.deepEqual(selection.hits.map(hit => hit.file), ["responsive.tsx"]);
  assert.ok(findings.every(f => f.hits.every(hit => hit.file !== "image.html")));
});
