#!/usr/bin/env node
// SPDX-License-Identifier: MIT
// GitHub App webhook bot for explicit PR approval & live Raspberry CI summaries.
//
// Runs locally on the Raspberry CI control plane (`127.0.0.1:8444`) behind
// Tailscale Funnel (`https://<host>.ts.net/webhook/github`) so `rci-server`
// (`:8443`) stays completely private on Tailscale.
//
// Approval flows (all strictly gated on GitHub repo write/maintain/admin role):
//   1. Native GitHub Check Run "Approve & Run" button (`check_run.requested_action`)
//   2. One-click checkbox inside the bot's sticky PR comment (`issue_comment.edited`)
//   3. PR comment command `/rci approve` or `/rci run` (`issue_comment.created`)

import crypto from "node:crypto";
import fs from "node:fs";
import http from "node:http";
import path from "node:path";
import { fileURLToPath } from "node:url";

const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));
export const STICKY_MARKER = "<!-- raspberry-ci-pr-bot -->";
const CHECK_RUN_NAME = "Raspberry CI (4-target cluster)";
const MAX_BODY_BYTES = 2 * 1024 * 1024;
const ALLOWED_PERMISSIONS = new Set(["admin", "maintain", "write"]);

function configFromEnv() {
  return {
    bindHost: process.env.RCI_BOT_HOST || "127.0.0.1",
    bindPort: Number(process.env.RCI_BOT_PORT || "8444"),
    webhookPath: process.env.RCI_BOT_WEBHOOK_PATH || "/webhook/github",
    rciServer: (process.env.RCI_SERVER || "http://127.0.0.1:8443").replace(/\/+$/, ""),
    rciUiUrl: (process.env.RCI_UI_URL || process.env.RCI_SERVER || "http://127.0.0.1:8443").replace(/\/+$/, ""),
    repo: process.env.SQUARK_GITHUB_REPO || "project-strange-quark/strange-quark",
    trustedPrPipeline:
      process.env.RCI_TRUSTED_PR_PIPELINE || path.join(SCRIPT_DIR, "trusted-pr.toml"),
    nightlyPipeline: process.env.RCI_NIGHTLY_PIPELINE || path.join(SCRIPT_DIR, "nightly.toml"),
    appId: process.env.GITHUB_APP_ID || "",
    installationId: process.env.GITHUB_INSTALLATION_ID || "",
    privateKeyPath: process.env.GITHUB_PRIVATE_KEY_PATH || "",
    webhookSecret: process.env.GITHUB_WEBHOOK_SECRET || "",
  };
}

// ============================================================================
// Pure helpers (exported for unit tests)
// ============================================================================

export function verifyWebhookSignature(secret, rawBody, signatureHeader) {
  if (!secret || !signatureHeader || !signatureHeader.startsWith("sha256=")) {
    return false;
  }
  const providedHex = signatureHeader.slice("sha256=".length);
  if (!/^[0-9a-fA-F]{64}$/.test(providedHex)) {
    return false;
  }
  const expected = crypto.createHmac("sha256", secret).update(rawBody).digest();
  const provided = Buffer.from(providedHex, "hex");
  return expected.length === provided.length && crypto.timingSafeEqual(expected, provided);
}

export function createAppJwt(appId, privateKeyPem, nowSecs = Math.floor(Date.now() / 1000)) {
  const b64url = (obj) =>
    Buffer.from(JSON.stringify(obj), "utf8").toString("base64url");
  const header = b64url({ alg: "RS256", typ: "JWT" });
  const payload = b64url({
    iat: nowSecs - 60,
    exp: nowSecs + 540,
    iss: String(appId),
  });
  const signingInput = `${header}.${payload}`;
  const sig = crypto
    .createSign("RSA-SHA256")
    .update(signingInput)
    .end()
    .sign(privateKeyPem, "base64url");
  return `${signingInput}.${sig}`;
}

export function parseApprovalCommand(body) {
  if (!body || typeof body !== "string") return null;
  for (const rawLine of body.split(/\r?\n/)) {
    const line = rawLine.trim();
    const m = /^\/rci\s+(approve|run|rerun|nightly)(?:\s|$)/i.exec(line);
    if (m) {
      const cmd = m[1].toLowerCase();
      return cmd === "nightly" ? "nightly" : "trusted-pr";
    }
  }
  return null;
}

