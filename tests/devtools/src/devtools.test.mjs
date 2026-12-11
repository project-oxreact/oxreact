// SPDX-License-Identifier: MIT
// `oxreact dev --react-devtools` against a scripted DevTools frontend: the
// real backend (react-devtools-core) runs inside the app, in the real runtime.
// Needs a Vulkan device, so it runs only when OXREACT_GPU_TESTS=1 (CI's
// lavapipe job) or OXREACT_NATIVE_DEV_TESTS=1.

import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";

import { Frontend, sleep } from "./bridge.mjs";
import { enabled, fixture, oxreactBin, start } from "./session.mjs";

const skip = enabled ? false : "set OXREACT_GPU_TESTS=1 to run the React DevTools tests";
const options = { timeout: 240_000, skip };

/** Waits for `condition` in the page, polling, because React commits asynchronously. */
async function until(check, what, timeout = 10_000) {
  const end = Date.now() + timeout;
  for (;;) {
    const value = await check();
    if (value) return value;
    if (Date.now() > end) assert.fail(`timed out waiting for ${what}`);
    await sleep(50);
  }
}

const json = async (driver, expression) => JSON.parse(await driver.eval(`JSON.stringify(${expression})`));

test("the component tree is the app's, with names, nesting and keys", options, async () => {
  const session = await start();
  try {
    const { frontend } = session;
    await frontend.ready();
    assert.deepEqual(frontend.outline(), [
      [
        "App",
        [
          "Context.Provider",
          ["Memo(Tag2)"],
          ["Item"],
          ["Item"],
          ["Item"],
          ["Box"],
          ["Scroller", ["Row"], ["Row"], ["Row"], ["Row"], ["Row"], ["Row"]],
          ["Heavy"],
          ["Framed"],
        ],
      ],
    ]);
    // Keys come from the list.
    assert.deepEqual(frontend.findAll("Item").map((item) => item.key), ["a", "b", "c"]);
    assert.equal(frontend.connections, 1);
    assert.equal(await session.driver.eval(`"rendererInterfaces" in window.__REACT_DEVTOOLS_GLOBAL_HOOK__`), true);
    // The portal into the same-origin iframe is in the tree too, because
    // React runs once, in the top window.
    await until(() => frontend.find("FramedContent"), "the portal's content to appear in the tree");
    // The backend leaves nothing on `window` besides the hook.
    assert.equal(await session.driver.eval("typeof ReactDevToolsBackend"), "undefined");
  } finally {
    await session.close();
  }
});

test("props, state and hooks are read, and follow the page", options, async () => {
  const session = await start();
  try {
    const { frontend, driver } = session;
    await frontend.ready();
    const app = frontend.find("App");
    const first = await frontend.inspect(app);
    assert.equal(first.type, "full-data");
    assert.deepEqual(first.value.hooks.data.map((hook) => [hook.name, hook.value]), [
      ["State", 0],
      ["State", 0],
      ["State", false],
    ]);
    assert.equal(first.value.rendererPackageName, "react-dom");
    assert.match(first.value.rendererVersion, /^19\./);
    // Source locations come from the component's stack through V8's frames.
    assert.equal(first.value.source[0], "App");
    assert.match(first.value.source[1], /\/src\/main\.jsx$/);

    const tag = frontend.find("Memo(Tag2)");
    const props = (await frontend.inspect(tag)).value.props.data;
    assert.deepEqual(props, { text: "seen 0" });

    await driver.click("#inc");
    await until(async () => (await driver.queryText("#inc")) === "count 1", "the click to render");
    const after = await frontend.inspect(app);
    assert.deepEqual(after.value.hooks.data.map((hook) => hook.value), [1, 0, false]);
    assert.deepEqual((await frontend.inspect(tag)).value.props.data, { text: "seen 1" });
  } finally {
    await session.close();
  }
});

