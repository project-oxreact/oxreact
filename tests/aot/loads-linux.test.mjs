// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import test from "node:test";
import { parseLoads } from "../../scripts/aot/loads-linux.mjs";

const exe = "/tmp/candidate";
const interpreter = process.execPath;
const start = '100 execve("/tmp/candidate", ["app"], 0x0) = 0\n';
const stop = "100 +++ exited with 0 +++\n";
const parse = body => parseLoads(start + body + stop, exe, interpreter);

test("unobserved helpers, replaced images, and truncated loads block the audit", () => {
  assert.throws(() => parse("100 clone(flags=CLONE_VM|SIGCHLD) = 123\n"), /helper/);
  assert.throws(() => parse(start), /executable/);
  assert.throws(() => parse("100 mmap(NULL, 1, PROT_EXEC, <unfinished ...>\n"), /incomplete/);
  assert.throws(() => parse("100 mmap(NULL, 2, PROT_EXEC, MAP_SHARED, 8</memfd:x>(deleted), 0) = 0x1\n"), /unresolved/);
  assert.throws(() => parse("100 clone3({flags=CLONE_THREAD}, 88) = 124\n"), /lifetime/);
});

test("follows interleaved document threads through exit", {skip: process.platform !== "linux"}, () => {
  const log = start.replace(exe, interpreter)
    + "100 clone3({flags=CLONE_THREAD}, 88) = 121\n"
    + "121 mmap(NULL, 4096, PROT_READ|PROT_WRITE, MAP_SHARED, 8</memfd:wayland>(deleted), 0) = 0x1\n"
    + "121 mmap(NULL, 4096, PROT_READ|PROT_EXEC, MAP_PRIVATE, 4<" + interpreter + ">, 0 <unfinished ...>\n"
    + "100 mprotect(0x1, 4, PROT_READ) = 0\n"
    + "121 <... mmap resumed>) = 0x2\n121 +++ exited with 0 +++\n" + stop;
  const trace = parseLoads(log, interpreter, interpreter);
  assert.equal(trace.complete, true);
  assert.equal(trace.processes.length, 1);
  assert.equal(trace.rootPid, 100);
});
