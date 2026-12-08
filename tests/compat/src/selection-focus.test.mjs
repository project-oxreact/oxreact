// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright-core";
import { chromiumRenderOptions, findChromiumPath } from "../../../scripts/chromium-path.mjs";
import { OxreactDriver } from "./oxreact-driver.mjs";

const page = "<!doctype html><meta charset=utf-8><body></body>";
const body = '<p id=o>outside text</p><div id=e contenteditable>alpha two <b id=eb>bold</b></div><p id=q>after text</p><div id=f contenteditable>second host</div><input id=inp value=field><div id=t tabindex=0>tab stop</div><div id=n contenteditable>one <span id=i contenteditable=false>isle <span id=nn contenteditable>nest</span></span></div><div id=w tabindex=0><div id=wh contenteditable>wrapped</div></div><div contenteditable id=empty></div><div id=hid contenteditable style="display:none">hidden</div><div style="visibility:hidden"><div id=inv contenteditable>invisible</div></div><span contenteditable id=sp>span host</span>';
const t = id => `${id}.firstChild`;
const cases = [];
const add = (name, code, pre = "") => cases.push([name, pre, code]);
add('collapse',`s.collapse(${t('e')},2)`);
add('collapse element',`s.collapse(e,0)`);
add('setPosition',`s.setPosition(${t('e')},2)`);
add('sbae in',`s.setBaseAndExtent(${t('e')},1,${t('e')},4)`);
add('sbae anchor in',`s.setBaseAndExtent(${t('e')},2,${t('q')},3)`);
add('sbae focus in fwd',`s.setBaseAndExtent(${t('o')},2,${t('e')},3)`);
add('sbae focus in back',`s.setBaseAndExtent(${t('q')},2,${t('e')},3)`);
add('sbae anchor in back',`s.setBaseAndExtent(${t('e')},3,${t('o')},2)`);
add('sbae around',`s.setBaseAndExtent(${t('o')},2,${t('q')},3)`);
add('sbae two hosts',`s.setBaseAndExtent(${t('e')},2,${t('f')},3)`);
add('sbae two hosts back',`s.setBaseAndExtent(${t('f')},2,${t('e')},3)`);
add('selectAllChildren',`s.selectAllChildren(e)`);
add('selectAllChildren inner',`s.selectAllChildren(eb)`);
add('selectAllChildren body',`s.selectAllChildren(document.body)`);
add('selectNode host',`const r=document.createRange();r.selectNode(e);s.addRange(r)`);
add('addRange in',`const r=document.createRange();r.setStart(${t('e')},1);r.setEnd(${t('e')},4);s.addRange(r)`);
add('addRange start in',`const r=document.createRange();r.setStart(${t('e')},1);r.setEnd(${t('q')},4);s.addRange(r)`);
add('addRange end in',`const r=document.createRange();r.setStart(${t('o')},1);r.setEnd(${t('e')},4);s.addRange(r)`);
add('extend from outside',`s.collapse(${t('o')},1);s.extend(${t('e')},3)`);
add('extend from after',`s.collapse(${t('q')},1);s.extend(${t('e')},3)`);
add('extend from host after blur',`s.collapse(${t('e')},1);e.blur();s.extend(${t('e')},3)`);
add('extend out after blur',`s.collapse(${t('e')},1);e.blur();s.extend(${t('q')},3)`);
add('collapseToStart after blur',`s.setBaseAndExtent(${t('e')},1,${t('e')},4);e.blur();s.collapseToStart()`);
add('collapseToEnd after blur',`s.setBaseAndExtent(${t('e')},1,${t('e')},4);e.blur();s.collapseToEnd()`);
add('modify after blur',`s.collapse(${t('e')},1);e.blur();s.modify('move','forward','character')`);
add('same again after blur',`s.collapse(${t('e')},1);e.blur();s.collapse(${t('e')},1)`);
add('same sbae after blur',`s.setBaseAndExtent(${t('e')},1,${t('e')},4);e.blur();s.setBaseAndExtent(${t('e')},1,${t('e')},4)`);
add('same selectAll after blur',`s.selectAllChildren(e);e.blur();s.selectAllChildren(e)`);
add('range move in',`s.collapse(${t('o')},1);const r=s.getRangeAt(0);r.setStart(${t('e')},1);r.setEnd(${t('e')},2)`);
add('range selectNodeContents',`s.collapse(${t('o')},1);s.getRangeAt(0).selectNodeContents(e)`);
add('range change after blur',`s.collapse(${t('e')},1);e.blur();s.getRangeAt(0).setEnd(${t('e')},4)`);
add('added range change',`const r=document.createRange();r.setStart(${t('o')},1);s.addRange(r);r.setStart(${t('e')},1);r.setEnd(${t('e')},2)`);
add('dom mutation',`s.collapse(${t('e')},1);e.blur();e.firstChild.insertData(0,'zz')`);
add('node removal moves into host',`s.collapse(e,1);e.blur();e.firstChild.remove()`);
add('removeAllRanges',`s.collapse(${t('e')},1);s.removeAllRanges()`);
add('into other host',`s.collapse(${t('f')},2)`,`e.focus()`);
add('into other host sbae',`s.setBaseAndExtent(${t('f')},2,${t('f')},4)`,`e.focus()`);
add('outside while host focused',`s.collapse(${t('q')},2)`,`e.focus()`);
add('outside sbae while host focused',`s.setBaseAndExtent(${t('o')},2,${t('q')},2)`,`e.focus()`);
add('remove while focused',`s.removeAllRanges()`,`e.focus()`);
add('from input focused',`s.collapse(${t('e')},2)`,`inp.focus()`);
add('outside while input',`s.collapse(${t('q')},2)`,`inp.focus()`);
add('outside while tabindex',`s.collapse(${t('q')},2)`,`t.focus()`);
add('from tabindex',`s.collapse(${t('e')},2)`,`t.focus()`);
add('from button in host',`s.collapse(${t('e')},2)`,`e.insertAdjacentHTML('beforeend','<button id=bb contenteditable=false>b</button>');bb.focus()`);
add('wrapper focused',`s.collapse(${t('wh')},2)`,`w.focus()`);
add('wrapped from body',`s.collapse(${t('wh')},2)`);
add('island',`s.collapse(${t('i')},2)`);
add('island while host',`s.collapse(${t('i')},2)`,`n.focus()`);
add('nest',`s.collapse(${t('nn')},2)`);
add('nest while outer',`s.collapse(${t('nn')},2)`,`n.focus()`);
add('outer while nest',`s.collapse(${t('n')},2)`,`nn.focus()`);
add('before host element',`s.collapse(document.body,1)`);
add('empty',`s.collapse(empty,0)`);
add('hidden',`s.collapse(${t('hid')},2)`);
add('invisible',`s.collapse(${t('inv')},2)`);
add('span host',`s.collapse(${t('sp')},2)`);
add('detached',`const d=document.createElement('div');d.contentEditable=true;d.textContent='x';s.collapse(d.firstChild,1)`);
add('listener moves',`s.collapse(${t('e')},2)`,`e.addEventListener('focus',()=>log.push('in-focus:'+s.anchorNode.textContent+','+s.anchorOffset+'|'+document.activeElement.id),{once:true})`);
add('listener changes',`s.collapse(${t('e')},2)`,`e.addEventListener('focus',()=>s.collapse(${t('q')},1),{once:true})`);
add('hidden while host', `s.collapse(hid.firstChild,2)`, `e.focus()`);
add('invisible while input', `s.collapse(inv.firstChild,2)`, `inp.focus()`);
add('inert', `s.collapse(e.firstChild,2)`, `e.setAttribute('inert','')`);
add('inert while f', `s.collapse(e.firstChild,2)`, `e.setAttribute('inert','');f.focus()`);
add('host with tabindex -1', `s.collapse(e.firstChild,2)`, `e.tabIndex=-1`);
add('plaintext-only', `s.collapse(e.firstChild,2)`, `e.contentEditable='plaintext-only'`);
add('scroll', `s.collapse(far.firstChild,1);log.push('y='+scrollY)`, `document.body.insertAdjacentHTML('beforeend','<div style=height:3000px></div><div id=far contenteditable>far</div>');scrollTo(0,0)`);
add('in blur handler', `s.collapse(f.firstChild,2)`, `e.focus();e.addEventListener('blur',()=>log.push('in-blur:'+s.anchorNode.parentNode.id+','+document.activeElement.nodeName))`);

