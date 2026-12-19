// SPDX-License-Identifier: MIT
// Resolve application frames against the original local build, even when
// the shipped archive omits maps. Never follow a URL from the app or map.
import { createHash } from "node:crypto";
import fs from "node:fs";
import { SourceMap } from "node:module";
import path from "node:path";

function assetName(url) {
  if (url.startsWith("http://oxreact.invalid/")) url = url.slice("http://oxreact.invalid".length);
  if (!url.startsWith("/") || url.startsWith("//")) return null;
  let file;
  try { file = decodeURIComponent(url.split(/[?#]/,1)[0]); } catch { return null; }
  const parts = file.slice(1).split("/");
  if (parts.some(part => !part || part === "." || part === ".." || /[\\:\x00-\x1f]/.test(part))) return null;
  return file;
}

export function symbolicate(stack, web, report) {
  const root = fs.realpathSync(web);
  const maps = new Map();
  function checked(asset) {
    const entry = report.files[asset];
    const filename = fs.realpathSync(path.join(root,asset));
    const relative = path.relative(root,filename);
    if (path.isAbsolute(relative) || relative.split(path.sep)[0] === ".." || !fs.statSync(filename).isFile()) {
      throw new Error("source map inputs must be regular files inside the web build");
    }
    const bytes = fs.readFileSync(filename);
    if (bytes.length !== entry.bytes || createHash("sha256").update(bytes).digest("hex") !== entry.sha256) {
      throw new Error("file differs from the compiler report: " + asset);
    }
    return bytes;
  }
  return stack.split("\n").map(line => {
    const frame = /^(\s*at (?:.*? \()?)([^()]+):(\d+):(\d+)(\)?)$/.exec(line);
    if (!frame) return line;
    const [,prefix,url,row,col,suffix] = frame;
    const file = assetName(url);
    if (!file || !Object.hasOwn(report.files,file) || !Object.hasOwn(report.files,file + ".map")) return line;
    if (!maps.has(file)) {
      checked(file);
      const payload = JSON.parse(checked(file + ".map"));
      if (payload.version !== 3 || !Array.isArray(payload.sources) || typeof payload.mappings !== "string") {
        throw new Error("expected an ordinary version 3 source map for " + file);
      }
      maps.set(file,new SourceMap(payload));
    }
    const entry = maps.get(file).findEntry(Number(row) - 1, Number(col) - 1);
    if (entry?.generatedLine !== Number(row) - 1 || typeof entry.originalSource !== "string") return line;
    const source = entry.originalSource.replace(/[\x00-\x1f\x7f]/g,"?");
    return prefix + source + ":" + (entry.originalLine + 1) + ":" + (entry.originalColumn + 1) + suffix;
  }).join("\n");
}

if (import.meta.main) {
  const [web, report, trace] = process.argv.slice(2);
  if (!web || !report) throw new Error("usage: node scripts/aot/symbolicate.mjs WEB_DIR BUILD_REPORT.json [STACK.txt]");
  process.stdout.write(symbolicate(fs.readFileSync(trace ?? 0,"utf8"),web,JSON.parse(fs.readFileSync(report))));
}