export function parseCheckedApprovalSha(commentBody) {
  if (!commentBody || !commentBody.includes(STICKY_MARKER)) return null;
  const m = /-\s*\[[xX]\]\s*Approve\s*&\s*run on Raspberry CI for commit\s*`([0-9a-f]{7,40})`/i.exec(
    commentBody
  );
  return m ? m[1].toLowerCase() : null;
}

export function formatDurationMs(ms) {
  if (ms === null || ms === undefined || Number.isNaN(ms)) return "—";
  if (ms < 1000) return `${Math.round(ms)}ms`;
  const secs = ms / 1000;
  if (secs < 60) return `${secs.toFixed(1)}s`;
  const mins = Math.floor(secs / 60);
  const rem = Math.round(secs % 60);
  return `${mins}m ${rem}s`;
}

function stateBadge(state) {
  switch (String(state || "").toLowerCase()) {
    case "succeeded":
    case "ready":
      return "PASS";
    case "failed":
    case "cancelled":
    case "skipped":
      return "FAIL";
    case "running":
    case "dispatched":
    case "frontier":
      return "RUNNING";
    default:
      return "PENDING";
  }
}

export function renderPrComment({
  phase,
  sha,
  prNumber,
  pipelineName,
  runId,
  approvedBy,
  checkRunUrl,
  uiUrl,
  snapshot,
  failedLogs = [],
}) {
  const shortSha = (sha || "").slice(0, 7) || "unknown";
  const lines = [STICKY_MARKER];

  if (phase === "awaiting_approval") {
    lines.push(`### Raspberry CI — Awaiting Maintainer Approval (\`${shortSha}\`)`);
    lines.push("");
    lines.push(
      `This PR can run on the 4-target Raspberry CI cluster (\`linux/x86_64\`, \`linux/aarch64\`, \`darwin/aarch64\`, \`windows/x86_64\`) once a maintainer approves commit \`${shortSha}\`.`
    );
    lines.push("");
    lines.push("**Approve & Run (maintainers with write access):**");
    if (checkRunUrl) {
      lines.push(`- Click **Approve & Run** on the [Raspberry CI Check Run](${checkRunUrl})`);
    }
    lines.push(`- [ ] Approve & run on Raspberry CI for commit \`${shortSha}\``);
    lines.push("- Or comment `/rci approve` (or `/rci nightly` for the full nightly suite)");
    lines.push("");
    lines.push(`<sub>Commit: \`${sha}\` · PR #${prNumber} · Approval resets automatically on new pushes.</sub>`);
    return lines.join("\n");
  }

  const statusLabel =
    phase === "succeeded"
      ? "PASSED"
      : phase === "failed"
        ? "FAILED"
        : "RUNNING";
  lines.push(`### Raspberry CI — ${statusLabel} (\`${shortSha}\`)`);
  lines.push("");
  lines.push(
    `- **Run**: \`${runId}\` · **Pipeline**: \`${pipelineName}\` · **Approved by**: @${approvedBy}`
  );
  if (checkRunUrl) {
    lines.push(`- **Check Run**: [View details / Re-run](${checkRunUrl}) · **Tailscale Console**: \`${uiUrl}\``);
  } else {
    lines.push(`- **Tailscale Console**: \`${uiUrl}\``);
  }
  lines.push("");

  const nodes = Object.values(snapshot?.nodes || {}).sort((a, b) => {
    const ta = a.spec?.target ? `${a.spec.target.os}/${a.spec.target.arch}` : "";
    const tb = b.spec?.target ? `${b.spec.target.os}/${b.spec.target.arch}` : "";
    return ta.localeCompare(tb) || a.id.localeCompare(b.id);
  });

  if (nodes.length > 0) {
    lines.push("| Target | Step | Runner | State | Duration |");
    lines.push("| :--- | :--- | :--- | :--- | ---: |");
    for (const n of nodes) {
      const target = n.spec?.target ? `\`${n.spec.target.os}/${n.spec.target.arch}\`` : "`any`";
      const runner = n.assigned_runner ? `\`${n.assigned_runner}\`` : "—";
      const durMs =
        n.started_ns && n.finished_ns ? (n.finished_ns - n.started_ns) / 1_000_000 : null;
      lines.push(
        `| ${target} | \`${n.id}\` | ${runner} | **${stateBadge(n.state)}** (\`${n.state}\`) | ${formatDurationMs(durMs)} |`
      );
    }
    lines.push("");
  }

  if (failedLogs.length > 0) {
    lines.push("<details>");
    lines.push(`<summary>Failed step logs (${failedLogs.length})</summary>`);
    lines.push("");
    for (const item of failedLogs) {
      lines.push(`#### \`${item.stepId}\``);
      lines.push("```text");
      lines.push(item.tail || "(no log output captured)");
      lines.push("```");
      lines.push(`Inspect locally: \`rci --server ${uiUrl} logs ${runId}:${item.stepId}\``);
      lines.push("");
    }
    lines.push("</details>");
    lines.push("");
  }

  lines.push(
    `<sub>Commit: \`${sha}\` · PR #${prNumber} · Comment \`/rci rerun\` or click **Re-run** in Checks to run again.</sub>`
  );
  return lines.join("\n");
}

