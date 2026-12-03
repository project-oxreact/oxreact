// SPDX-License-Identifier: MIT
// apps/lib-floating-ui: Floating UI used directly, not through Radix. The
// script scrolls a container programmatically and with the wheel so
// autoUpdate repositions a popover (offset, flip, shift and arrow against
// the container, hidden once the reference scrolls out), grows a reference
// so autoUpdate's ResizeObserver flips a side tip, and opens
// @floating-ui/react tooltips by hover and by keyboard focus, then dismisses
// one with Escape. Checkpoints hold rounded coordinates: the layout uses
// fixed sizes, so they are whole pixels in both engines.

import assert from "node:assert/strict";
import { createRecorder, waitFor } from "../scripts/library-helpers.mjs";

function snapshot(driver) {
  return driver.eval(`(() => {
    const q = (s) => document.querySelector(s);
    const rect = (el) => {
      if (!el) return null;
      const r = el.getBoundingClientRect();
      return [Math.round(r.x), Math.round(r.y), Math.round(r.width), Math.round(r.height)];
    };
    const px = (value) => (value === "" ? null : Math.round(parseFloat(value)));
    const floating = (id) => {
      const el = q('[data-testid="' + id + '"]');
      const arrow = q('[data-testid="' + id + '-arrow"]');
      return {
        info: q('[data-testid="' + id + '-info"]').textContent,
        placement: el.dataset.placement ?? null,
        visibility: el.style.visibility,
        rect: rect(el),
        arrow: [px(arrow.style.left), px(arrow.style.top), px(arrow.style.right), px(arrow.style.bottom)],
      };
    };
    const tooltip = (id) => {
      const reference = q('[data-testid="' + id + '"]');
      const tip = q('[data-testid="' + id + '-tip"]');
      if (!tip) return { open: false, describedBy: reference.hasAttribute("aria-describedby") };
      return {
        open: true,
        placement: tip.dataset.placement,
        rect: rect(tip),
        role: tip.getAttribute("role"),
        describedBy: reference.getAttribute("aria-describedby") === tip.id,
        arrow: tip.querySelector("svg") !== null,
        inBody: tip.parentElement?.parentElement === document.body,
      };
    };
    return {
      clientWidth: q('[data-testid="scroller"]').clientWidth,
      scrollTop: Math.round(q('[data-testid="scroller"]').scrollTop),
      anchor: rect(q('[data-testid="anchor"]')),
      popover: floating("popover"),
      box: rect(q('[data-testid="box"]')),
      side: floating("side"),
      save: tooltip("save"),
      edge: tooltip("edge"),
      focused: document.activeElement?.getAttribute("data-testid") ?? null,
    };
  })()`);
}

/** Waits until `expr` holds and the snapshot stops changing across frames. */
async function settle(driver, expr) {
  await waitFor(driver, expr);
  let previous = JSON.stringify(await snapshot(driver));
  for (let stable = 0; stable < 2; ) {
    await driver.waitForIdle();
    const next = JSON.stringify(await snapshot(driver));
    stable = next === previous ? stable + 1 : 0;
    previous = next;
  }
}

const placementIs = (id, placement) =>
  `document.querySelector('[data-testid="${id}"]').dataset.placement === ${JSON.stringify(placement)}`;

