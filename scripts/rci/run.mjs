#!/usr/bin/env node
// SPDX-License-Identifier: MIT
// Dispatches a Raspberry CI pipeline (`trusted-pr` or `nightly`) to the
// self-hosted control plane over Tailscale and optionally streams live
// Dynamic Frontier progress over SSE.

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const DEFAULT_SERVER = process.env.RCI_SERVER || "";
const DEFAULT_REPO = process.env.SQUARK_GITHUB_REPO || "project-strange-quark/strange-quark";
const SCRIPT_DIR = path.dirname(fileURLToPath(import.meta.url));

function usage() {
  console.log(`Usage: node scripts/rci/run.mjs [options]

Options:
  --pipeline <name|path>  Pipeline name ("trusted-pr" | "nightly") or path to .toml (default: trusted-pr)
  --pr <number>           Resolve PR ref (refs/pull/<N>/head) & head SHA via GitHub API
  --ref <git-ref>         Git ref to test (default: main)
  --sha <git-sha>         Optional exact commit SHA to fetch
  --repo <owner/name>     GitHub repo (default: ${DEFAULT_REPO})
  --server <url>          Raspberry CI server URL (default: $RCI_SERVER; one of them is required)
  --trigger <source>      Audit trigger_source label (default: cli)
  --watch                 Stream live Dynamic Frontier SSE until run finishes (exits non-zero on failure)
  -h, --help              Show this help
`);
}

export function parseArgs(argv) {
  const opts = {
    pipeline: "trusted-pr",
    pr: null,
    ref: "main",
    sha: "",
    repo: DEFAULT_REPO,
    server: DEFAULT_SERVER,
    trigger: "cli",
    watch: false,
    help: false,
  };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    if (a === "-h" || a === "--help") {
      opts.help = true;
    } else if (a === "--watch") {
      opts.watch = true;
    } else if (a === "--pipeline" && i + 1 < argv.length) {
      opts.pipeline = argv[++i];
    } else if (a === "--pr" && i + 1 < argv.length) {
      opts.pr = Number(argv[++i]);
      if (!Number.isInteger(opts.pr) || opts.pr <= 0) {
        throw new Error(`invalid --pr number: ${argv[i]}`);
      }
    } else if (a === "--ref" && i + 1 < argv.length) {
      opts.ref = argv[++i];
    } else if (a === "--sha" && i + 1 < argv.length) {
      opts.sha = argv[++i];
    } else if (a === "--repo" && i + 1 < argv.length) {
      opts.repo = argv[++i];
    } else if (a === "--server" && i + 1 < argv.length) {
      opts.server = argv[++i];
    } else if (a === "--trigger" && i + 1 < argv.length) {
      opts.trigger = argv[++i];
    } else {
      throw new Error(`unknown argument: ${a}`);
    }
  }
  if (!opts.help && !opts.server) {
    throw new Error("set RCI_SERVER or pass --server <url> (the Raspberry CI control plane)");
  }
  opts.server = opts.server.replace(/\/+$/, "");
  return opts;
}

function resolvePipelinePath(nameOrPath) {
  if (nameOrPath === "trusted-pr" || nameOrPath === "nightly") {
    return path.join(SCRIPT_DIR, `${nameOrPath}.toml`);
  }
  return path.resolve(nameOrPath);
}

async function resolvePrRef(repo, prNumber) {
  const headers = {
    Accept: "application/vnd.github+json",
    "User-Agent": "strange-quark-rci-runner",
  };
  if (process.env.GITHUB_TOKEN) {
    headers.Authorization = `Bearer ${process.env.GITHUB_TOKEN}`;
  }
  const resp = await fetch(`https://api.github.com/repos/${repo}/pulls/${prNumber}`, { headers });
  if (!resp.ok) {
    throw new Error(`GitHub PR lookup failed (${resp.status}): ${await resp.text()}`);
  }
  const pr = await resp.json();
  return {
    ref: `refs/pull/${prNumber}/head`,
    sha: pr.head?.sha || "",
    title: pr.title || "",
    author: pr.user?.login || "unknown",
    association: pr.author_association || "NONE",
  };
}