test("editing a hook re-renders the page", options, async () => {
  const session = await start();
  try {
    const { frontend, driver } = session;
    await frontend.ready();
    const app = frontend.find("App");
    frontend.send("overrideValueAtPath", {
      type: "hooks",
      id: app.id,
      hookID: 0,
      rendererID: app.rendererID,
      path: [],
      value: 7,
    });
    await until(async () => (await driver.queryText("#inc")) === "count 7", "the edited state to render");
    assert.equal(await driver.queryText("#tag"), "seen 7");

    // Editing props reaches the child and survives a parent render of the same value.
    const tag = frontend.find("Memo(Tag2)");
    frontend.send("overrideValueAtPath", {
      type: "props",
      id: tag.id,
      rendererID: tag.rendererID,
      path: ["text"],
      value: "edited",
    });
    await until(async () => (await driver.queryText("#tag")) === "edited", "the edited prop to render");
  } finally {
    await session.close();
  }
});

test("a profiling session records commits with change descriptions and real durations", options, async () => {
  const session = await start();
  try {
    const { frontend, driver } = session;
    await frontend.ready();
    const rendererID = frontend.find("App").rendererID;
    // The portal's content mounts in an effect after the first commit; let it settle.
    await until(() => frontend.find("FramedContent"), "the portal's content");
    await sleep(500);
    frontend.send("startProfiling", { recordChangeDescriptions: true, recordTimeline: false });
    await frontend.next("profilingStatus", (status) => status === true || status?.isProfiling === true);
    await driver.click("#heavy");
    await until(async () => (await driver.queryText("#heavy-output")) === "heavy 1", "the heavy render");
    await driver.click("#inc");
    await until(async () => (await driver.queryText("#inc")) === "count 1", "the cheap render");
    frontend.send("stopProfiling");
    const from = frontend.events.length;
    frontend.send("getProfilingData", { rendererID });
    const data = await frontend.next("profilingData", () => true, { from });
    const [root] = data.dataForRoots;
    assert.equal(root.commitData.length, 2, "one commit per click");
    const [heavy, cheap] = root.commitData;
    // `Heavy` busy-waits 12 ms; the commit's own duration includes it.
    assert.ok(heavy.duration >= 11, `the heavy commit took ${heavy.duration} ms`);
    assert.ok(heavy.duration < 400, `the heavy commit took ${heavy.duration} ms`);
    assert.ok(cheap.duration < heavy.duration, `cheap ${cheap.duration} ms, heavy ${heavy.duration} ms`);
    const durations = new Map(heavy.fiberActualDurations);
    const heavyID = frontend.find("Heavy").id;
    assert.ok(durations.get(heavyID) >= 11, `Heavy's actual duration is ${durations.get(heavyID)}`);
    assert.ok(new Map(heavy.fiberSelfDurations).get(heavyID) >= 11, `Heavy's self duration is ${new Map(heavy.fiberSelfDurations).get(heavyID)}`);
    // Change descriptions say what changed: `Heavy`'s `round` prop, then App's hook.
    const changes = new Map(heavy.changeDescriptions);
    assert.deepEqual(changes.get(heavyID).props, ["round"]);
    assert.deepEqual(new Map(cheap.changeDescriptions).get(frontend.find("App").id).hooks, [0]);
    assert.ok(heavy.timestamp > 0 && cheap.timestamp > heavy.timestamp, `timestamps ${heavy.timestamp}, ${cheap.timestamp}`);
  } finally {
    await session.close();
  }
});

/** The overlay's content box and the target's, both in the top window's coordinates. */
async function highlightBoxes(driver, targetExpression) {
  return json(
    driver,
    `(() => {
      const target = ${targetExpression};
      const content = (element) => {
        const rect = element.getBoundingClientRect();
        const style = element.ownerDocument.defaultView.getComputedStyle(element);
        const edge = (side) => parseFloat(style["border" + side + "Width"]) + parseFloat(style["padding" + side]);
        let x = rect.left + edge("Left");
        let y = rect.top + edge("Top");
        let width = rect.width - edge("Left") - edge("Right");
        let height = rect.height - edge("Top") - edge("Bottom");
        // An element in a frame is placed by the frame's own box.
        const frame = element.ownerDocument.defaultView.frameElement;
        if (frame) {
          const frameRect = frame.getBoundingClientRect();
          x += frameRect.left + frame.clientLeft;
          y += frameRect.top + frame.clientTop;
        }
        return { x, y, width, height };
      };
      const overlays = [...document.body.children].filter((child) => child.style.zIndex === "10000000");
      if (overlays.length !== 1) return { overlays: overlays.length };
      const boxes = [...overlays[0].children].filter((child) => child.style.position === "fixed" && child.style.borderStyle === "solid");
      if (boxes.length === 0) return { overlays: 1, boxes: 0 };
      let innermost = boxes[0];
      while (innermost.firstElementChild) innermost = innermost.firstElementChild;
      const rect = innermost.getBoundingClientRect();
      return {
        overlays: 1,
        boxes: boxes.length,
        shown: { x: rect.left, y: rect.top, width: rect.width, height: rect.height },
        expected: content(target),
        label: overlays[0].textContent,
      };
    })()`,
  );
}

