// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { setTimeout as sleep } from "node:timers/promises";
import path from "node:path";
import { checkIframeFocus } from "./linux-menu-window-driver.mjs";
import { PNG } from "pngjs";
import { SquarkDriver } from "../../../../tests/compat/src/squark-driver.mjs";

const [runtime, pack, output] = process.argv.slice(2);
const driver = await SquarkDriver.launch({binaryPath: runtime, args: [pack], width: 420, height: 300, headless: false});
const native = "globalThis[Symbol.for('strange-quark.native')].window";
async function until(read, reason) {
  for (let n = 0; n < 200; n++) {
    const value = await read();
    if (value) return value;
    await sleep(25);
  }
  assert.fail(`${reason}: ${JSON.stringify(await driver.eval("[log, errors]"))}\n${driver.stderrText()}`);
}
const wait = expression => until(() => driver.eval(expression), expression);
const view = async () => (await driver.request("menu.get", {presentation:true})).menu;
const appColor = [35, 66, 97, 255];
function color(image, x, y) {
  const i = 4 * (Math.floor(y) * image.width + Math.floor(x));
  return [...image.data.subarray(i, i + 4)];
}

try {
  await checkIframeFocus(driver);
  await driver.eval(`${native}.setMenu(null), true`);
  await until(async () => (await view()) === null, "clear initial menu");
  await driver.waitForIdle();
  await driver.eval(`(() => {
    document.body.style.cssText = "background:rgb(35,66,97);margin:0;min-height:100vh";
    document.getElementById("editor").style.cssText = "position:fixed;right:5px;bottom:5px;width:80px";
    globalThis.presses = [];
    document.addEventListener("pointerdown", e => presses.push(["down",e.clientY]));
    document.addEventListener("pointerup", e => presses.push(["up",e.clientY]));
    document.getElementById("editor").value = "selected";
    document.getElementById("editor").focus();
    return true;
  })()`);
  const fullHeight = await driver.eval("innerHeight");
  await driver.eval(`${native}.setMenu([{ label: "&File", submenu: [
    {label:"&More", submenu:[{type:"checkbox", checked:false, id:"flag", label:"&Flag"}]},
    {role:"selectAll"}, {id:"save", label:"Save", accelerator:"Ctrl+S"}
  ]}]), true`);
  await wait(`innerHeight < ${fullHeight}`);
  await driver.waitForIdle();
  const [height, dpr, width] = await driver.eval("[innerHeight, devicePixelRatio, innerWidth]");
  const bar = fullHeight - height;
  assert.ok(bar > 5 && bar < fullHeight / 2);
  const capture = async name => {
    await driver.waitForIdle();
    return PNG.sync.read(await driver.screenshot(path.join(output, name + ".png")));
  };
  const closed = await capture("bar");
  const sample = (image, x, y) => color(image, x*dpr, y*dpr);
  assert.notDeepEqual(sample(closed, 120, bar/2), appColor);
  assert.deepEqual(sample(closed, 120, bar+8), appColor);
  await driver.press("s", {primary:true});
  await wait("log.includes('editor:save')");
  await driver.click({x: 18, y: bar/2});
  await driver.waitForIdle();
  await driver.move(45, bar*1.5);
  const opened = await capture("nested");
  // Locate the right edge of the nested menu on a line through its first row.
  const y = Math.floor(bar*1.5);
  let right = Math.min(400, width-1);
  while (right > 0 && sample(opened, right, y).every((v,i) => v === appColor[i])) right--;
  assert.ok(right > 170, `nested popup ends at ${right} CSS px`);
  await driver.click({x: right-15, y});
  await wait("log.includes('menu:flag')");
  assert.equal((await view()).items[0].submenu[0].submenu[0].checked, true);
  await driver.press("F10"); await driver.press("ArrowDown"); await driver.press("ArrowDown"); await driver.press("Enter");
  await wait("document.querySelector('#editor').selectionEnd === 8 && document.querySelector('#editor').selectionStart === 0");
  await driver.press("F10"); await driver.press("ArrowDown");
  await driver.waitForIdle();
  const outside = {x: width-20, y: bar+95};
  await driver.click(outside); await driver.waitForIdle();
  assert.deepEqual(await driver.eval("presses"), []);
  await driver.click(outside); await driver.waitForIdle();
  const presses = await driver.eval("presses");
  assert.deepEqual(presses.map(([kind]) => kind), ["down", "up"]);
  for (const [, localY] of presses) assert.ok(Math.abs(localY-95) < .001);
  const editor = await driver.queryRect("#editor");
  assert.ok(Math.abs(editor.y - bar - await driver.eval("document.querySelector('#editor').getBoundingClientRect().top")) < .001);
  assert.equal(await driver.eval("log.includes('menu:save')"), false);

  // Keep a nested popup open across the resize. It must still be hit-testable
  // when the new width requires it to flip to the left of its parent.
  await driver.press("F10"); await driver.press("ArrowDown"); await driver.press("ArrowRight");
  await driver.eval(`${native}.setZoom(2), true`);
  await wait(`devicePixelRatio > ${dpr} * 1.8`);
  await driver.waitForIdle();
  const [zoomHeight, zoomDpr, zoomWidth] = await driver.eval("[innerHeight, devicePixelRatio, innerWidth]");
  const resized = await capture("resized");
  assert.ok(Math.abs((zoomHeight + bar)*zoomDpr - resized.height) <= zoomDpr);
  const flagX = zoomWidth <= right ? 30 : right-15;
  await driver.click({x:flagX, y});
  await wait("log.filter(e => e === 'menu:flag').length === 2");
  assert.equal((await view()).items[0].submenu[0].submenu[0].checked, false);
  await driver.press("F10"); await driver.press("Escape");
  await driver.eval(`${native}.setZoom(1), true`);
  await wait(`devicePixelRatio === ${dpr}`);
  const child = (await driver.request("window.open", {url:"/second"})).windowId;
  const target = (method, params = {}) => driver.request(method, params, {windowId:child});
  await until(async () => (await driver.request("window.list")).windows.some(w => w.windowId === child && w.ready), "second window");
  await target("dom.eval", {script: `${native}.setMenu([{label:"Second",id:"other"}]), true`});
  await until(async () => (await target("menu.get", {presentation:true})).menu?.items[0]?.label === "Second", "second menu");
  await target("frame.waitIdle", {frames:2});
  for (const kind of ["down","up"]) {
    await target("input.pointer", {kind, x:18, y:bar/2, button:0, buttons:kind === "down" ? 1 : 0, pointerId:1, modifiers:0});
  }
  await until(async () => (await target("dom.eval", {script:"log.includes('menu:other')"})).value, "second window activation");
  assert.equal(await driver.eval("log.includes('menu:other')"), false);
  assert.equal((await view()).items[0].submenu[0].submenu[0].checked, false);
  await target("window.requestClose");
  await driver.waitForIdle();
  await driver.request("input.pointer", {kind:"down", x:18, y:bar/2, button:0, buttons:1, pointerId:1, modifiers:0});
  const beforeClear = await driver.eval("presses.length");
  await driver.eval(`${native}.setMenu([]), true`);
  await until(async () => await view() === null, "empty menu retired");
  await driver.waitForIdle();
  // The tiling compositor can resize windows as their siblings open and close.
  const empty = await capture("empty");
  const [emptyHeight, emptyScale] = await driver.eval("[innerHeight, devicePixelRatio]");
  assert.ok(Math.abs(emptyHeight*emptyScale-empty.height) <= emptyScale);
  assert.deepEqual(sample(empty,120,5), appColor);
  await driver.request("input.pointer", {kind:"up", x:100, y:60, button:0, buttons:0, pointerId:1, modifiers:0});
  await driver.waitForIdle();
  assert.equal(await driver.eval("presses.length"), beforeClear, "an up after retirement cannot reach the app");
  assert.equal(await driver.eval("log.filter(e => e === 'menu:flag').length"), 2);
} catch (error) {
  console.error(driver.stderrText());
  throw error;
} finally {
  await driver.close();
}