async function runFloatingUiScript(driver, { screenshotDir = null } = {}) {
  const { record, snap, checkpoints, screenshots } = createRecorder(driver, { screenshotDir, snapshot, settle: true });

  await driver.waitForSelector('[data-testid="popover"][data-placement]');
  await settle(driver, `${placementIs("popover", "top")} && ${placementIs("side", "right")}`);
  const initial = await record("initial");
  // Below the anchor would cross the container's bottom edge, so flip puts it
  // above; centred it would cross the right edge, so shift pulls it left and
  // the arrow stays on the anchor's centre.
  // The fixed 360px border box has two 1px borders. A classic gutter
  // moves the clipping edge left and the anchored arrow right by its width.
  const gutter = 358 - initial.clientWidth;
  assert.deepEqual(initial.anchor, [251, 235, 120, 32]);
  assert.deepEqual(initial.popover.rect, [205 - gutter, 169, 170, 56]);
  assert.deepEqual(initial.popover.arrow, [100 + gutter, null, null, -6]);
  assert.deepEqual(initial.side.rect, [570, 90, 150, 40]);
  await snap("floating-ui-initial");

  // autoUpdate follows scroll events of the reference's scroll container.
  await driver.eval(`document.querySelector('[data-testid="scroller"]').scrollTop = 100`);
  await settle(driver, placementIs("popover", "bottom"));
  const scrolled = await record("scrolled");
  assert.deepEqual(scrolled.popover.rect, [205 - gutter, 177, 170, 56]);

  await driver.eval(`document.querySelector('[data-testid="scroller"]').scrollTop = 240`);
  await settle(driver, `document.querySelector('[data-testid="popover"]').style.visibility === "hidden"`);
  const hidden = await record("reference-hidden");
  assert.equal(hidden.scrollTop, 240);

  const scroller = await driver.queryRect('[data-testid="scroller"]');
  await driver.wheel(scroller.x + scroller.width / 2, scroller.y + scroller.height / 2, 0, -140);
  await settle(
    driver,
    `document.querySelector('[data-testid="scroller"]').scrollTop === 100 && document.querySelector('[data-testid="popover"]').style.visibility === "visible"`,
  );
  const wheeled = await record("wheel-back");
  assert.deepEqual(wheeled.popover.rect, [205 - gutter, 177, 170, 56]);

  // autoUpdate's ResizeObserver sees the reference grow; the tip no longer
  // fits on the right and flips to the left.
  await driver.click('[data-testid="grow"]');
  await settle(driver, placementIs("side", "left"));
  const grown = await record("reference-grown");
  assert.deepEqual(grown.box, [440, 90, 260, 40]);
  assert.deepEqual(grown.side.rect, [280, 90, 150, 40]);
  await snap("floating-ui-flipped");

  // @floating-ui/react: hover opens a tooltip in a portal, leaving closes it.
  const save = await driver.queryRect('[data-testid="save"]');
  await driver.move(save.x + save.width / 2, save.y + save.height / 2);
  await driver.waitForSelector('[data-testid="save-tip"]');
  await settle(driver, placementIs("save-tip", "top"));
  const hover = await record("hover-save");
  assert.deepEqual(hover.save.rect, [410, 342, 140, 28]);
  assert.equal(hover.save.describedBy, true);
  await snap("floating-ui-tooltip", { park: false, blur: false });

  await driver.move(1, 1);
  await settle(driver, `!document.querySelector('[data-testid="save-tip"]')`);
  await record("hover-out");

  // Keyboard focus opens the edge tooltip, which flips to the left; Escape dismisses it.
  await driver.click({ x: 1, y: 1 });
  for (let i = 0; i < 4; i++) await driver.press("Tab");
  await driver.waitForSelector('[data-testid="edge-tip"]');
  await settle(driver, `${placementIs("edge-tip", "left")} && !document.querySelector('[data-testid="save-tip"]')`);
  const keyboard = await record("focus-edge");
  assert.equal(keyboard.focused, "edge");
  assert.deepEqual(keyboard.edge.rect, [560, 382, 140, 28]);

  await driver.press("Escape");
  await settle(driver, `!document.querySelector('[data-testid="edge-tip"]')`);
  const dismissed = await record("escape");
  assert.equal(dismissed.focused, "edge");

  return { checkpoints, screenshots };
}

export default {
  name: "lib-floating-ui",
  dir: "apps/lib-floating-ui",
  libraries: ["@floating-ui/dom", "@floating-ui/react"],
  script: runFloatingUiScript,
};