function near(actual, expected, what) {
  for (const key of ["x", "y", "width", "height"]) {
    assert.ok(
      Math.abs(actual[key] - expected[key]) <= 1,
      `${what}: ${key} is ${actual[key]}, expected ${expected[key]} (shown ${JSON.stringify(actual)}, expected ${JSON.stringify(expected)})`,
    );
  }
}

test("hover highlights match the element's boxes, in a scroller, in a frame and with margin, border and padding", options, async () => {
  const session = await start();
  try {
    const { frontend, driver } = session;
    await frontend.ready();
    const highlight = (name, displayName = name) => {
      const element = frontend.find(name);
      frontend.send("highlightHostInstance", {
        id: element.id,
        rendererID: element.rendererID,
        scrollIntoView: false,
        displayName,
        hideAfterTimeout: false,
        openBuiltinElementsPanel: false,
      });
    };
    const overlayCount = () => driver.eval(`[...document.body.children].filter((c) => c.style.zIndex === "10000000").length`);

    // Margin 12/20, border 3, padding 8/10: three nested boxes around the content.
    highlight("Box");
    await until(async () => (await overlayCount()) === 1, "the overlay for Box");
    let boxes = await highlightBoxes(driver, `document.getElementById("box")`);
    assert.equal(boxes.boxes, 1);
    near(boxes.shown, boxes.expected, "Box content");
    assert.deepEqual([boxes.expected.width, boxes.expected.height], [220, 16]);
    assert.match(boxes.label, /Box/);
    const margins = await json(
      driver,
      `(() => { const outer = [...document.body.children].find((c) => c.style.zIndex === "10000000").children[1]; return [outer.style.borderTopWidth, outer.style.borderLeftWidth, outer.firstElementChild.style.borderTopWidth, outer.firstElementChild.firstElementChild.style.borderTopWidth]; })()`,
    );
    assert.deepEqual(margins, ["12px", "20px", "3px", "8px"], "margin, border and padding");

    // Removed again when the frontend clears it.
    frontend.send("clearHostInstanceHighlight");
    await until(async () => (await overlayCount()) === 0, "the overlay to go");

    // A scrolled element.
    const unscrolled = (await json(driver, `document.getElementById("row-4").getBoundingClientRect()`)).y;
    await driver.eval(`document.getElementById("scroller").scrollTop = 90; 0`);
    await until(async () => (await driver.eval(`document.getElementById("scroller").scrollTop`)) === 90, "the scroll");
    const rows = frontend.findAll("Row");
    const rowEl = rows[3];
    frontend.send("highlightHostInstance", {
      id: rowEl.id,
      rendererID: rowEl.rendererID,
      scrollIntoView: false,
      displayName: "Row",
      hideAfterTimeout: false,
      openBuiltinElementsPanel: false,
    });
    await until(async () => (await overlayCount()) === 1, "the overlay for Row");
    boxes = await highlightBoxes(driver, `document.getElementById("row-4")`);
    near(boxes.shown, boxes.expected, "scrolled Row");
    assert.ok(Math.abs(unscrolled - boxes.expected.y - 90) <= 1, `the row scrolled up by 90 (from ${unscrolled} to ${boxes.expected.y})`);
    frontend.send("clearHostInstanceHighlight");
    await until(async () => (await overlayCount()) === 0, "the overlay to go");

    // An element in a same-origin iframe: placed by the frame's offset.
    await until(() => frontend.find("FramedContent"), "the portal");
    highlight("FramedContent");
    await until(async () => (await overlayCount()) === 1, "the overlay for the framed element");
    boxes = await highlightBoxes(
      driver,
      `document.querySelector("iframe").contentDocument.getElementById("framed")`,
    );
    near(boxes.shown, boxes.expected, "framed content");
    assert.ok(boxes.expected.x > 3, "inside the frame's own offset");
    frontend.send("clearHostInstanceHighlight");
    await until(async () => (await overlayCount()) === 0, "the overlay to go");
  } finally {
    await session.close();
  }
});