// ============================================================================
// GitHub App API Client
// ============================================================================

class GitHubAppClient {
  constructor(cfg) {
    this.cfg = cfg;
    this.tokenCache = new Map(); // installationId -> { token, expiresAtMs }
    this.privateKeyPem = null;
  }

  getPrivateKey() {
    if (!this.privateKeyPem) {
      if (!this.cfg.privateKeyPath) {
        throw new Error("GITHUB_PRIVATE_KEY_PATH is not configured");
      }
      this.privateKeyPem = fs.readFileSync(this.cfg.privateKeyPath, "utf8");
    }
    return this.privateKeyPem;
  }

  async getInstallationToken(installationId) {
    const id = String(installationId || this.cfg.installationId);
    if (!id) throw new Error("missing GitHub App installation ID");
    const cached = this.tokenCache.get(id);
    if (cached && cached.expiresAtMs > Date.now() + 5 * 60 * 1000) {
      return cached.token;
    }
    const jwt = createAppJwt(this.cfg.appId, this.getPrivateKey());
    const resp = await fetch(`https://api.github.com/app/installations/${id}/access_tokens`, {
      method: "POST",
      headers: {
        Accept: "application/vnd.github+json",
        Authorization: `Bearer ${jwt}`,
        "User-Agent": "raspberry-ci-github-bot",
      },
    });
    if (!resp.ok) {
      throw new Error(`installation token exchange failed (${resp.status}): ${await resp.text()}`);
    }
    const data = await resp.json();
    const expiresAtMs = Date.parse(data.expires_at) || Date.now() + 50 * 60 * 1000;
    this.tokenCache.set(id, { token: data.token, expiresAtMs });
    return data.token;
  }

  async api(installationId, method, apiPath, body) {
    const token = await this.getInstallationToken(installationId);
    const headers = {
      Accept: "application/vnd.github+json",
      Authorization: `Bearer ${token}`,
      "User-Agent": "raspberry-ci-github-bot",
      "X-GitHub-Api-Version": "2022-11-28",
    };
    const init = { method, headers };
    if (body !== undefined) {
      headers["Content-Type"] = "application/json";
      init.body = JSON.stringify(body);
    }
    const resp = await fetch(`https://api.github.com${apiPath}`, init);
    if (!resp.ok) {
      throw new Error(`GitHub ${method} ${apiPath} failed (${resp.status}): ${await resp.text()}`);
    }
    if (resp.status === 204) return null;
    return await resp.json();
  }

  async isMaintainer(installationId, repo, username) {
    if (!username) return false;
    try {
      const perm = await this.api(
        installationId,
        "GET",
        `/repos/${repo}/collaborators/${encodeURIComponent(username)}/permission`
      );
      return ALLOWED_PERMISSIONS.has(String(perm?.permission || "").toLowerCase());
    } catch (err) {
      console.warn(`WARN: permission check failed for ${username}: ${err.message}`);
      return false;
    }
  }