// Each run starts with nothing focused or selected, prepares, then logs what the code under test does.
const scripted = (pre, code) => `(() => {
  window.done = false;
  if (!window.hooked) {
    window.hooked = true;
    window.log = [];
    const name = node => node === window ? "win" : node === document ? "doc" : node.id || node.nodeName;
    for (const type of ["focus", "blur", "focusin", "focusout", "selectionchange"]) {
      document.addEventListener(type, event => log.push(type + (type === "selectionchange" ? "" : ":" + name(event.target)) +
        ((type === "blur" || type === "focusin") && event.relatedTarget ? "<" + name(event.relatedTarget) : "")), true);
    }
  }
  document.activeElement.blur();
  getSelection().removeAllRanges();
  document.body.innerHTML = ${JSON.stringify(body)};
  scrollTo(0, 0);
  setTimeout(() => {
    const s = getSelection();
    ${pre};
    setTimeout(() => {
      log.length = 0;
      ${code};
      log.push("#");
      setTimeout(() => {
        const name = node => node && (node.nodeType === 3 ? node.parentNode.id + "'s text" : node.id || node.nodeName);
        window.done = JSON.stringify([name(s.anchorNode), s.anchorOffset, name(s.focusNode), s.focusOffset,
          document.activeElement.id || document.activeElement.nodeName, log.join(" ")]);
      }, 50);
    }, 50);
  }, 50);
  return 1;
})()`;