test("the picker highlights what is hovered and selects the component that owns the clicked node", options, async () => {
  const session = await start();
  try {
    const { frontend, driver } = session;
    await frontend.ready();
    await driver.eval(`window.__clicks = 0; document.getElementById("inc").addEventListener("click", () => { window.__clicks += 1; }); 0`);
    frontend.send("startInspectingHost", false);
    await sleep(300);

    const box = await json(driver, `document.getElementById("box").getBoundingClientRect()`);
    await driver.move(box.x + 5, box.y + 5);
    await until(
      async () =>
        (await driver.eval(
          `[...document.body.children].some((c) => c.style.zIndex === "10000000" && /Box/.test(c.textContent))`,
        )) === true,
      "the hover overlay to name Box",
    );

    const from = frontend.events.length;
    await driver.click("#box");
    const selected = await frontend.next("selectElement", () => true, { from });
    assert.equal(selected, frontend.find("Box").id);
    await frontend.next("stopInspectingHost", (reason) => reason === true, { from });
    // The overlay is gone, and the page never saw the click.
    await until(
      async () => (await driver.eval(`[...document.body.children].filter((c) => c.style.zIndex === "10000000").length`)) === 0,
      "the overlay to go after picking",
    );
    // The page's own handlers were not called by the picking click, and work again after.
    await driver.click("#inc");
    await until(async () => (await driver.queryText("#inc")) === "count 1", "the page to react to a click again");
    assert.equal(await driver.eval("window.__clicks"), 1, "only the click after picking reached the page");
  } finally {
    await session.close();
  }
});

test("without the flag there is no hook, no backend and no connection", options, async () => {
  const frontend = await Frontend.listen();
  const session = await start({ frontend, flags: [] });
  try {
    await sleep(1500);
    // Vite's React plugin installs a minimal hook for Fast Refresh; DevTools' own has `rendererInterfaces`.
    assert.equal(await session.driver.eval(`"rendererInterfaces" in (window.__REACT_DEVTOOLS_GLOBAL_HOOK__ ?? {})`), false);
    assert.equal(await session.driver.queryText("#inc"), "count 0");
    assert.equal(frontend.connections, 0);
    assert.equal(frontend.events.length, 0);
    const pack = fs.readFileSync(path.join(session.work, "dev.oxpak"));
    assert.ok(!pack.includes("__REACT_DEVTOOLS_GLOBAL_HOOK__"), "the dev pack has no DevTools code");
  } finally {
    await session.close();
  }
});

test("the environment variable does what the flag does", options, async () => {
  const frontend = await Frontend.listen();
  const session = await start({
    frontend,
    flags: [],
    env: { OXREACT_REACT_DEVTOOLS: `127.0.0.1:${frontend.port}` },
  });
  try {
    await frontend.ready();
    assert.ok(frontend.find("App"));
  } finally {
    await session.close();
  }
});

test(
  "a window the app opens is not instrumented, so the frontend keeps the first window",
  { timeout: 240_000, skip: process.env.OXREACT_WINDOW_TESTS === "1" ? false : "set OXREACT_WINDOW_TESTS=1 to run with real windows" },
  async () => {
    // Headless runs expose only the primary window, so this one needs a window system.
    const session = await start({ headless: false });
    try {
      const { frontend, driver } = session;
      await frontend.ready();
      // The compositor may still be sizing the new window when the first click
      // arrives, and a click that misses the page opens nothing: click until it lands.
      await until(async () => {
        if ((await driver.eval("String(window.__opened)")) !== "undefined") return true;
        await driver.click("#open-window");
        await sleep(300);
        return false;
      }, "the button's click to reach the page");
      const aux = await until(
        async () => (await driver.request("window.list", {})).windows.find((window) => window.windowId !== "1" && window.ready),
        "the second window",
      );
      const hook = await driver.request(
        "dom.eval",
        { script: `JSON.stringify(["rendererInterfaces" in (window.__REACT_DEVTOOLS_GLOBAL_HOOK__ ?? {}), window.name])` },
        { windowId: aux.windowId },
      );
      assert.deepEqual(JSON.parse(hook.value), [false, "aux"], "the second window has no DevTools backend");
      await sleep(2500);
      assert.equal(frontend.connections, 1, "only the first window connected");
      assert.equal(frontend.roots.size, 1);
    } finally {
      await session.close();
    }
  },
);

