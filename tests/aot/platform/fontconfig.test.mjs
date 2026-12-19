// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";

test("Linux font policy handles Chromium's default and leading generics before distro aliases", {
  skip: process.platform !== "linux",
}, t => {
  // Keep a workstation that already defaults to Liberation Sans from hiding
  // ordering bugs. fc-pattern applies the rules without loading font files.
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-fontconfig-"));
  t.after(() => fs.rmSync(root, { recursive: true, force: true }));
  fs.copyFileSync(new URL("./fonts-linux.conf", import.meta.url), path.join(root, "policy.conf"));
  fs.mkdirSync(path.join(root, "etc/fonts"), { recursive: true });
  fs.writeFileSync(path.join(root, "etc/fonts/fonts.conf"), `<fontconfig>
    <alias><family>sans-serif</family><prefer><family>Other Sans</family></prefer></alias>
    <alias><family>system-ui</family><prefer><family>Other UI</family></prefer></alias>
  </fontconfig>`);
  function families(pattern) {
    return execFileSync("fc-pattern", ["-c", "-f", "%{family}", pattern], {
      env: { ...process.env, FONTCONFIG_SYSROOT: root, FONTCONFIG_FILE: "/policy.conf" },
      timeout: 5000,
      encoding: "utf8",
    }).split(",");
  }
  for (const query of ["", ":family=sans", ":family=sans-serif", ":family=system-ui", ":family=system-ui,-apple-system,sans-serif"]) {
    assert.equal(families(query)[0], "Liberation Sans", query || "no family");
  }
  assert.deepEqual(families(":family=serif"), ["serif"]);
  assert.deepEqual(families(":family=monospace"), ["monospace"]);
  assert.deepEqual(families(":family=Named Face,sans-serif"), ["Named Face", "Other Sans", "sans-serif"]);
  assert.deepEqual(families(":family=Named Face,system-ui"), ["Named Face", "Other UI", "system-ui"]);
});
