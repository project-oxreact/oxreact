// SPDX-License-Identifier: MIT
// apps/lib-tanstack-query: queries over fetch, loading and success states,
// the query cache with a background refetch, `select` for derived data, a
// mutation that invalidates a query, and refetch when the page becomes
// visible again.
//
// The app holds responses while its "Hold responses" toggle is on, so the
// script checks pending and fetching states without racing the network.
//
// Neither driver can hide and show a headless window, so the script fires the
// `visibilitychange` event the page would get (TanStack Query listens for it
// on window). oxreact-dom's own tests cover the host sending it.

import assert from "node:assert/strict";
import path from "node:path";

async function snapshot(driver) {
  return driver.eval(`(() => {
    const q = (s) => document.querySelector(s);
    const text = (s) => q(s)?.textContent.trim() ?? null;
    const all = (s) => Array.from(document.querySelectorAll(s), (el) => el.textContent.trim());
    return {
      postsStatus: text('[data-testid="posts-status"]'),
      posts: all('[data-testid="post-item"]'),
      selected: q('[data-testid="post-item"][aria-pressed="true"]')?.getAttribute("data-id") ?? null,
      tags: text('[data-testid="tag-counts"]'),
      detailStatus: text('[data-testid="detail-status"]'),
      detail: text('[data-testid="detail"]'),
      placeholders: all(".placeholder"),
      mutation: text('[data-testid="mutation-status"]'),
      addButton: text('[data-testid="add"]'),
      newTitle: q('[data-testid="new-title"]')?.value ?? null,
      inputDisabled: q('[data-testid="new-title"]')?.disabled ?? null,
      holding: q('[data-testid="hold"]')?.getAttribute("aria-pressed") ?? null,
      held: text('[data-testid="held"]'),
      requests: all('[data-testid="request"]'),
    };
  })()`);
}

export async function runTanStackQueryScript(driver, { screenshotDir = null } = {}) {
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
  const waitFor = async (selector) => {
    await driver.waitForSelector(selector);
    await driver.waitForIdle();
  };
  const postsIdle = '[data-testid="posts-status"][data-status="success"][data-fetch="idle"]';
  const detailIdle = '[data-testid="detail-status"][data-status="success"][data-fetch="idle"]';

  // 1. The first query is pending while its response is held.
  await waitFor('[data-testid="held"][data-held="1"]');
  const loading = await record("loading");
  assert.equal(loading.postsStatus, "posts: pending · fetching");
  assert.deepEqual(loading.placeholders, ["Loading posts…", "Select a post."]);
  assert.deepEqual(loading.requests, ["GET /api/posts.json ×1"]);
  await snap("tanstack-query-loading");

  // 2. Releasing it shows the list and the derived tag counts.
  await driver.click('[data-testid="hold"]');
  await waitFor(postsIdle);
  const loaded = await record("loaded");
  assert.equal(loaded.posts.length, 4);
  assert.equal(loaded.tags, "bug 1 · docs 1 · release 2");

  // 3. Two detail queries, each fetched once.
  await driver.click('[data-testid="post-item"][data-id="2"]');
  await waitFor(detailIdle);
  const detail2 = await record("detail-2");
  assert.equal(detail2.selected, "2");
  assert.match(detail2.detail, /#2 by Grace/);
  await driver.click('[data-testid="post-item"][data-id="3"]');
  await waitFor('[data-testid="detail"][data-id="3"]');
  await waitFor(detailIdle);
  const detail3 = await record("detail-3");
  assert.match(detail3.detail, /#3 by Linus/);

  // 4. Going back to post 2 shows the cached post at once and refetches it
  // in the background.
  await driver.click('[data-testid="hold"]');
  await driver.click('[data-testid="post-item"][data-id="2"]');
  await waitFor('[data-testid="held"][data-held="1"]');
  const cached = await record("detail-2-cached");
  assert.equal(cached.detailStatus, "detail: success · fetching");
  assert.match(cached.detail, /#2 by Grace/);
  await snap("tanstack-query-cached");
  await driver.click('[data-testid="hold"]');
  await waitFor(detailIdle);
  const refreshed = await record("detail-2-refreshed");
  assert.ok(refreshed.requests.includes("GET /api/posts/2.json ×2"));

  // 5. A mutation, typed into the form, then invalidating the list.
  await driver.click('[data-testid="new-title"]');
  await driver.type("Write the release notes");
  await driver.click('[data-testid="hold"]');
  await driver.click('[data-testid="add"]');
  await waitFor('[data-testid="held"][data-held="1"]');
  const adding = await record("adding");
  assert.equal(adding.mutation, "mutation: pending");
  assert.equal(adding.addButton, "Saving…");
  assert.equal(adding.inputDisabled, true);
  await driver.click('[data-testid="hold"]');
  await waitFor('[data-testid="mutation-status"][data-status="success"]');
  await waitFor(postsIdle);
  const added = await record("added");
  assert.equal(added.posts.length, 5);
  assert.equal(added.posts[4], "Write the release notesdocs");
  assert.equal(added.tags, "bug 1 · docs 2 · release 2");
  assert.equal(added.newTitle, "");
  assert.ok(added.requests.includes("GET /api/posts.json ×2"));
  assert.ok(added.requests.includes("POST /api/posts ×1"));

  // 6. The page becoming visible again refetches both active queries.
  await driver.click('[data-testid="hold"]');
  await driver.eval(`document.dispatchEvent(new Event("visibilitychange", { bubbles: true })), true`);
  await waitFor('[data-testid="held"][data-held="2"]');
  const refetching = await record("focus-refetching");
  assert.equal(refetching.postsStatus, "posts: success · fetching");
  assert.equal(refetching.detailStatus, "detail: success · fetching");
  await driver.click('[data-testid="hold"]');
  await waitFor(postsIdle);
  await waitFor(detailIdle);
  const refetched = await record("focus-refetched");
  assert.ok(refetched.requests.includes("GET /api/posts.json ×3"));
  assert.ok(refetched.requests.includes("GET /api/posts/2.json ×3"));
  await snap("tanstack-query-final");

  return { checkpoints, screenshots };
}

export default {
  name: "lib-tanstack-query",
  dir: "apps/lib-tanstack-query",
  libraries: ["@tanstack/react-query"],
  script: runTanStackQueryScript,
};
