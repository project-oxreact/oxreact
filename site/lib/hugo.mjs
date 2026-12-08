// SPDX-License-Identifier: MIT
// Provides the Hugo binary pinned in site/tools.json. It downloads the
// release asset for this platform once, checks its sha256 against the pinned
// value, and unpacks it under target/site-tools/. OXREACT_HUGO may name a Hugo
// that is already installed, but only if it is the pinned version.

import { execFileSync } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";

/** A failure whose message says everything; printed without a stack. */
export class ToolError extends Error {}

const RELEASES = "https://github.com/gohugoio/hugo/releases/download";

function versionOf(bin) {
  return execFileSync(bin, ["version"], { encoding: "utf8", timeout: 30_000 }).trim();
}

function requireVersion(bin, version) {
  const reported = versionOf(bin);
  if (!reported.includes(`v${version}`)) {
    throw new ToolError(`${bin} reports "${reported}", but the site is pinned to Hugo v${version} (site/tools.json)`);
  }
}

export async function ensureHugo({ repoRoot, siteDir, log = console.log }) {
  const { version, assets } = JSON.parse(fs.readFileSync(path.join(siteDir, "tools.json"), "utf8")).hugo;
  if (process.env.OXREACT_HUGO) {
    requireVersion(process.env.OXREACT_HUGO, version);
    return process.env.OXREACT_HUGO;
  }
  const platform = `${process.platform}-${process.arch}`;
  const asset = assets[platform];
  if (!asset) throw new ToolError(`no pinned Hugo for ${platform}; set OXREACT_HUGO to a Hugo v${version} binary`);

  const dir = path.join(repoRoot, "target", "site-tools", `hugo-${version}`);
  const bin = path.join(dir, process.platform === "win32" ? "hugo.exe" : "hugo");
  const stamp = path.join(dir, ".sha256");
  if (fs.existsSync(bin) && fs.existsSync(stamp) && fs.readFileSync(stamp, "utf8") === asset.sha256) return bin;

  const url = `${RELEASES}/v${version}/${asset.file}`;
  log(`    downloading ${url}`);
  const response = await fetch(url, { signal: AbortSignal.timeout(300_000) });
  if (!response.ok) throw new ToolError(`${url}: HTTP ${response.status}`);
  const bytes = Buffer.from(await response.arrayBuffer());
  const sha256 = crypto.createHash("sha256").update(bytes).digest("hex");
  if (sha256 !== asset.sha256) {
    throw new ToolError(`${asset.file}: sha256 is ${sha256}, but site/tools.json pins ${asset.sha256}`);
  }

  const tmp = `${dir}.tmp-${process.pid}`;
  fs.rmSync(tmp, { recursive: true, force: true });
  fs.mkdirSync(tmp, { recursive: true });
  const archive = path.join(tmp, asset.file);
  fs.writeFileSync(archive, bytes);
  const tar = (...args) => execFileSync("tar", args, { stdio: "inherit", timeout: 120_000 });
  if (asset.file.endsWith(".tar.gz")) {
    tar("-xzf", archive, "-C", tmp, "hugo");
  } else if (asset.file.endsWith(".zip")) {
    // Windows 10 and later ship bsdtar as tar.exe, which reads zip.
    tar("-xf", archive, "-C", tmp, "hugo.exe");
  } else if (asset.file.endsWith(".pkg")) {
    // A macOS installer package is a xar archive whose Payload holds the
    // binary; macOS's bsdtar reads both.
    tar("-xf", archive, "-C", tmp, "Payload");
    tar("-xf", path.join(tmp, "Payload"), "-C", tmp, "./hugo");
    fs.rmSync(path.join(tmp, "Payload"));
  } else {
    throw new ToolError(`${asset.file}: unknown archive type`);
  }
  fs.rmSync(archive);
  fs.writeFileSync(path.join(tmp, ".sha256"), asset.sha256);
  fs.rmSync(dir, { recursive: true, force: true });
  fs.renameSync(tmp, dir);
  requireVersion(bin, version);
  return bin;
}
