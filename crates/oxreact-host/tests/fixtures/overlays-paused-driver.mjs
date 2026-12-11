// SPDX-License-Identifier: MIT
//
// A screenshot of a window whose document is paused in the debugger shows
// the overlays as they are now: clearing the mask while paused takes the
// outlines out of the next capture, which equals the baseline taken before
// they were ever on.

import assert from "node:assert/strict";
import net from "node:net";
import { once } from "node:events";

import { PNG } from "pngjs";

import { OxreactDriver } from "../../../../tests/compat/src/oxreact-driver.mjs";
import { Client } from "../../../oxreact-js/tests/fixtures/cdp.mjs";

const [runtime, pack] = process.argv.slice(2);

const probe = net.createServer();
probe.listen(0, "127.0.0.1");
await once(probe, "listening");
const port = probe.address().port;
await new Promise((resolve) => probe.close(resolve));

const driver = await OxreactDriver.launch({
  binaryPath: runtime,
  args: [pack, `--inspect=${port}`],
  width: 320,
  height: 220,
  headless: false,
});
try {
  await driver.eval(
    "document.body.style.margin='0';document.body.innerHTML='<div style=\"width:120px;height:80px;background:white\"></div>';0",
  );
  const shot = async () => {
    await driver.waitForIdle();
    return PNG.sync.read(await driver.screenshot()).data;
  };
  const baseline = await shot();
  await driver.setOverlays("layout-all");
  const outlined = await shot();
  assert.ok(!outlined.equals(baseline), "layout-all draws outlines");

  const [target] = await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();
  const client = await Client.open(target.webSocketDebuggerUrl);
  try {
    await client.call("Debugger.enable");
    await client.eval("setTimeout(() => { debugger; }, 10); 0");
    await client.event("Debugger.paused");
    await driver.setOverlays("none");
    assert.deepEqual(await driver.overlays(), []);
    await new Promise((resolve) => setTimeout(resolve, 250));
    const paused = PNG.sync.read(await driver.screenshot()).data;
    assert.ok(
      !paused.equals(outlined),
      "a capture while paused still has the cleared overlay's outlines",
    );
    assert.ok(paused.equals(baseline), "the paused capture is the baseline");
  } finally {
    await client.call("Debugger.resume");
    client.socket.close();
    await client.closed;
  }
} finally {
  await driver.close();
}
