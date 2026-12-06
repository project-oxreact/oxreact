// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";

import { payloadBytes } from "./installer-size.mjs";

test("installed payload counts files and skips links outside the payload", t => {
  const temp = fs.mkdtempSync(path.join(os.tmpdir(), "sq-footprint-"));
  t.after(() => fs.rmSync(temp, { recursive: true, force: true }));
  const app = path.join(temp, "app");
  fs.mkdirSync(app);
  fs.writeFileSync(path.join(temp, "unrelated"), "outside");
  fs.writeFileSync(path.join(app, "runtime"), Buffer.alloc(31));
  fs.mkdirSync(path.join(app, "resources"));
  fs.writeFileSync(path.join(app, "resources", "pack"), Buffer.alloc(11));
  fs.symlinkSync(temp, path.join(app, "outside"), process.platform === "win32" ? "junction" : "dir");
  assert.equal(payloadBytes(app), 42);
});