  async upsertStickyComment(installationId, repo, prNumber, body) {
    const comments = await this.api(
      installationId,
      "GET",
      `/repos/${repo}/issues/${prNumber}/comments?per_page=100`
    );
    const existing = (comments || []).find(
      (c) => typeof c.body === "string" && c.body.includes(STICKY_MARKER)
    );
    if (existing) {
      return await this.api(
        installationId,
        "PATCH",
        `/repos/${repo}/issues/comments/${existing.id}`,
        { body }
      );
    }
    return await this.api(installationId, "POST", `/repos/${repo}/issues/${prNumber}/comments`, {
      body,
    });
  }
}

// ============================================================================
// Bot Controller
// ============================================================================

class RaspberryCiBot {
  constructor(cfg) {
    this.cfg = cfg;
    this.gh = new GitHubAppClient(cfg);
    this.activeWatchers = new Map(); // `${repo}#${prNumber}:${sha}:${pipeline}` -> runId
  }

  async onPullRequest(installationId, payload) {
    const action = payload.action;
    if (!["opened", "synchronize", "reopened", "ready_for_review"].includes(action)) {
      return;
    }
    const pr = payload.pull_request;
    const repo = payload.repository?.full_name || this.cfg.repo;
    if (!pr || repo.toLowerCase() !== this.cfg.repo.toLowerCase()) return;
    if (pr.draft) {
      console.log(`Ignoring draft PR #${pr.number}`);
      return;
    }

    const prNumber = pr.number;
    const sha = pr.head?.sha;
    if (!sha) return;

    const checkRun = await this.gh.api(installationId, "POST", `/repos/${repo}/check-runs`, {
      name: CHECK_RUN_NAME,
      head_sha: sha,
      external_id: `pr:${prNumber}:${sha}`,
      status: "completed",
      conclusion: "action_required",
      output: {
        title: `Awaiting maintainer approval (${sha.slice(0, 7)})`,
        summary: `Click **Approve & Run** above to execute the 4-target Raspberry CI pipeline for PR #${prNumber} (\`${sha}\`).`,
      },
      actions: [
        {
          label: "Approve & Run",
          description: "Run 4-target Raspberry CI for this commit",
          identifier: "approve_rci",
        },
      ],
    });

    const commentBody = renderPrComment({
      phase: "awaiting_approval",
      sha,
      prNumber,
      checkRunUrl: checkRun.html_url,
      uiUrl: this.cfg.rciUiUrl,
    });
    await this.gh.upsertStickyComment(installationId, repo, prNumber, commentBody);
    console.log(`Posted approval gate for PR #${prNumber} @ ${sha.slice(0, 7)} (check_run=${checkRun.id})`);
  }

  async onCheckRunAction(installationId, payload) {
    if (payload.action !== "requested_action") return;
    const identifier = payload.requested_action?.identifier;
    if (identifier !== "approve_rci" && identifier !== "rerun_rci") return;

    const repo = payload.repository?.full_name || this.cfg.repo;
    if (repo.toLowerCase() !== this.cfg.repo.toLowerCase()) return;
    const sender = payload.sender?.login || "";
    const allowed = await this.gh.isMaintainer(installationId, repo, sender);
    if (!allowed) {
      console.warn(`DENIED check_run action from non-maintainer @${sender}`);
      return;
    }

    const cr = payload.check_run;
    const sha = cr?.head_sha;
    let prNumber = cr?.pull_requests?.[0]?.number;
    if (!prNumber && typeof cr?.external_id === "string") {
      const m = /^pr:(\d+):/.exec(cr.external_id);
      if (m) prNumber = Number(m[1]);
    }
    if (!prNumber || !sha) {
      console.warn(`Cannot resolve PR number/SHA from check_run ${cr?.id}`);
      return;
    }

    await this.approveAndDispatch({
      installationId,
      repo,
      prNumber,
      sha,
      approvedBy: sender,
      pipelineKind: "trusted-pr",
      existingCheckRunId: cr.id,
      checkRunUrl: cr.html_url,
    });
  }

