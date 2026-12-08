// SPDX-License-Identifier: MIT
// apps/lib-swr: useSWR over fetch with a shared cache, dependent fetching,
// useSWRInfinite pagination, an optimistic mutate, useSWRMutation with
// revalidation, and revalidation when the window gains focus.
//
// The app holds responses while its "Hold responses" toggle is on, so the
// script checks loading, optimistic and validating states without racing
// the network.
//
// Neither driver can blur and focus a headless window, so the script fires
// the `focus` event the window would get (SWR listens for it on window).
// oxreact-dom's own tests cover the host sending it.

import assert from "node:assert/strict";
import path from "node:path";

async function snapshot(driver) {
  return driver.eval(`(() => {
    const q = (s) => document.querySelector(s);
    const text = (s) => q(s)?.textContent.trim() ?? null;
    const all = (s) => Array.from(document.querySelectorAll(s), (el) => el.textContent.trim());
    return {
      profileStatus: text('[data-testid="profile-status"]'),
      name: text('[data-testid="profile-name"]'),
      plan: text('[data-testid="profile-plan"]'),
      rename: text('[data-testid="rename-status"]'),
      nameInput: q('[data-testid="name-input"]')?.value ?? null,
      upgrade: text('[data-testid="upgrade"]'),
      upgradeDisabled: q('[data-testid="upgrade"]')?.disabled ?? null,
      projectsStatus: text('[data-testid="projects-status"]'),
      projects: all('[data-testid="project"]'),
      feedStatus: text('[data-testid="feed-status"]'),
      feed: all('[data-testid="feed-item"]'),
      loadMore: text('[data-testid="load-more"]'),
      placeholders: all(".placeholder"),
      holding: q('[data-testid="hold"]')?.getAttribute("aria-pressed") ?? null,
      held: text('[data-testid="held"]'),
      requests: all('[data-testid="request"]'),
    };
  })()`);
}

export async function runSwrScript(driver, { screenshotDir = null } = {}) {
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
  const ready = (name) => `[data-testid="${name}-status"][data-state="ready"]`;

  // 1. The profile and the first feed page load while responses are held;
  // the projects wait for the profile.
  await waitFor('[data-testid="held"][data-held="2"]');
  const loading = await record("loading");
  assert.equal(loading.profileStatus, "profile: loading");
  assert.equal(loading.projectsStatus, "projects: waiting");
  assert.equal(loading.feedStatus, "feed: 0 pages · loading");
  await snap("swr-loading");

  // 2. Released, the profile loads and then the projects that depend on it.
  await driver.click('[data-testid="hold"]');
  await waitFor(ready("profile"), ready("projects"), ready("feed"));
  const loaded = await record("loaded");
  assert.equal(loaded.name, "Ada Lovelace");
  assert.equal(loaded.projects.length, 3);
  assert.equal(loaded.feed.length, 2);

  // 3. useSWRInfinite: two more pages, then the end of the feed.
  await driver.click('[data-testid="load-more"]');
  await waitFor('[data-testid="feed-status"][data-pages="2"][data-state="ready"]');
  await driver.click('[data-testid="load-more"]');
  await waitFor('[data-testid="feed-status"][data-pages="3"][data-state="ready"]');
  const feed = await record("feed-complete");
  assert.equal(feed.feed.length, 5);
  assert.equal(feed.loadMore, "End of feed");
  // Each new page also revalidates the first one (revalidateFirstPage).
  assert.deepEqual(feed.requests, [
    "GET /api/feed-1.json ×3",
    "GET /api/feed-2.json ×1",
    "GET /api/feed-3.json ×1",
    "GET /api/profile.json ×1",
    "GET /api/projects.json ×1",
  ]);

  // 4. An optimistic rename shows before the server answers.
  await driver.click('[data-testid="name-input"]');
  await driver.type("Ada King");
  await driver.click('[data-testid="hold"]');
  await driver.click('[data-testid="rename"]');
  await waitFor('[data-testid="held"][data-held="1"]');
  const optimistic = await record("rename-optimistic");
  assert.equal(optimistic.name, "Ada King");
  assert.equal(optimistic.rename, "rename: saving");
  assert.equal(optimistic.nameInput, "");
  await snap("swr-optimistic");
  await driver.click('[data-testid="hold"]');
  await waitFor('[data-testid="rename-status"][data-state="saved"]');
  const renamed = await record("renamed");
  assert.equal(renamed.name, "Ada King");
  assert.ok(renamed.requests.includes("PATCH /api/profile ×1"));

  // 5. useSWRMutation, then the revalidation it starts.
  await driver.click('[data-testid="upgrade"]');
  await waitFor('[data-testid="profile-plan"][data-plan="Pro"]', ready("profile"));
  await waitFor('[data-testid="upgrade"]:disabled');
  const upgraded = await record("upgraded");
  assert.equal(upgraded.plan, "Pro");
  assert.equal(upgraded.name, "Ada King");
  assert.ok(upgraded.requests.includes("POST /api/upgrade ×1"));

  // 6. Focusing the window revalidates every mounted key: the profile, the
  // projects and the feed's first page.
  await driver.click('[data-testid="hold"]');
  await driver.eval(`window.dispatchEvent(new Event("focus")), true`);
  await waitFor('[data-testid="held"][data-held="3"]');
  const revalidating = await record("focus-revalidating");
  assert.equal(revalidating.profileStatus, "profile: validating");
  assert.equal(revalidating.projectsStatus, "projects: validating");
  assert.equal(revalidating.feedStatus, "feed: 3 pages · validating");
  await driver.click('[data-testid="hold"]');
  await waitFor(ready("profile"), ready("projects"), ready("feed"));
  const revalidated = await record("focus-revalidated");
  assert.deepEqual(revalidated.requests, [
    "GET /api/feed-1.json ×4",
    "GET /api/feed-2.json ×1",
    "GET /api/feed-3.json ×1",
    "GET /api/profile.json ×3",
    "GET /api/projects.json ×2",
    "PATCH /api/profile ×1",
    "POST /api/upgrade ×1",
  ]);
  await snap("swr-final");

  return { checkpoints, screenshots };
}

export default {
  name: "lib-swr",
  dir: "apps/lib-swr",
  libraries: ["swr"],
  script: runSwrScript,
};
