// SPDX-License-Identifier: MIT
// The forced-layout detector and React DevTools both need React's DevTools
// hook. The detector's render-phase signal comes through the hook's `inject`,
// so it must survive the backend replacing the hook it installs first.
// Needs a Vulkan device: OXREACT_GPU_TESTS=1 or OXREACT_NATIVE_DEV_TESTS=1.

import assert from "node:assert/strict";
import test from "node:test";

import { Frontend, sleep } from "./bridge.mjs";
import { enabled, start } from "./session.mjs";

const skip = enabled ? false : "set OXREACT_GPU_TESTS=1 to run the React DevTools tests";
const options = { timeout: 240_000, skip };

async function until(check, what, timeout = 10_000) {
  const end = Date.now() + timeout;
  for (;;) {
    const value = await check();
    if (value) return value;
    if (Date.now() > end) assert.fail(`timed out waiting for ${what}`);
    await sleep(50);
  }
}

const renderWarning = /Forced synchronous layout during render of Measure:/;

async function measure(session) {
  await session.driver.waitForSelector("#measure");
  await session.driver.click("#measure");
  await session.driver.waitForSelector("#measured");
}

test("the detector alone tells a render-phase read from a plain one", options, async () => {
  const frontend = await Frontend.listen();
  const session = await start({ frontend, flags: ["--forced-layout"] });
  try {
    await measure(session);
    await until(() => renderWarning.test(session.driver.stderrText()), "the render-phase warning");
    assert.equal(frontend.connections, 0);
  } finally {
    await session.close();
  }
});

test("with React DevTools too, the render phase is still told apart and the tree and profiler work", options, async () => {
  const frontend = await Frontend.listen();
  const session = await start({
    frontend,
    flags: ["--forced-layout", `--react-devtools=127.0.0.1:${frontend.port}`],
  });
  try {
    const { driver } = session;
    await frontend.ready();
    // The real hook, not the detector's minimal one, is installed.
    assert.equal(await driver.eval(`"rendererInterfaces" in window.__REACT_DEVTOOLS_GLOBAL_HOOK__`), true);
    assert.equal(await driver.eval(`"__oxreactHook" in window.__REACT_DEVTOOLS_GLOBAL_HOOK__`), false);

    frontend.send("startProfiling", { recordChangeDescriptions: true, recordTimeline: false });
    await frontend.next("profilingStatus", (status) => status === true || status?.isProfiling === true);
    await measure(session);

    // The detector still names the component that was rendering.
    await until(() => renderWarning.test(driver.stderrText()), "the render-phase warning with DevTools attached");

    // The tree gained the component and the profiler recorded the commit.
    await until(() => frontend.find("Measure"), "Measure in the DevTools tree");
    frontend.send("stopProfiling");
    const from = frontend.events.length;
    frontend.send("getProfilingData", { rendererID: frontend.find("App").rendererID });
    const data = await frontend.next("profilingData", () => true, { from });
    const measureID = frontend.find("Measure").id;
    const commits = data.dataForRoots[0].commitData;
    assert.ok(
      commits.some((commit) => commit.fiberActualDurations.some(([id]) => id === measureID)),
      "a recorded commit rendered Measure",
    );
    assert.equal(frontend.connections, 1);
  } finally {
    await session.close();
  }
});

test("DevTools alone reports no forced layout", options, async () => {
  const frontend = await Frontend.listen();
  const session = await start({ frontend });
  try {
    await frontend.ready();
    await measure(session);
    await sleep(500);
    assert.ok(!/Forced synchronous layout/.test(session.driver.stderrText()));
    await until(() => frontend.find("Measure"), "Measure in the DevTools tree");
  } finally {
    await session.close();
  }
});