  async onIssueComment(installationId, payload) {
    const issue = payload.issue;
    const comment = payload.comment;
    const repo = payload.repository?.full_name || this.cfg.repo;
    if (!issue?.pull_request || !comment) return;
    if (repo.toLowerCase() !== this.cfg.repo.toLowerCase()) return;

    const sender = payload.sender?.login || "";
    const prNumber = issue.number;
    let pipelineKind = null;
    let expectedShortSha = null;

    if (payload.action === "created") {
      if (sender.endsWith("[bot]")) return;
      pipelineKind = parseApprovalCommand(comment.body);
      if (!pipelineKind) return;
    } else if (payload.action === "edited") {
      if (!comment.body?.includes(STICKY_MARKER)) return;
      if (sender.endsWith("[bot]")) return;
      expectedShortSha = parseCheckedApprovalSha(comment.body);
      if (!expectedShortSha) return;
      pipelineKind = "trusted-pr";
    } else {
      return;
    }

    const allowed = await this.gh.isMaintainer(installationId, repo, sender);
    if (!allowed) {
      console.warn(`DENIED comment approval from non-maintainer @${sender} on PR #${prNumber}`);
      return;
    }

    const pr = await this.gh.api(installationId, "GET", `/repos/${repo}/pulls/${prNumber}`);
    const sha = pr?.head?.sha;
    if (!sha) return;
    if (expectedShortSha && !sha.toLowerCase().startsWith(expectedShortSha)) {
      console.log(
        `Ignoring stale checkbox for ${expectedShortSha}; PR #${prNumber} head is now ${sha.slice(0, 7)}`
      );
      return;
    }

    await this.approveAndDispatch({
      installationId,
      repo,
      prNumber,
      sha,
      approvedBy: sender,
      pipelineKind,
    });
  }

