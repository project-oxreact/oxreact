// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { OxreactDriver } from "../../../../tests/compat/src/oxreact-driver.mjs";

const [binaryPath, pack] = process.argv.slice(2);
const driver = await OxreactDriver.launch({
  binaryPath, args: [pack], width: 400, height: 320,
  // The drag starts at a fixed point inside the child viewport thumb.
  env: { OXREACT_VISIBLE_SCROLLBARS: "1", OXREACT_TEST_CLASSIC_SCROLLBARS: "1" },
});
try {
  await driver.eval(`(() => {
    document.body.style.height = '1200px';
    function frame(left) {
      const f = document.body.appendChild(document.createElement('iframe'));
      f.style.cssText = 'border:0;position:absolute;top:30px;width:120px;height:120px;left:'+left+'px';
      const d = f.contentDocument;
      d.body.style.cssText = 'margin:0;height:600px';
      const sheet = d.head.appendChild(d.createElement('style'));
      sheet.textContent = 'html{overflow-y:scroll}::-webkit-scrollbar{width:20px}::-webkit-scrollbar-thumb{background:red}';
      return f.contentWindow;
    }
    globalThis.leftFrame = frame(20);
    globalThis.rightFrame = frame(200);
    globalThis.presses = [];
    globalThis.wheels = [];
    for (const [name, win] of [['root',window],['left',leftFrame],['right',rightFrame]]) {
      for (const type of ['pointerdown','pointerup']) {
        win.addEventListener(type, e => presses.push([name,type,e.clientX,e.screenX]), true);
      }
    }
    rightFrame.addEventListener('wheel', e=>{ wheels.push([e.clientX,e.screenX]);e.preventDefault() },{passive:false});
  })()`);
  await driver.waitForIdle(3);
  await driver.wheel(220, 70, 0, 50);
  await driver.waitForIdle(3);
  assert.deepEqual(await driver.eval('[wheels,rightFrame.scrollY,scrollY]'), [[[20, 220]], 0, 0]);

  // Grab the child viewport thumb and release outside its right edge.
  await driver.drag({x:130, y:42}, {x:180, y:100});
  await driver.waitForIdle(3);
  assert.deepEqual(await driver.eval('presses'), [
    ['left','pointerdown',110,130], ['left','pointerup',160,180],
  ]);
  assert.ok(await driver.eval('leftFrame.scrollY > 0 && rightFrame.scrollY === 0 && scrollY === 0'));

  await driver.eval('leftFrame.scrollTo(0,10000)');
  await driver.waitForIdle(3);
  const before = await driver.eval('leftFrame.scrollY');
  await driver.wheel(40, 70, 0, 45);
  await driver.waitForIdle(3);
  assert.deepEqual(await driver.eval('[leftFrame.scrollY,rightFrame.scrollY,scrollY]'), [before,0,45]);
} finally {
  await driver.close();
}
