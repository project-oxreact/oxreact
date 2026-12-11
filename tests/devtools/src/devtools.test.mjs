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
import zlib from "node:zlib";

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

/** Decodes an 8-bit, non-interlaced RGB or RGBA PNG, which is what the runtime's screenshots are. */
function decodePng(buffer) {
  assert.equal(buffer.subarray(1, 4).toString("latin1"), "PNG");
  let width = 0;
  let height = 0;
  let channels = 0;
  const parts = [];
  for (let at = 8; at < buffer.length; ) {
    const length = buffer.readUInt32BE(at);
    const type = buffer.subarray(at + 4, at + 8).toString("latin1");
    const body = buffer.subarray(at + 8, at + 8 + length);
    if (type === "IHDR") {
      width = body.readUInt32BE(0);
      height = body.readUInt32BE(4);
      assert.equal(body[8], 8, "8-bit PNG");
      assert.equal(body[12], 0, "not interlaced");
      channels = { 2: 3, 6: 4 }[body[9]];
      assert.ok(channels, `colour type ${body[9]}`);
    } else if (type === "IDAT") {
      parts.push(body);
    }
    at += 12 + length;
  }
  const raw = zlib.inflateSync(Buffer.concat(parts));
  const stride = width * channels;
  const out = Buffer.alloc(stride * height);
  for (let y = 0; y < height; y++) {
    const filter = raw[y * (stride + 1)];
    const line = raw.subarray(y * (stride + 1) + 1, (y + 1) * (stride + 1));
    for (let x = 0; x < stride; x++) {
      const left = x >= channels ? out[y * stride + x - channels] : 0;
      const up = y > 0 ? out[(y - 1) * stride + x] : 0;
      const upLeft = y > 0 && x >= channels ? out[(y - 1) * stride + x - channels] : 0;
      let predictor = 0;
      if (filter === 1) predictor = left;
      else if (filter === 2) predictor = up;
      else if (filter === 3) predictor = (left + up) >> 1;
      else if (filter === 4) {
        const estimate = left + up - upLeft;
        const [dl, du, dul] = [Math.abs(estimate - left), Math.abs(estimate - up), Math.abs(estimate - upLeft)];
        predictor = dl <= du && dl <= dul ? left : du <= dul ? up : upLeft;
      }
      out[y * stride + x] = (line[x] + predictor) & 255;
    }
  }
  return { width, height, channels, pixel: (x, y) => [...out.subarray(y * stride + x * channels, y * stride + x * channels + 3)] };
}

