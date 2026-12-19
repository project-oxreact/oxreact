// SPDX-License-Identifier: MIT
// Standalone diagnostic. No changes to the vendored pages or WPT scoring.
import fs from "node:fs";
import path from "node:path";
import { execFileSync } from "node:child_process";
import { pathToFileURL } from "node:url";
const load = file => import(pathToFileURL(path.resolve(file)).href);
const { OxreactDriver } = await load("tests/compat/src/oxreact-driver.mjs");
const { nativeBinaries, stageVendorPages } = await load("tests/wpt/lanes.mjs");
const { compareReference } = await load("tests/wpt/scrollbars/run.mjs");
const bins = nativeBinaries();
const out = path.resolve(process.argv[2] || "target/mac-scrollbars");
fs.mkdirSync(out,{recursive:true});
const work = fs.mkdtempSync(path.resolve("target/scrollbar-geometry-"));
const pack = path.join(work,"case.oxpak");
const subject = "css/css-overflow/scrollbar-gutter-fixedpos-005";
const {root} = stageVendorPages(path.resolve("tests/wpt/vendor"), [subject+".html"])(work);
const report = {};
const images = new Map();
const variants = {
  original: "",
  inset: ".square {right: 40px}",
  nogutter: ":root {scrollbar-gutter: auto}",
  gutter: ":root {scrollbar-gutter: stable}",
  left: ".square {left: 0; right: auto}",
  cropped: ".square {overflow: hidden}",
  taller: ".square {font-size: 64px}",
  small: ".square {font-size: 16px}",
  box: ".square {color: transparent; background: green}",
  translate: ".square {transform: translateX(0px)}",
};
try {
  for (const [kind, file] of [["fixed",subject+".html"],["absolute",subject+"-ref.html"]]) {
    execFileSync(bins.oxreactBin, ["pack",root,"--html",path.join(root,file),"--out",pack],{timeout:15000});
    const driver = await OxreactDriver.launch({binaryPath:bins.runtimeBin, args:[pack],
      width:800,height:600,gpuAdapter:process.env.OXREACT_GPU_ADAPTER,
      env:{OXREACT_VISIBLE_SCROLLBARS:"1",OXREACT_TEST_CLASSIC_SCROLLBARS:"1"},timeoutMs:15000});
    try {
      await driver.waitForIdle(2);
      await driver.eval('document.dispatchEvent(new Event("TestRendered"))');
      await driver.waitForIdle(2);
      await driver.eval('window.probeStyle = document.createElement("style"); document.head.appendChild(window.probeStyle); true');
      for (const [name,css] of Object.entries(variants)) {
        await driver.eval("window.probeStyle.textContent="+JSON.stringify(css));
        await driver.waitForIdle(3);
        const info = await driver.eval(`(() => {
          const el=document.querySelector(".square"), root=document.documentElement;
          const r=el.getBoundingClientRect(), s=getComputedStyle(el);
          return {x:r.x,y:r.y,width:r.width,height:r.height,position:s.position,font:s.fontSize,rootWidth:root.clientWidth,
            right:s.right,innerWidth:window.innerWidth};
        })()`);
        const data=await driver.screenshot();
        fs.writeFileSync(path.join(out,name+"-"+kind+".png"),data);
        report[name] ??= {};
        report[name][kind]=info;
        if(kind==="fixed") images.set(name,data);
        else report[name].diff=compareReference(images.get(name),data,"match");
        fs.writeFileSync(path.join(out,"geometry.json"),JSON.stringify(report,null,2));
        console.log(name,kind,JSON.stringify(report[name]));
      }
    } finally {await driver.close();}
  }
} finally {fs.rmSync(work,{recursive:true,force:true});}
