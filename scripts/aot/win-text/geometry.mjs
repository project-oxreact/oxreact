// SPDX-License-Identifier: MIT
// Run at repository root after installing the pinned Chromium and building the CLI and compact.
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { pathToFileURL } from "node:url";
const load = name => import(pathToFileURL(path.resolve("tests/compat/src/" + name + ".mjs")).href);
const { ChromiumDriver } = await load("chromium-driver");
const { OxreactDriver } = await load("oxreact-driver");
const out = path.resolve(process.argv[2] || "target/win-text/geometry.json");
fs.mkdirSync(path.dirname(out), {recursive:true});
const work = fs.mkdtempSync(path.resolve("target/inline-geometry-"));
const distDir = path.join(work, "dist");
fs.mkdirSync(distDir);
const families = ["monospace", "Consolas", "'Courier New'", "'Lucida Console'", "system-ui", "'Segoe UI'", "Arial"];
const lines = [
  '<span>Some </span><code>code</code>, <strong>bold</strong> and <em>italic</em> text.',
  '<b>hover me</b> or <a>this link</a>',
  '<a>this link</a>',
  ...families.flatMap(f => [12,14].map(s => '<span style="font-family:'+f+';font-size:'+s+'px">this link</span> <span>base</span>')),
];
fs.writeFileSync(path.join(distDir,"index.html"), '<!doctype html><html lang="en"><head><meta charset="utf-8"><style>body{margin:0;font:14px/20px system-ui,sans-serif}p{width:438px;margin:0 0 6px}code{font-family:monospace;font-size:12px;padding:1px 4px}i{display:inline-block;width:1px;height:0}</style></head><body><div id="root">'+lines.map((line,i) => '<p id="row'+i+'">'+line+'<i></i></p>').join('')+'</div></body></html>');
const expr = `(() => {
 const ctx = document.createElement('canvas').getContext('2d');
 function read(el) {
  const r = el.getBoundingClientRect(), style=getComputedStyle(el);
  ctx.font = style.fontWeight+" "+style.fontSize+" "+style.fontFamily;
  const m = ctx.measureText(el.textContent);
  return { text:el.textContent, tag:el.localName, font:ctx.font, lineHeight:style.lineHeight,
    rect:[r.x,r.y,r.width,r.height], advance:m.width, ascent:m.fontBoundingBoxAscent, descent:m.fontBoundingBoxDescent };
 }
 return Array.from(document.querySelectorAll('p'), p => ({id:p.id,parent:read(p), spans:Array.from(p.children,read)}));
})()`;
const report = { lines, metrics: {} };
if (process.platform === "win32") {
  for (const file of ["consola.ttf", "cour.ttf", "lucon.ttf", "segoeui.ttf", "segoeuib.ttf", "arial.ttf"]) {
    try {
      const data = fs.readFileSync(path.join(process.env.WINDIR || "C:/Windows", "Fonts", file));
      const offsets = {};
      for (let i = 0; i < data.readUInt16BE(4); i++) {
        const start = 12 + 16 * i;
        offsets[data.toString("ascii",start,start+4)] = data.readUInt32BE(start+8);
      }
      const {head,hhea,"OS/2":os2} = offsets;
      if (![head,hhea,os2].every(Number.isInteger)) continue;
      report.metrics[file] = {
        unitsPerEm:data.readUInt16BE(head+18),
        hhea:[4,6,8].map(i=>data.readInt16BE(hhea+i)),
        typo:[68,70,72].map(i=>data.readInt16BE(os2+i)),
        useTypo:!!(data.readUInt16BE(os2+62) & 128),
        windows:[74,76].map(i=>data.readUInt16BE(os2+i)),
      };
    } catch (err) {
      report.metrics[file] = {error:err.code};
    }
  }
}
const browser = await ChromiumDriver.launch({distDir});
try {
  report.chromium = await browser.eval(expr);
  const cdp = await browser._context.newCDPSession(browser._page);
  await cdp.send("DOM.enable");
  await cdp.send("CSS.enable");
  const {root}=await cdp.send("DOM.getDocument");
  for(const row of report.chromium) {
    for (const [i,s] of row.spans.entries()) {
      if (!s.text) continue;
      const {nodeId}=await cdp.send("DOM.querySelector",{nodeId:root.nodeId,selector:"#"+row.id+" > :nth-child("+(i+1)+")"});
      s.faces=(await cdp.send("CSS.getPlatformFontsForNode",{nodeId})).fonts.map(f=>f.postScriptName);
    }
  }
} finally { await browser.close(); }
fs.writeFileSync(out, JSON.stringify(report, null, 2));
const bin = (key, fallback) => path.resolve(process.env[key] || "target/dist/"+fallback+(process.platform==="win32"?".exe":""));
const pack=path.join(work,"case.oxpak");
execFileSync(bin("OXREACT_BIN","oxreact"),["pack",distDir,"--html",path.join(distDir,"index.html"),"--out",pack],{timeout:15000});
const native = await OxreactDriver.launch({binaryPath:bin("OXREACT_COMPACT_BIN","oxreact-compact"),stdioControl:true,args:[pack],width:800,height:600,gpuAdapter:process.env.OXREACT_GPU_ADAPTER??null,timeoutMs:30000});
try { await native.waitForIdle(2); report.compact = await native.eval(expr); } finally { await native.close(); }
fs.writeFileSync(out,JSON.stringify(report,null,2));
for (const [index, row] of report.chromium.entries()) {
  const actual = report.compact[index];
  console.log(row.id,row.spans[0].faces.join(","),"browser",row.parent.rect[3],row.spans[0].rect,"compact",actual.parent.rect[3],actual.spans[0].rect);
}
