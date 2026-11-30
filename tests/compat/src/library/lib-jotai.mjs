// SPDX-License-Identifier: MIT
// apps/lib-jotai: an async atom over fetch read under Suspense and refreshed,
// primitive atoms driven by typing and clicks, derived atoms (filtering and
// counts over the unwrapped async atom), a write-only action atom, an atom
// persisted to localStorage, and an async detail atom that suspends while
// its response is held.
//
// The app holds responses while its "Hold responses" toggle is on, so the
// script checks Suspense fallbacks without racing the network.

import assert from "node:assert/strict";
import path from "node:path";

async function snapshot(driver) {
  return driver.eval(`(() => {
    const q = (s) => document.querySelector(s);
    const text = (s) => q(s)?.textContent.trim() ?? null;
    const all = (s) => Array.from(document.querySelectorAll(s), (el) => el.textContent.trim());
    return {
      search: q('[data-testid="search"]')?.value ?? null,
      team: q('[aria-label="Team"] [aria-pressed="true"]')?.textContent ?? null,
      teams: all('[aria-label="Team"] button'),
      members: Array.from(document.querySelectorAll('[data-testid="member"]'), (el) =>
        (el.querySelector('[data-testid="favorite"]').getAttribute("aria-pressed") === "true" ? "* " : "- ") +
        el.querySelector('[data-testid="select"]').textContent),
      selected: q('[data-testid="select"][aria-pressed="true"]')?.textContent ?? null,
      profile: text('[data-testid="profile"]'),
      favoriteCount: text('[data-testid="favorite-count"]'),
      favorites: all('[data-testid="favorite-member"]'),
      storage: localStorage.getItem("demo-favorites"),
      placeholders: all(".placeholder"),
      holding: q('[data-testid="hold"]')?.getAttribute("aria-pressed") ?? null,
      held: text('[data-testid="held"]'),
      requests: all('[data-testid="request"]'),
    };
  })()`);
}

export async function runJotaiScript(driver, { screenshotDir = null } = {}) {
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
  const member = (id, button) => `[data-testid="member"][data-id="${id}"] [data-testid="${button}"]`;

  // 1. The members atom suspends its list while the response is held.
  await waitFor('[data-testid="held"][data-held="1"]');
  const loading = await record("loading");
  assert.deepEqual(loading.placeholders, ["Loading members…", "Select a member.", "No favorites yet."]);
  assert.deepEqual(loading.teams, ["All 0", "Design 0", "Engineering 0", "Docs 0"]);
  await driver.click('[data-testid="hold"]');
  await waitFor('[data-testid="members"][data-count="5"]');
  const members = await record("members");
  assert.deepEqual(members.teams, ["All 5", "Design 2", "Engineering 2", "Docs 1"]);

  // 2. Typing into a primitive atom filters a derived atom.
  await driver.click('[data-testid="search"]');
  await driver.type("ace");
  await waitFor('[data-testid="members"][data-count="2"]');
  const search = await record("search");
  assert.deepEqual(search.members, ["- Ada Lovelace", "- Grace Hopper"]);

  // 3. A second primitive atom narrows it to nothing, then deleting the
  // search shows the team.
  await driver.click('[data-testid="team-Design"]');
  await waitFor('[data-testid="team-Design"][aria-pressed="true"]');
  const none = await record("search-design");
  assert.deepEqual(none.members, []);
  assert.ok(none.placeholders.includes("No members match."));
  await driver.click('[data-testid="search"]');
  for (let i = 0; i < 3; i++) await driver.press("Backspace");
  await waitFor('[data-testid="members"][data-count="2"]');
  const design = await record("design");
  assert.equal(design.search, "");
  assert.deepEqual(design.members, ["- Margaret Hamilton", "- Katherine Johnson"]);
  await driver.click('[data-testid="team-All"]');
  await waitFor('[data-testid="members"][data-count="5"]');

  // 4. A write-only action atom updates an atom persisted to localStorage.
  await driver.click(member(4, "favorite"));
  await driver.click(member(2, "favorite"));
  await waitFor('[data-testid="favorite-count"][data-count="2"]');
  const favorites = await record("favorites");
  assert.deepEqual(favorites.favorites, ["Grace Hopper", "Katherine Johnson"]);
  assert.equal(favorites.storage, "[2,4]");

  // 5. Selecting a member suspends the profile until its response arrives.
  await driver.click('[data-testid="hold"]');
  await driver.click(member(2, "select"));
  await waitFor('[data-testid="held"][data-held="1"]');
  const profileLoading = await record("profile-loading");
  assert.ok(profileLoading.placeholders.includes("Loading profile…"));
  assert.equal(profileLoading.selected, "Grace Hopper");
  await snap("jotai-profile-loading");
  await driver.click('[data-testid="hold"]');
  await waitFor('[data-testid="profile"][data-id="2"]');
  const profile = await record("profile-2");
  assert.match(profile.profile, /Keeps the compiler and the build fast\./);

  // 6. Refreshing the async atom suspends the list again; derived atoms keep
  // the previous members meanwhile.
  await driver.click('[data-testid="hold"]');
  await driver.click('[data-testid="reload"]');
  await waitFor('[data-testid="held"][data-held="1"]');
  const reloading = await record("reloading");
  assert.ok(reloading.placeholders.includes("Loading members…"));
  assert.deepEqual(reloading.favorites, ["Grace Hopper", "Katherine Johnson"]);
  assert.deepEqual(reloading.teams, ["All 5", "Design 2", "Engineering 2", "Docs 1"]);
  await driver.click('[data-testid="hold"]');
  await waitFor('[data-testid="members"][data-count="5"]');
  const reloaded = await record("reloaded");
  assert.ok(reloaded.requests.includes("GET /api/members.json ×2"));
  assert.deepEqual(reloaded.members, [
    "- Ada Lovelace",
    "* Grace Hopper",
    "- Margaret Hamilton",
    "* Katherine Johnson",
    "- Linus Torvalds",
  ]);
  await snap("jotai-final");

  return { checkpoints, screenshots };
}

export default {
  name: "lib-jotai",
  dir: "apps/lib-jotai",
  libraries: ["jotai"],
  script: runJotaiScript,
};