  async approveAndDispatch({
    installationId,
    repo,
    prNumber,
    sha,
    approvedBy,
    pipelineKind,
    existingCheckRunId = null,
    checkRunUrl = null,
  }) {
    const dedupKey = `${repo}#${prNumber}:${sha}:${pipelineKind}`;
    if (this.activeWatchers.has(dedupKey)) {
      console.log(`Run already active for ${dedupKey} (${this.activeWatchers.get(dedupKey)})`);
      return;
    }

    const pipelinePath =
      pipelineKind === "nightly" ? this.cfg.nightlyPipeline : this.cfg.trustedPrPipeline;
    const pipelineToml = fs.readFileSync(pipelinePath, "utf8");
    const gitRef = `refs/pull/${prNumber}/head`;

    const runResp = await fetch(`${this.cfg.rciServer}/v1/runs`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        pipeline_toml: pipelineToml,
        trigger_source: `github-bot:pr#${prNumber}:@${approvedBy}`,
        git_ref: gitRef,
        git_sha: sha,
        vars: {
          SQUARK_GIT_URL: `https://github.com/${repo}.git`,
          SQUARK_GIT_REF: gitRef,
          SQUARK_GIT_SHA: sha,
        },
      }),
    });
    if (!runResp.ok) {
      throw new Error(`POST /v1/runs failed (${runResp.status}): ${await runResp.text()}`);
    }
    const created = await runResp.json();
    const runId = created.run_id;
    const pipelineName = created.pipeline_name;
    this.activeWatchers.set(dedupKey, runId);

    // Create a fresh in-progress check run (GitHub recommends creating a new check run on re-runs
    // because completed check runs cannot always transition back to in_progress cleanly)
    let checkRunId = existingCheckRunId;
    let htmlUrl = checkRunUrl;
    const newCheck = await this.gh.api(installationId, "POST", `/repos/${repo}/check-runs`, {
      name: CHECK_RUN_NAME,
      head_sha: sha,
      external_id: `pr:${prNumber}:${sha}:${runId}`,
      status: "in_progress",
      started_at: new Date().toISOString(),
      output: {
        title: `Running ${pipelineName} (${runId})`,
        summary: `Approved by @${approvedBy}. Watching live Dynamic Frontier on Raspberry CI (\`${this.cfg.rciUiUrl}\`).`,
      },
    });
    checkRunId = newCheck.id;
    htmlUrl = newCheck.html_url;

    const initialComment = renderPrComment({
      phase: "running",
      sha,
      prNumber,
      pipelineName,
      runId,
      approvedBy,
      checkRunUrl: htmlUrl,
      uiUrl: this.cfg.rciUiUrl,
      snapshot: null,
    });
    await this.gh.upsertStickyComment(installationId, repo, prNumber, initialComment);

    console.log(
      `Dispatched ${runId} (${pipelineName}) for PR #${prNumber} @ ${sha.slice(0, 7)} approved by @${approvedBy}`
    );

    void this.watchRunAndReport({
      dedupKey,
      installationId,
      repo,
      prNumber,
      sha,
      approvedBy,
      runId,
      pipelineName,
      checkRunId,
      checkRunUrl: htmlUrl,
    });
  }

  async fetchFailedStepLogs(runId, snapshot) {
    const failedNodes = Object.values(snapshot?.nodes || {}).filter(
      (n) => n.state === "failed" || n.state === "cancelled"
    );
    const results = [];
    for (const n of failedNodes) {
      try {
        const resp = await fetch(
          `${this.cfg.rciServer}/v1/runs/${encodeURIComponent(runId)}/steps/${encodeURIComponent(n.id)}/logs`
        );
        if (!resp.ok) {
          results.push({ stepId: n.id, tail: `(failed to load logs: HTTP ${resp.status})` });
          continue;
        }
        const raw = await resp.text();
        const lines = raw
          .split("\n")
          .filter((l) => l.trim().length > 0)
          .map((l) => {
            try {
              const f = JSON.parse(l);
              return `[${f.stream}] ${f.text}`;
            } catch {
              return l;
            }
          });
        const tail = lines.slice(-35).join("\n");
        results.push({ stepId: n.id, tail });
      } catch (err) {
        results.push({ stepId: n.id, tail: `(error reading logs: ${err.message})` });
      }
    }
    return results;
  }

  async watchRunAndReport(ctx) {
    let lastUpdateMs = 0;
    let finalSnap = null;
    try {
      const resp = await fetch(
        `${this.cfg.rciServer}/v1/runs/${encodeURIComponent(ctx.runId)}/frontier?watch=true`,
        { headers: { Accept: "text/event-stream" } }
      );
      if (!resp.ok || !resp.body) {
        throw new Error(`frontier SSE failed (${resp.status})`);
      }
      const decoder = new TextDecoder();
      let buf = "";
      for await (const chunk of resp.body) {
        buf += decoder.decode(chunk, { stream: true });
        let idx;
        while ((idx = buf.indexOf("\n\n")) !== -1) {
          const block = buf.slice(0, idx);
          buf = buf.slice(idx + 2);
          const dataLines = block
            .split("\n")
            .filter((l) => l.startsWith("data:"))
            .map((l) => l.slice(5).trim());
          if (dataLines.length === 0) continue;
          let snap;
          try {
            snap = JSON.parse(dataLines.join("\n"));
          } catch {
            continue;
          }
          finalSnap = snap;
          const now = Date.now();
          if (snap.is_finished) {
            break;
          }
          if (now - lastUpdateMs >= 12_000) {
            lastUpdateMs = now;
            const md = renderPrComment({
              phase: "running",
              sha: ctx.sha,
              prNumber: ctx.prNumber,
              pipelineName: ctx.pipelineName,
              runId: ctx.runId,
              approvedBy: ctx.approvedBy,
              checkRunUrl: ctx.checkRunUrl,
              uiUrl: this.cfg.rciUiUrl,
              snapshot: snap,
            });
            await this.gh.upsertStickyComment(ctx.installationId, ctx.repo, ctx.prNumber, md);
          }
        }
        if (finalSnap?.is_finished) break;
      }

      if (!finalSnap) {
        const r = await fetch(
          `${this.cfg.rciServer}/v1/runs/${encodeURIComponent(ctx.runId)}/frontier`
        );
        if (r.ok) finalSnap = await r.json();
      }

      const succeeded = finalSnap?.status === "succeeded";
      const failedLogs = succeeded ? [] : await this.fetchFailedStepLogs(ctx.runId, finalSnap);
      const summaryMd = renderPrComment({
        phase: succeeded ? "succeeded" : "failed",
        sha: ctx.sha,
        prNumber: ctx.prNumber,
        pipelineName: ctx.pipelineName,
        runId: ctx.runId,
        approvedBy: ctx.approvedBy,
        checkRunUrl: ctx.checkRunUrl,
        uiUrl: this.cfg.rciUiUrl,
        snapshot: finalSnap,
        failedLogs,
      });

      await this.gh.upsertStickyComment(ctx.installationId, ctx.repo, ctx.prNumber, summaryMd);
      await this.gh.api(
        ctx.installationId,
        "PATCH",
        `/repos/${ctx.repo}/check-runs/${ctx.checkRunId}`,
        {
          status: "completed",
          completed_at: new Date().toISOString(),
          conclusion: succeeded ? "success" : "failure",
          output: {
            title: succeeded
              ? `4-target Raspberry CI passed (${ctx.runId})`
              : `Raspberry CI failed (${ctx.runId})`,
            summary: summaryMd,
          },
          actions: [
            {
              label: "Re-run Cluster CI",
              description: "Re-run 4-target Raspberry CI on this commit",
              identifier: "rerun_rci",
            },
          ],
        }
      );
      console.log(`Finalized PR #${ctx.prNumber} run ${ctx.runId}: ${finalSnap?.status}`);
    } catch (err) {
      console.error(`ERROR watching run ${ctx.runId}: ${err.stack || err.message}`);
    } finally {
      this.activeWatchers.delete(ctx.dedupKey);
    }
  }
}

