// SPDX-License-Identifier: MIT
// apps/lib-zustand: a vanilla store read with useStore and loaded by an async
// action over fetch, a hook store with the persist (localStorage) and
// subscribeWithSelector middleware, selectors with useShallow, typing into a
// store-backed input, and a transient subscription that sets document.title.
//
// The app holds responses while its "Hold responses" toggle is on, so the
// script checks loading states without racing the network.

import assert from "node:assert/strict";
import path from "node:path";

async function snapshot(driver) {
  return driver.eval(`(() => {
    const q = (s) => document.querySelector(s);
    const text = (s) => q(s)?.textContent.trim() ?? null;
    const all = (s) => Array.from(document.querySelectorAll(s), (el) => el.textContent.trim());
    return {
      title: document.title,
      catalogStatus: text('[data-testid="catalog-status"]'),
      products: all('[data-testid="product"]'),
      cartStatus: text('[data-testid="cart-status"]'),
      lines: all('[data-testid="cart-line"]'),
      coupon: q('[data-testid="coupon"]')?.value ?? null,
      totals: text('[data-testid="totals"]'),
      checkout: text('[data-testid="checkout"]'),
      checkoutDisabled: q('[data-testid="checkout"]')?.disabled ?? null,
      lastOrder: text('[data-testid="last-order"]'),
      storage: localStorage.getItem("demo-cart"),
      placeholders: all(".placeholder"),
      holding: q('[data-testid="hold"]')?.getAttribute("aria-pressed") ?? null,
      held: text('[data-testid="held"]'),
      requests: all('[data-testid="request"]'),
    };
  })()`);
}

export async function runZustandScript(driver, { screenshotDir = null } = {}) {
  const screenshots = {};
  const checkpoints = [];
  const snap = async (name) => {
    if (!screenshotDir) return;
    const file = path.join(screenshotDir, `${name}.png`);
    await driver.screenshot(file);
    screenshots[name] = file;
  };
  const record = async (name) => {
    const state = await snapshot(driver);
    checkpoints.push({ name, state });
    return state;
  };
  const waitFor = async (...selectors) => {
    for (const selector of selectors) await driver.waitForSelector(selector);
    await driver.waitForIdle();
  };
  const product = (id, button) => `[data-testid="product"][data-id="${id}"] [data-testid="${button}"]`;
  const line = (id, button) => `[data-testid="cart-line"][data-id="${id}"] [data-testid="${button}"]`;

  // 1. The catalog's async action is loading while its response is held.
  await waitFor('[data-testid="held"][data-held="1"]');
  const loading = await record("loading");
  assert.equal(loading.catalogStatus, "catalog: loading · load 1");
  assert.equal(loading.title, "Cart (0)");
  assert.equal(loading.storage, null);
  await driver.click('[data-testid="hold"]');
  await waitFor('[data-testid="catalog-status"][data-state="ready"]');
  const catalog = await record("catalog");
  assert.equal(catalog.products.length, 4);

  // 2. Adding to the cart: derived count, totals, the title and storage.
  await driver.click(product("p1", "add"));
  await driver.click(product("p1", "add"));
  await driver.click(product("p2", "add"));
  await waitFor('[data-testid="cart-status"][data-count="3"]');
  const cart = await record("cart-3");
  assert.equal(cart.title, "Cart (3)");
  assert.deepEqual(JSON.parse(cart.storage), { state: { items: { p1: 2, p2: 1 }, coupon: "" }, version: 0 });

  // 3. Quantities from the cart lines.
  await driver.click(line("p1", "less"));
  await waitFor('[data-testid="cart-status"][data-count="2"]');
  await driver.click(line("p2", "more"));
  await waitFor('[data-testid="cart-status"][data-count="3"]');
  const quantities = await record("quantities");
  assert.equal(quantities.totals, "Subtotal$40.50DiscountnoneTotal$40.50");

  // 4. A coupon typed into a store-backed input; the discount is derived.
  await driver.click('[data-testid="coupon"]');
  await driver.type("save10");
  await waitFor('[data-testid="discount"][data-rate="10"]');
  await driver.click('[data-testid="title"]');
  await driver.waitForIdle();
  const coupon = await record("coupon");
  assert.equal(coupon.coupon, "save10");
  assert.equal(coupon.totals, "Subtotal$40.50Discount10% ($4.05)Total$36.45");
  assert.equal(JSON.parse(coupon.storage).state.coupon, "save10");
  await snap("zustand-cart");

  // 5. Reloading the catalog keeps the products while the request is held.
  await driver.click('[data-testid="hold"]');
  await driver.click('[data-testid="reload"]');
  await waitFor('[data-testid="held"][data-held="1"]');
  const reloading = await record("reloading");
  assert.equal(reloading.catalogStatus, "catalog: loading · load 2");
  assert.equal(reloading.products.length, 4);
  await driver.click('[data-testid="hold"]');
  await waitFor('[data-testid="catalog-status"][data-state="ready"]');
  await record("reloaded");

  // 6. An async checkout action empties the cart and its stored copy.
  await driver.click('[data-testid="hold"]');
  await driver.click('[data-testid="checkout"]');
  await waitFor('[data-testid="held"][data-held="1"]');
  const submitting = await record("checking-out");
  assert.equal(submitting.checkout, "Placing order…");
  assert.equal(submitting.checkoutDisabled, true);
  await driver.click('[data-testid="hold"]');
  await waitFor('[data-testid="checkout"][data-state="done"]');
  const ordered = await record("ordered");
  assert.equal(ordered.lastOrder, "Order 1: 3 items, $36.45");
  assert.equal(ordered.title, "Cart (0)");
  assert.deepEqual(JSON.parse(ordered.storage), { state: { items: {}, coupon: "" }, version: 0 });
  await snap("zustand-final");

  return { checkpoints, screenshots };
}

export default {
  name: "lib-zustand",
  dir: "apps/lib-zustand",
  libraries: ["zustand"],
  script: runZustandScript,
};
