// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import crypto from "node:crypto";
import test from "node:test";

import {
  STICKY_MARKER,
  createAppJwt,
  parseApprovalCommand,
  parseCheckedApprovalSha,
  renderPrComment,
  verifyWebhookSignature,
} from "./github-bot.mjs";
import { parseArgs } from "./run.mjs";

test("verifyWebhookSignature validates HMAC-SHA256 in constant time", () => {
  const secret = "super-secret-key";
  const body = Buffer.from('{"action":"opened"}', "utf8");
  const goodSig =
    "sha256=" + crypto.createHmac("sha256", secret).update(body).digest("hex");

  assert.equal(verifyWebhookSignature(secret, body, goodSig), true);
  assert.equal(verifyWebhookSignature(secret, body, goodSig.replace(/.$/, "0") === goodSig ? "sha256=" + "0".repeat(64) : goodSig.replace(/.$/, "0")), false);
  assert.equal(verifyWebhookSignature(secret, body, "sha1=abc"), false);
  assert.equal(verifyWebhookSignature("", body, goodSig), false);
});

test("createAppJwt produces a verifiable RS256 JWT", () => {
  const { privateKey, publicKey } = crypto.generateKeyPairSync("rsa", {
    modulusLength: 2048,
    privateKeyEncoding: { type: "pkcs1", format: "pem" },
    publicKeyEncoding: { type: "spki", format: "pem" },
  });
  const jwt = createAppJwt("12345", privateKey, 1_700_000_000);
  const parts = jwt.split(".");
  assert.equal(parts.length, 3);

  const payload = JSON.parse(Buffer.from(parts[1], "base64url").toString("utf8"));
  assert.equal(payload.iss, "12345");
  assert.equal(payload.iat, 1_699_999_940);
  assert.equal(payload.exp, 1_700_000_540);

  const ok = crypto
    .createVerify("RSA-SHA256")
    .update(`${parts[0]}.${parts[1]}`)
    .verify(publicKey, Buffer.from(parts[2], "base64url"));
  assert.equal(ok, true);
});

test("parseApprovalCommand recognizes /rci approve, run, rerun, and nightly", () => {
  assert.equal(parseApprovalCommand("/rci approve"), "trusted-pr");
  assert.equal(parseApprovalCommand("Looks good!\n/rci run"), "trusted-pr");
  assert.equal(parseApprovalCommand("/rci rerun"), "trusted-pr");
  assert.equal(parseApprovalCommand("/rci nightly"), "nightly");
  assert.equal(parseApprovalCommand("thanks for the PR!"), null);
});

test("renderPrComment awaiting_approval checkbox round-trips with parseCheckedApprovalSha", () => {
  const sha = "1310a619876543210fedcba9876543210abcdef0";
  const unchecked = renderPrComment({
    phase: "awaiting_approval",
    sha,
    prNumber: 77,
    checkRunUrl: "https://github.com/project-strange-quark/strange-quark/runs/1",
    uiUrl: "http://rci-server.test:8443",
  });
  assert.ok(unchecked.includes(STICKY_MARKER));
  assert.equal(parseCheckedApprovalSha(unchecked), null);

  const checked = unchecked.replace("- [ ] Approve & run", "- [x] Approve & run");
  assert.equal(parseCheckedApprovalSha(checked), "1310a61");
});

test("renderPrComment formats 4-target summary table and failed logs", () => {
  const body = renderPrComment({
    phase: "failed",
    sha: "1310a619876543210fedcba9876543210abcdef0",
    prNumber: 12,
    pipelineName: "strange-quark-trusted-pr",
    runId: "run_TEST123",
    approvedBy: "sinisterMage",
    checkRunUrl: "https://github.com/project-strange-quark/strange-quark/runs/9",
    uiUrl: "http://rci-server.test:8443",
    snapshot: {
      nodes: {
        "linux-x64-checkout": {
          id: "linux-x64-checkout",
          state: "succeeded",
          assigned_runner: "rn_linux_x86_64_example",
          started_ns: 1_000_000_000,
          finished_ns: 13_400_000_000,
          spec: { target: { os: "linux", arch: "x86_64" } },
        },
        "windows-x64-build-test": {
          id: "windows-x64-build-test",
          state: "failed",
          assigned_runner: "rn_windows_x86_64_desktop_f0pq31l",
          started_ns: 1_000_000_000,
          finished_ns: 95_000_000_000,
          spec: { target: { os: "windows", arch: "x86_64" } },
        },
      },
    },
    failedLogs: [{ stepId: "windows-x64-build-test", tail: "[stderr] test failed" }],
  });
  assert.ok(body.includes("Raspberry CI — FAILED"));
  assert.ok(body.includes("| `linux/x86_64` | `linux-x64-checkout` |"));
  assert.ok(body.includes("12.4s"));
  assert.ok(body.includes("1m 34s"));
  assert.ok(body.includes("[stderr] test failed"));
});

test("parseArgs parses --pipeline, --pr, --watch, and strips trailing slash", () => {
  const opts = parseArgs([
    "--pipeline",
    "nightly",
    "--pr",
    "42",
    "--server",
    "http://rci-server.test:8443/",
    "--watch",
  ]);
  assert.equal(opts.pipeline, "nightly");
  assert.equal(opts.pr, 42);
  assert.equal(opts.server, "http://rci-server.test:8443");
  assert.equal(opts.watch, true);
});