const framed = "<!doctype html><meta charset=utf-8><input id=inp><div id=ph contenteditable>parent host</div>" +
  '<iframe id=fr srcdoc="<div id=e contenteditable>alpha</div><p id=q>after</p><input id=ii>"></iframe>';
const outer = "d.getElementById('e').firstChild";
const within = "w.eval('getSelection().collapse(e.firstChild,2)')";
const frameCases = [
  ["", `d.getSelection().collapse(${outer},2)`], ["inp.focus()", `d.getSelection().collapse(${outer},2)`],
  ["fr.focus()", `d.getSelection().collapse(${outer},2)`],
  ["d.getElementById('ii').focus()", `d.getSelection().collapse(${outer},2)`],
  ["inp.focus()", within], ["w.focus()", within],
  ["d.getElementById('ii').focus()", "getSelection().collapse(ph.firstChild,2)"],
];
const frameScripted = (pre, code) => `(() => {
  window.done = false;
  const w = fr.contentWindow;
  const d = w.document;
  if (!window.hooked) {
    window.hooked = true;
    window.log = [];
    for (const [target, side] of [[window, "parent"], [w, "frame"]]) {
      for (const type of ["focus", "blur"]) {
        target.addEventListener(type, event => log.push(side + ":" + type + ":" +
          (event.target === target ? "window" : event.target.id || event.target.nodeName)), true);
      }
    }
  }
  d.activeElement.blur();
  document.activeElement.blur();
  getSelection().removeAllRanges();
  d.getSelection().removeAllRanges();
  setTimeout(() => {
    ${pre};
    setTimeout(() => {
      log.length = 0;
      ${code};
      setTimeout(() => {
        window.done = JSON.stringify([document.activeElement.id || document.activeElement.nodeName,
          d.activeElement.id || d.activeElement.nodeName, d.hasFocus(), log.join(" ")]);
      }, 50);
    }, 50);
  }, 50);
  return 1;
})()`;

async function result(evaluate, script) {
  await evaluate(script);
  for (let attempt = 0; attempt < 200; attempt++) {
    const done = await evaluate("window.done");
    if (done) return done;
    await new Promise(resolve => setTimeout(resolve, 20));
  }
  throw new Error("the page did not finish");
}

test("a scripted selection moves focus as it does in Chromium", {
  skip: process.env.OXREACT_GPU_TESTS !== "1", timeout: 120_000,
}, async () => {
  const root = fileURLToPath(new URL("../../../", import.meta.url));
  const suffix = process.platform === "win32" ? ".exe" : "";
  const work = fs.mkdtempSync(path.join(os.tmpdir(), "selection-focus-"));
  let driver;
  let browser;
  try {
    browser = await chromium.launch({ executablePath: findChromiumPath(), ...chromiumRenderOptions() });
    for (const [name, markup, runs] of [
      ["plain", page, cases.map(([label, pre, code]) => [label, scripted(pre, code)])],
      ["framed", framed, frameCases.map(([pre, code]) => [`${pre} ${code}`, frameScripted(pre, code)])],
    ]) {
      const directory = path.join(work, name);
      fs.mkdirSync(directory);
      fs.writeFileSync(path.join(directory, "index.html"), markup);
      const pack = path.join(work, `${name}.oxpak`);
      execFileSync(process.env.OXREACT_BIN ?? path.join(root, "target/debug/oxreact" + suffix),
        ["pack", directory, "--html", path.join(directory, "index.html"), "--out", pack], { timeout: 15_000 });
      driver = await OxreactDriver.launch({
        binaryPath: process.env.OXREACT_RUNTIME_BIN ?? path.join(root, "target/debug/oxreact-runtime" + suffix),
        args: [pack], width: 800, height: 600, gpuAdapter: process.env.OXREACT_GPU_ADAPTER,
      });
      await driver.waitForIdle(5);
      const reference = await browser.newPage({ viewport: { width: 800, height: 600 } });
      await reference.setContent(markup);
      await reference.waitForFunction(() => !document.querySelector("iframe") ||
        document.querySelector("iframe").contentDocument.getElementById("e"));
      for (const [label, script] of runs) {
        const expected = await result(expression => reference.evaluate(expression), script);
        assert.equal(await result(expression => driver.eval(expression), script), expected, label);
      }
      await reference.close();
      await driver.close();
      driver = undefined;
    }
  } finally {
    await browser?.close();
    await driver?.close();
    fs.rmSync(work, { recursive: true, force: true });
  }
});
