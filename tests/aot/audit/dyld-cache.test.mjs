// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import test from "node:test";
import { inspectCacheReport, inspectSystemImage } from "../../../scripts/aot/dyld-cache.mjs";

test("dyld cache evidence binds the image to the recorded UUID and complete symbol listings", () => {
  const file = "/usr/lib/libSystem.B.dylib";
  const uuid = "14312091-0718-427F-8F98-6810866FB368";
  const text = file + "\n    -uuid:\n        " + uuid + "\n    -imports:\n    -exports:\n    -linked_dylibs:\n";
  const check = (report) => inspectCacheReport(file, uuid, report);
  assert.equal(check(text).v8Detected, false);
  assert.equal(check(text + " __ZN2v87Isolate\n").v8Detected, true);
  assert.equal(check(text + "    /usr/lib/libv8.dylib\n").v8Detected, true);
  assert.throws(() => check(text.replace("-imports:", "")), /incomplete/);
  assert.throws(() => check(text.replace(uuid, "0")), /UUID mismatch/);
  for (const path of ["/tmp/test", "/usr/lib/../../tmp/test", "libv8"]) {
    assert.throws(() => inspectCacheReport(path, uuid, text), /invalid/);
  }
  if (process.platform !== "darwin") assert.throws(() => inspectSystemImage(file, uuid), /requires macOS/);
});