function renderSnapshot(snap) {
  const frontier = Array.isArray(snap.active_frontier) ? snap.active_frontier.join(",") : "";
  console.log(`RUN ${snap.run_id} | pipeline=${snap.pipeline_name} | status=${snap.status} | frontier=[${frontier}]`);
  const nodes = Object.values(snap.nodes || {}).sort((a, b) => a.id.localeCompare(b.id));
  for (const n of nodes) {
    const runner = n.assigned_runner || "-";
    const wait = n.waiting_reason ? ` (${n.waiting_reason})` : "";
    console.log(`  ${n.id.padEnd(32)} ${String(n.state).toUpperCase().padEnd(11)} ${runner}${wait}`);
  }
  console.log("---");
}

async function watchFrontier(server, runId) {
  const resp = await fetch(`${server}/v1/runs/${encodeURIComponent(runId)}/frontier?watch=true`, {
    headers: { Accept: "text/event-stream" },
  });
  if (!resp.ok || !resp.body) {
    throw new Error(`failed to subscribe to frontier (${resp.status}): ${await resp.text()}`);
  }
  const decoder = new TextDecoder();
  let buf = "";
  let lastSnap = null;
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
      try {
        const snap = JSON.parse(dataLines.join("\n"));
        lastSnap = snap;
        renderSnapshot(snap);
        if (snap.is_finished) {
          return snap;
        }
      } catch {
        // ignore keep-alive or malformed SSE comments
      }
    }
  }
  return lastSnap;
}

export async function dispatchPipeline(opts) {
  const pipelinePath = resolvePipelinePath(opts.pipeline);
  const pipelineToml = fs.readFileSync(pipelinePath, "utf8");
  let gitRef = opts.ref;
  let gitSha = opts.sha;
  let triggerSource = opts.trigger;

  if (opts.pr) {
    const info = await resolvePrRef(opts.repo, opts.pr);
    gitRef = info.ref;
    gitSha = gitSha || info.sha;
    if (triggerSource === "cli") {
      triggerSource = `cli:pr#${opts.pr}`;
    }
    console.log(
      `Resolved PR #${opts.pr} (${info.author}, ${info.association}): ${info.title} @ ${gitSha.slice(0, 12)}`
    );
  }

  const vars = {
    SQUARK_GIT_URL: `https://github.com/${opts.repo}.git`,
    SQUARK_GIT_REF: gitRef,
    SQUARK_GIT_SHA: gitSha,
  };

  const resp = await fetch(`${opts.server}/v1/runs`, {
    method: "POST",
    headers: { "Content-Type": "application/json" },
    body: JSON.stringify({
      pipeline_toml: pipelineToml,
      trigger_source: triggerSource,
      git_ref: gitRef,
      git_sha: gitSha || null,
      vars,
    }),
  });
  if (!resp.ok) {
    throw new Error(`POST /v1/runs failed (${resp.status}): ${await resp.text()}`);
  }
  const created = await resp.json();
  console.log(
    `Dispatched ${created.run_id} (pipeline=${created.pipeline_name}, ref=${gitRef}, ui=${opts.server})`
  );
  return created;
}

async function main() {
  const opts = parseArgs(process.argv.slice(2));
  if (opts.help) {
    usage();
    return;
  }
  const created = await dispatchPipeline(opts);
  if (opts.watch) {
    const finalSnap = await watchFrontier(opts.server, created.run_id);
    if (!finalSnap || finalSnap.status !== "succeeded") {
      process.exitCode = 1;
    }
  }
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  main().catch((err) => {
    console.error(`ERROR: ${err.message || err}`);
    process.exitCode = 1;
  });
}