// ============================================================================
// HTTP Server
// ============================================================================

function readRawBody(req) {
  return new Promise((resolve, reject) => {
    const chunks = [];
    let total = 0;
    req.on("data", (c) => {
      total += c.length;
      if (total > MAX_BODY_BYTES) {
        reject(new Error("payload too large"));
        req.destroy();
        return;
      }
      chunks.push(c);
    });
    req.on("end", () => resolve(Buffer.concat(chunks)));
    req.on("error", reject);
  });
}

function sendJson(res, status, obj) {
  const body = JSON.stringify(obj);
  res.writeHead(status, { "Content-Type": "application/json" });
  res.end(body);
}

function startServer() {
  const cfg = configFromEnv();
  const bot = new RaspberryCiBot(cfg);

  const server = http.createServer(async (req, res) => {
    try {
      const urlPath = (req.url || "/").split("?")[0];
      if (req.method === "GET" && urlPath === "/healthz") {
        const configured = Boolean(cfg.appId && cfg.privateKeyPath && cfg.webhookSecret);
        return sendJson(res, 200, {
          ok: true,
          configured,
          repo: cfg.repo,
          webhook_path: cfg.webhookPath,
        });
      }

      if (req.method !== "POST" || urlPath !== cfg.webhookPath) {
        return sendJson(res, 404, { error: "not found" });
      }

      if (!cfg.webhookSecret || !cfg.appId || !cfg.privateKeyPath) {
        console.error("Webhook received but GitHub App credentials are not configured yet");
        return sendJson(res, 503, { error: "bot credentials not configured" });
      }

      const rawBody = await readRawBody(req);
      const sig = req.headers["x-hub-signature-256"];
      if (!verifyWebhookSignature(cfg.webhookSecret, rawBody, String(sig || ""))) {
        return sendJson(res, 401, { error: "invalid webhook signature" });
      }

      const event = String(req.headers["x-github-event"] || "");
      const payload = JSON.parse(rawBody.toString("utf8"));

      if (event === "ping") {
        return sendJson(res, 200, { ok: true, pong: true });
      }

      const installationId = payload.installation?.id || cfg.installationId;
      sendJson(res, 202, { accepted: true, event });

      if (event === "pull_request") {
        void bot.onPullRequest(installationId, payload).catch((e) =>
          console.error(`pull_request handler error: ${e.stack || e.message}`)
        );
      } else if (event === "check_run") {
        void bot.onCheckRunAction(installationId, payload).catch((e) =>
          console.error(`check_run handler error: ${e.stack || e.message}`)
        );
      } else if (event === "issue_comment") {
        void bot.onIssueComment(installationId, payload).catch((e) =>
          console.error(`issue_comment handler error: ${e.stack || e.message}`)
        );
      }
    } catch (err) {
      console.error(`HTTP handler error: ${err.stack || err.message}`);
      if (!res.headersSent) {
        sendJson(res, 500, { error: "internal error" });
      }
    }
  });

  server.listen(cfg.bindPort, cfg.bindHost, () => {
    const ready = Boolean(cfg.appId && cfg.privateKeyPath && cfg.webhookSecret);
    console.log(
      `Raspberry CI GitHub Bot listening on http://${cfg.bindHost}:${cfg.bindPort}${cfg.webhookPath} (configured=${ready})`
    );
  });
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  startServer();
}
