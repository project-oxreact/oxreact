// SPDX-License-Identifier: MIT
// apps/lib-redux: a Redux Toolkit slice with an entity adapter driven by
// clicks and typing, a hand-written reducer under Redux's combineReducers,
// memoized selectors, async thunks that fetch (fulfilled and rejected), and
// an RTK Query endpoint that refetches when the page becomes visible again.
//
// The app holds responses while its "Hold responses" toggle is on, so the
// script checks pending states without racing the network.
//
// Neither driver can hide and show a headless window, so the script fires the
// `visibilitychange` event the page would get (RTK Query's setupListeners
// listens for it on window). oxreact-dom's own tests cover the host sending it.

import assert from "node:assert/strict";
import path from "node:path";

async function snapshot(driver) {
  return driver.eval(`(() => {
    const q = (s) => document.querySelector(s);
    const text = (s) => q(s)?.textContent.trim() ?? null;
    const all = (s) => Array.from(document.querySelectorAll(s), (el) => el.textContent.trim());
    return {
      tasks: Array.from(document.querySelectorAll('[data-testid="task"]'), (el) =>
        (el.querySelector('[data-testid="toggle"]').getAttribute("aria-pressed") === "true" ? "[x] " : "[ ] ") +
        el.querySelector(".task-title").textContent),
      filter: q('[aria-label="Filter"] [aria-pressed="true"]')?.textContent ?? null,
      counts: text('[data-testid="counts"]'),
      recomputations: text('[data-testid="recomputations"]'),
      newTask: q('[data-testid="new-task"]')?.value ?? null,
      importStatus: text('[data-testid="import-status"]'),
      importDisabled: q('[data-testid="import"]')?.disabled ?? null,
      log: all('[data-testid="log-entry"]'),
      projectsStatus: text('[data-testid="projects-status"]'),
      projects: all('[data-testid="project"]'),
      placeholders: all(".placeholder"),
      holding: q('[data-testid="hold"]')?.getAttribute("aria-pressed") ?? null,
      held: text('[data-testid="held"]'),
      requests: all('[data-testid="request"]'),
    };
  })()`);
}

export async function runReduxScript(driver, { screenshotDir = null } = {}) {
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

  // 1. RTK Query's first request is held; there are no tasks yet.
  await waitFor('[data-testid="held"][data-held="1"]');
  const initial = await record("initial");
  assert.equal(initial.projectsStatus, "projects: loading");
  assert.deepEqual(initial.placeholders, ["No tasks.", "Loading projects…"]);
  assert.deepEqual(initial.requests, ["GET /api/projects.json ×1"]);

  // 2. Two tasks typed in, one submitted with Enter and one with the button.
  await driver.click('[data-testid="new-task"]');
  await driver.type("Write the docs");
  await driver.press("Enter");
  await waitFor('[data-testid="task"][data-id="1"]');
  await driver.type("Review the pull request");
  await driver.click('[data-testid="add-task"]');
  await waitFor('[data-testid="task"][data-id="2"]');
  const added = await record("added-2");
  assert.deepEqual(added.tasks, ["[ ] Write the docs", "[ ] Review the pull request"]);
  assert.equal(added.counts, "2 open · 0 done");
  assert.equal(added.newTask, "");
  assert.deepEqual(added.log, ["tasks/added", "tasks/added"]);

  // 3. Toggling a task updates the derived counts.
  await driver.click('[data-testid="task"][data-id="1"] [data-testid="toggle"]');
  await waitFor('[data-testid="counts"][data-done="1"]');
  const toggled = await record("toggled");
  assert.deepEqual(toggled.tasks, ["[x] Write the docs", "[ ] Review the pull request"]);

  // 4. The filter is a plain Redux reducer; the visible list is memoized.
  await driver.click('[data-testid="filter-active"]');
  await waitFor('[data-testid="filter-active"][aria-pressed="true"]');
  const active = await record("filter-active");
  assert.deepEqual(active.tasks, ["[ ] Review the pull request"]);
  await driver.click('[data-testid="filter-done"]');
  await waitFor('[data-testid="filter-done"][aria-pressed="true"]');
  const done = await record("filter-done");
  assert.deepEqual(done.tasks, ["[x] Write the docs"]);
  await driver.click('[data-testid="filter-all"]');
  await waitFor('[data-testid="filter-all"][aria-pressed="true"]');

  // 5. An async thunk is pending while its response is held.
  await driver.click('[data-testid="import"]');
  await waitFor('[data-testid="held"][data-held="2"]');
  const importing = await record("importing");
  assert.equal(importing.importStatus, "import: loading");
  assert.equal(importing.importDisabled, true);
  assert.equal(importing.log.at(-1), "tasks/importSamples/pending");
  await snap("redux-importing");

  // 6. Released, the thunk fulfils and RTK Query's projects arrive.
  await driver.click('[data-testid="hold"]');
  await waitFor('[data-testid="import-status"][data-state="loaded"]', '[data-testid="projects-status"][data-state="ready"]');
  const imported = await record("imported");
  assert.equal(imported.tasks.length, 5);
  assert.equal(imported.counts, "3 open · 2 done");
  assert.equal(imported.importStatus, "import: loaded · Imported 3 tasks");
  assert.equal(imported.log.at(-1), "tasks/importSamples/fulfilled");
  assert.equal(imported.projects.length, 3);

  // 7. A thunk that rejects with a value from the fetched file.
  await driver.click('[data-testid="import-broken"]');
  await waitFor('[data-testid="import-status"][data-state="failed"]');
  const failed = await record("import-failed");
  assert.equal(failed.importStatus, "import: failed · Import quota exceeded");
  assert.equal(failed.log.at(-1), "tasks/importBroken/rejected");
  assert.equal(failed.tasks.length, 5);

  // 8. Removing a task.
  await driver.click('[data-testid="task"][data-id="2"] [data-testid="remove"]');
  await waitFor('[data-testid="counts"][data-open="2"]');
  const removed = await record("removed");
  assert.equal(removed.tasks.length, 4);
  assert.equal(removed.counts, "2 open · 2 done");

  // 9. RTK Query refetches when the page becomes visible again.
  await driver.click('[data-testid="hold"]');
  await driver.eval(`document.dispatchEvent(new Event("visibilitychange", { bubbles: true })), true`);
  await waitFor('[data-testid="held"][data-held="1"]');
  const refetching = await record("projects-refetching");
  assert.equal(refetching.projectsStatus, "projects: fetching");
  assert.equal(refetching.projects.length, 3);
  await driver.click('[data-testid="hold"]');
  await waitFor('[data-testid="projects-status"][data-state="ready"]');
  const refetched = await record("projects-refetched");
  assert.ok(refetched.requests.includes("GET /api/projects.json ×2"));
  await snap("redux-final");

  return { checkpoints, screenshots };
}

export default {
  name: "lib-redux",
  dir: "apps/lib-redux",
  libraries: ["@reduxjs/toolkit", "react-redux", "redux"],
  script: runReduxScript,
};