test(
  "a noopener window, which has no opener and no name, is not taken for the first",
  { timeout: 240_000, skip: process.env.OXREACT_WINDOW_TESTS === "1" ? false : "set OXREACT_WINDOW_TESTS=1 to run with real windows" },
  async () => {
    const session = await start({ headless: false });
    try {
      const { frontend, driver } = session;
      await frontend.ready();
      await driver.eval(
        `document.querySelector("#open-window").addEventListener("click", (e) => { e.stopImmediatePropagation(); window.open(location.href, "_blank", "noopener"); }, { capture: true }); 0`,
      );
      const aux = await until(async () => {
        await driver.click("#open-window");
        await sleep(300);
        return (await driver.request("window.list", {})).windows.find((window) => window.windowId !== "1" && window.ready);
      }, "the noopener window");
      const state = await driver.request(
        "dom.eval",
        { script: `JSON.stringify([window.name, window.opener === null, "rendererInterfaces" in (window.__REACT_DEVTOOLS_GLOBAL_HOOK__ ?? {})])` },
        { windowId: aux.windowId },
      );
      assert.deepEqual(JSON.parse(state.value), ["", true, false], "nothing tells it apart but the host");
      await sleep(2500);
      assert.equal(frontend.connections, 1, "the first window keeps the frontend");
      assert.equal(frontend.roots.size, 1);
    } finally {
      await session.close();
    }
  },
);

/** Runs `oxreact dev` until `stop(stderr)` says so, then ends it; returns what it wrote to stderr. */
async function dev(args, { cwd, stop, binary = oxreactBin }) {
  const child = spawn(binary, ["dev", ...args], { cwd, stdio: ["ignore", "ignore", "pipe"] });
  let stderr = "";
  const exited = new Promise((resolve) => child.once("close", (code) => resolve(code)));
  const timer = setTimeout(() => child.kill("SIGKILL"), 60_000);
  child.stderr.on("data", (chunk) => {
    stderr += chunk;
    if (stop(stderr)) child.kill("SIGKILL");
  });
  const code = await exited;
  clearTimeout(timer);
  return { code, stderr };
}

test("a missing react-devtools-core fails at once with how to install it", { skip }, async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "oxreact-devtools-bare-"));
  try {
    // A copy of the binary outside the checkout, so no node_modules above it has the package.
    const binary = path.join(dir, path.basename(oxreactBin));
    fs.copyFileSync(oxreactBin, binary);
    fs.chmodSync(binary, 0o755);
    const app = path.join(dir, "app");
    fs.mkdirSync(app);
    fs.writeFileSync(path.join(app, "index.html"), "<!doctype html><title>x</title>");
    fs.writeFileSync(path.join(app, "package.json"), '{"name":"bare","private":true}');
    const { code, stderr } = await dev([app, "--react-devtools"], { cwd: dir, stop: () => false, binary });
    assert.notEqual(code, 0);
    assert.match(stderr, /react-devtools-core/);
    assert.match(stderr, /npm i -D react-devtools-core@8/);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test("a host other than this machine is used when named, and says so", { skip, timeout: 120_000 }, async () => {
  const warned = (text) => text.includes("which is not this machine");
  const remote = await dev([fixture, "--port", "0", "--react-devtools=192.0.2.1:8097"], {
    cwd: fixture,
    stop: warned,
  });
  assert.match(remote.stderr, /ws:\/\/192\.0\.2\.1:8097, which is not this machine/);
});

test("a bad value is a usage error naming the flag", { skip }, async () => {
  const { code, stderr } = await dev([fixture, "--react-devtools=host:99999"], { cwd: fixture, stop: () => false });
  assert.notEqual(code, 0);
  assert.match(stderr, /invalid --react-devtools value/);
});