test("highlight updates draws a click-through popover canvas over the page, at the updated node", options, async () => {
  const session = await start();
  try {
    const { frontend, driver } = session;
    await frontend.ready();
    // Real input must still reach the page through the canvas.
    await driver.eval(
      `window.__trusted = 0; document.getElementById("inc").addEventListener("click", (e) => { if (e.isTrusted) window.__trusted += 1; }); 0`,
    );
    frontend.send("setTraceUpdatesEnabled", true);
    await sleep(300);
    // A highlight lasts a quarter of a second, so keep rendering while it is looked at. Only Box
    // renders on a tick, so its div is the one node that is highlighted.
    await driver.eval(`window.__pump = setInterval(() => window.__tickBox(), 80); 0`);
    const shown = `(() => { const c = document.documentElement.firstElementChild; return !!c && c.localName === "canvas" && c.matches(":popover-open"); })()`;
    await until(async () => (await driver.eval(shown)) === true, "the highlight canvas to be showing");
    // The pump keeps the page busy, so there is no idle frame to wait for: give it a few.
    await sleep(400);

    const state = await json(
      driver,
      `(() => {
        const canvas = document.documentElement.firstElementChild;
        const style = getComputedStyle(canvas);
        const rect = canvas.getBoundingClientRect();
        const node = document.getElementById("box").getBoundingClientRect();
        const at = document.elementsFromPoint(node.left + node.width / 2, node.top + node.height / 2);
        return {
          popover: canvas.getAttribute("popover"),
          position: style.position,
          pointerEvents: style.pointerEvents,
          rect: { x: rect.x, y: rect.y, width: rect.width, height: rect.height },
          viewport: { width: innerWidth, height: innerHeight },
          client: { width: document.documentElement.clientWidth, height: document.documentElement.clientHeight },
          padding: parseFloat(style.paddingLeft),
          open: document.querySelectorAll(":popover-open").length,
          hitCanvas: at.includes(canvas),
          hitNode: at[0] === document.getElementById("box"),
          node: { x: node.left, y: node.top, width: node.width, height: node.height },
        };
      })()`,
    );
    assert.equal(state.popover, "manual");
    assert.equal(state.position, "fixed");
    assert.equal(state.pointerEvents, "none");
    // The backend sizes the canvas to the window in CSS pixels, and the user-agent style of a popover
    // adds its 0.25em padding (4px) around the content and centres it with auto margins in the fixed
    // containing block, which excludes scrollbars. Chromium lays the same markup out the same way
    // (900x613 viewport: 908x621 at x 0, y -4), so the canvas covers the viewport and runs over it.
    assert.equal(state.padding, 4);
    const width = state.viewport.width + 2 * state.padding;
    const height = state.viewport.height + 2 * state.padding;
    assert.deepEqual(state.rect, {
      // With negative free space an auto left margin is 0 (left to right), as in Chromium's x 0.
      x: Math.max(0, (state.client.width - width) / 2),
      y: (state.client.height - height) / 2,
      width,
      height,
    });
    assert.ok(state.rect.x <= 0 && state.rect.y <= 0, "the canvas starts at or above the viewport's corner");
    assert.ok(state.rect.x + width >= state.client.width && state.rect.y + height >= state.client.height, "and reaches its far edges");
    assert.equal(state.open, 1, "only the highlight canvas is a showing popover");
    assert.equal(state.hitCanvas, false, "the canvas is not hit at a point inside the highlight");
    assert.equal(state.hitNode, true, "the page's own element is hit there");

    // The frame shows the highlight. Compare it with the frame after the highlight has expired.
    const withHighlight = decodePng(await driver.screenshot());
    assert.equal(await driver.eval(shown), true, "the highlight was still showing for the screenshot");
    await driver.eval(`clearInterval(window.__pump); 0`);
    await until(
      async () => (await driver.eval(`!document.documentElement.firstElementChild.matches(":popover-open")`)) === true,
      "the highlight to expire and hide the canvas",
      8000,
    );
    await driver.waitForIdle(3);
    const without = decodePng(await driver.screenshot());
    assert.equal(withHighlight.width, without.width);
    assert.equal(withHighlight.width, state.viewport.width, "screenshots are in CSS pixels");
    const differs = (x, y) => {
      const [a, b] = [withHighlight.pixel(x, y), without.pixel(x, y)];
      return Math.max(...a.map((value, index) => Math.abs(value - b[index]))) > 40;
    };
    // The backend draws in the canvas's coordinates, so its outline lies where the node is plus
    // the canvas's content origin: this canvas is not at the window's corner, in Chromium either.
    const origin = { x: state.rect.x + state.padding, y: state.rect.y + state.padding };
    const left = Math.round(state.node.x + origin.x);
    const top = Math.round(state.node.y + origin.y);
    const right = Math.round(state.node.x + state.node.width - 1 + origin.x);
    const bottom = Math.round(state.node.y + state.node.height - 1 + origin.y);
    const near = (check) => {
      let found = 0;
      let samples = 0;
      for (const [along, across] of check) {
        samples++;
        if (across.some(([x, y]) => differs(x, y))) found++;
      }
      return [found, samples];
    };
    const edges = {
      top: [], bottom: [], left: [], right: [],
    };
    for (let x = left + Math.floor((right - left) / 4); x < right - Math.floor((right - left) / 4); x++) {
      edges.top.push([x, [-1, 0, 1].map((d) => [x, top + d])]);
      edges.bottom.push([x, [-1, 0, 1].map((d) => [x, bottom + d])]);
    }
    for (let y = top + Math.floor((bottom - top) / 4); y < bottom - Math.floor((bottom - top) / 4); y++) {
      edges.left.push([y, [-1, 0, 1].map((d) => [left + d, y])]);
      edges.right.push([y, [-1, 0, 1].map((d) => [right + d, y])]);
    }
    for (const [name, samples] of Object.entries(edges)) {
      const [found, total] = near(samples);
      assert.ok(total > 0 && found >= total * 0.9, `the outline is drawn along the ${name} edge, offset by the canvas origin (${found} of ${total})`);
    }
    // Nothing else changed: above the box's top left corner is the name label, and the rest of the
    // frame is the page as it was.
    const inside = (x, y) => x >= left - 3 && x <= right + 3 && y >= top - 3 && y <= bottom + 3;
    const label = (x, y) => x >= left - 3 && x <= left + 200 && y >= top - 20 && y <= top + 3;
    // The scrollbars are left out: a fixed box larger than the window, as this canvas is by its
    // padding, makes the root scroll here and not in Chromium (see the todo test below).
    const gutter = (x, y) => x >= state.client.width || y >= state.client.height;
    let stray = 0;
    for (let y = 0; y < withHighlight.height; y++) {
      for (let x = 0; x < withHighlight.width; x++) if (!inside(x, y) && !label(x, y) && !gutter(x, y) && differs(x, y)) stray++;
    }
    assert.equal(stray, 0, "the highlight draws only the outline and its label");
    let labelPixels = 0;
    for (let y = top - 12; y < top - 2; y++) for (let x = left + 2; x < left + 14; x++) if (differs(x, y)) labelPixels++;
    assert.ok(labelPixels > 60, `the label is drawn above the node's top left corner (${labelPixels} of 100 pixels differ)`);

    // Real input goes through the canvas to the page, which renders App and so highlights what it
    // renders, with the canvas showing.
    await driver.click("#inc");
    await until(async () => (await driver.eval("window.__trusted")) >= 1, "a real click to reach the page through the canvas");
    await until(async () => (await driver.eval(shown)) === true, "the highlight canvas to show again after the click");

    // Turning it off removes the canvas from the page.
    frontend.send("setTraceUpdatesEnabled", false);
    await until(
      async () => (await driver.eval(`document.documentElement.firstElementChild.localName !== "canvas"`)) === true,
      "the highlight canvas to be removed",
    );
  } finally {
    await session.close();
  }
});

test(
  "highlight updates leaves the page's scrolling alone, as in Chromium",
  {
    ...options,
    // A position: fixed box larger than the window adds scrollbars to the root here (908x708 in a
    // 900x700 window, with or without popover) and does not in Chromium, where fixed boxes are not
    // part of the root's scrollable overflow. The canvas is that large by the popover's padding.
    todo: "the layout engine counts fixed-position boxes in the root's scrollable overflow",
  },
  async () => {
    const session = await start();
    try {
      const { frontend, driver } = session;
      await frontend.ready();
      const metrics = `(() => { const e = document.documentElement; return { sw: e.scrollWidth, sh: e.scrollHeight, cw: e.clientWidth, ch: e.clientHeight }; })()`;
      const before = await json(driver, metrics);
      frontend.send("setTraceUpdatesEnabled", true);
      await sleep(300);
      await driver.eval(`window.__pump = setInterval(() => window.__tickBox(), 80); 0`);
      await until(
        async () => (await driver.eval(`document.documentElement.firstElementChild.matches(":popover-open")`)) === true,
        "the highlight canvas to be showing",
      );
      assert.deepEqual(await json(driver, metrics), before, "showing the highlight changes the root's scroll size or client size");
    } finally {
      await session.close();
    }
  },
);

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
