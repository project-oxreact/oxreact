// SPDX-License-Identifier: MIT
// apps/lib-react-router: React Router in data mode. The script walks nested
// routes with params and loaders, stars a project through a fetcher, goes
// back and forward through history.back() and the app's own buttons, submits
// GET and POST forms, rewrites search params and lands on the not-found
// route and a 404 error element. Both engines start at "/", so checkpoints
// compare the path, search and hash rather than the origin.

import assert from "node:assert/strict";
import { createRecorder, selectOption, waitFor } from "../scripts/library-helpers.mjs";

function snapshot(driver) {
  return driver.eval(`(() => {
    const q = (s) => document.querySelector(s);
    const clean = (el) => el.textContent.replace(/\\s+/g, " ").trim();
    const text = (s) => { const el = q(s); return el ? clean(el) : null; };
    const texts = (s) => Array.from(document.querySelectorAll(s), clean);
    const checked = (s) => { const el = q(s); return el ? el.checked : null; };
    return {
      pathname: location.pathname,
      search: location.search,
      hash: location.hash,
      shown: text('[data-testid="location"]'),
      historyIdx: history.state && typeof history.state.idx === "number" ? history.state.idx : null,
      pops: text('[data-testid="pops"]'),
      navState: text('[data-testid="nav-state"]'),
      activeNav: texts('.nav a[aria-current="page"]'),
      crumbs: texts('[data-testid="crumbs"] li'),
      pages: Array.from(document.querySelectorAll('[data-testid^="page-"]'), (el) => el.getAttribute("data-testid")),
      projects: texts('[data-testid="project-list"] li'),
      activeProject: texts('[data-testid="project-list"] a[aria-current="page"]'),
      project: text('[data-testid="project-name"]'),
      owner: text('[data-testid="project-owner"]'),
      stars: text('[data-testid="stars"]'),
      fetcherState: text('[data-testid="fetcher-state"]'),
      tasks: texts('[data-testid="task-list"] li'),
      task: text('[data-testid="task-title"]'),
      taskParams: text('[data-testid="task-params"]'),
      taskStatus: text('[data-testid="task-status"]'),
      projectError: text('[data-testid="project-error"]'),
      results: texts('[data-testid="results"] li'),
      searchQ: q('[data-testid="search-q"]')?.value ?? null,
      searchTag: q('[data-testid="search-tag"]')?.value ?? null,
      saved: text('[data-testid="saved"]'),
      settings: text('[data-testid="settings-summary"]'),
      themeDark: checked('[data-testid="theme-dark"]'),
      notifications: checked('[data-testid="notifications"]'),
      digest: q('[data-testid="digest"]')?.value ?? null,
      notFound: text('[data-testid="not-found-path"]'),
    };
  })()`);
}

async function runReactRouterScript(driver, { screenshotDir = null } = {}) {
  const { record, snap, checkpoints, screenshots } = createRecorder(driver, { screenshotDir, snapshot, settle: true });
  const settle = async (expr) => {
    await waitFor(driver, `${expr} && document.querySelector('[data-testid="nav-state"]')?.textContent === "idle"`, {
      what: expr,
    });
    await driver.waitForIdle();
  };

  await driver.waitForSelector('[data-testid="page-home"]');
  await driver.waitForIdle();
  const home = await record("home");
  assert.equal(home.pathname, "/");
  assert.equal(home.historyIdx, 0);
  assert.deepEqual(home.activeNav, ["Home"]);
  await snap("react-router-home");

  // Nested routes, one level at a time, each with its own loader.
  await driver.click('[data-testid="nav-projects"]');
  await settle(`document.querySelector('[data-testid="projects-index"]')`);
  const projects = await record("projects");
  assert.equal(projects.pathname, "/projects");
  assert.deepEqual(projects.projects, ["Apollo3", "Borealis5", "Cassini1"]);

  await driver.click('[data-testid="project-link-apollo"]');
  await settle(`document.querySelector('[data-testid="page-project"][data-id="apollo"]')`);
  const apollo = await record("project-apollo");
  assert.equal(apollo.pathname, "/projects/apollo");
  assert.deepEqual(apollo.crumbs, ["Home", "Projects", "Apollo"]);

  await driver.click('[data-testid="task-link-t2"]');
  await settle(`document.querySelector('[data-testid="page-task"][data-id="t2"]')`);
  const task = await record("task-t2");
  assert.equal(task.pathname, "/projects/apollo/tasks/t2");
  assert.equal(task.taskParams, "apollo / t2");
  assert.equal(task.historyIdx, 3);

  // A fetcher posts to the project's action; every loader on the page revalidates.
  await driver.click('[data-testid="star"]');
  await settle(
    `document.querySelector('[data-testid="stars"]')?.dataset.count === "4" && document.querySelector('[data-testid="fetcher-state"]')?.textContent === "idle"`,
  );
  const starred = await record("starred");
  assert.equal(starred.stars, "4 stars");
  assert.equal(starred.projects[0], "Apollo4");
  assert.equal(starred.pathname, "/projects/apollo/tasks/t2");
  await snap("react-router-task");

  // history.back() from outside the app, then the app's own Forward and Back buttons.
  await driver.eval("history.back()");
  await settle(
    `location.pathname === "/projects/apollo" && !document.querySelector('[data-testid="page-task"]')`,
  );
  const back = await record("history-back");
  assert.equal(back.pops, "popstate 1");
  assert.equal(back.historyIdx, 2);

  await driver.click('[data-testid="forward"]');
  await settle(`document.querySelector('[data-testid="page-task"][data-id="t2"]')`);
  const forward = await record("ui-forward");
  assert.equal(forward.pathname, "/projects/apollo/tasks/t2");
  assert.equal(forward.pops, "popstate 2");

  await driver.click('[data-testid="back"]');
  await settle(`location.pathname === "/projects/apollo" && !document.querySelector('[data-testid="page-task"]')`);
  await driver.click('[data-testid="back"]');
  await settle(`location.pathname === "/projects" && document.querySelector('[data-testid="projects-index"]')`);
  const backTwice = await record("ui-back-twice");
  assert.equal(backTwice.pops, "popstate 4");
  assert.equal(backTwice.historyIdx, 1);

  // A loader that throws a 404 renders the route's error element inside the layout.
  await driver.click('[data-testid="ghost-link"]');
  await settle(`document.querySelector('[data-testid="project-error"]')`);
  const ghost = await record("project-404");
  assert.equal(ghost.pathname, "/projects/ghost");
  assert.equal(ghost.projectError, "404: No project named ghost");

  // Search params: a GET form, then setSearchParams.
  await driver.click('[data-testid="nav-search"]');
  await settle(`document.querySelector('[data-testid="page-search"]')`);
  const search = await record("search");
  assert.equal(search.results.length, 8);

  await driver.click('[data-testid="search-q"]');
  await driver.type("o");
  await selectOption(driver, '[data-testid="search-tag"]', "ui");
  await driver.click('[data-testid="search-submit"]');
  await settle(`location.search === "?q=o&tag=ui"`);
  const filtered = await record("search-submitted");
  assert.deepEqual(filtered.results, ["Button ui", "Popover ui", "Router ui", "Toast ui"]);

  await driver.click('[data-testid="sort-toggle"]');
  await settle(`location.search === "?q=o&tag=ui&sort=desc"`);
  const sorted = await record("search-sorted");
  assert.deepEqual(sorted.results, ["Toast ui", "Router ui", "Popover ui", "Button ui"]);
  await snap("react-router-search");

  // A POST form runs the route action, which redirects back with ?saved=1.
  await driver.click('[data-testid="nav-settings"]');
  await settle(`document.querySelector('[data-testid="page-settings"]')`);
  const settings = await record("settings");
  assert.equal(settings.settings, "light / off / weekly");

  await driver.click('[data-testid="theme-dark"]');
  await driver.click('[data-testid="notifications"]');
  await selectOption(driver, '[data-testid="digest"]', "daily");
  await driver.click('[data-testid="save"]');
  await settle(`document.querySelector('[data-testid="saved"]')`);
  const saved = await record("settings-saved");
  assert.equal(saved.search, "?saved=1");
  assert.equal(saved.settings, "dark / on / daily");

  // The splat route catches everything else.
  await driver.click('[data-testid="nav-missing"]');
  await settle(`document.querySelector('[data-testid="page-not-found"]')`);
  const missing = await record("not-found");
  assert.equal(missing.pathname, "/nowhere/at-all");
  assert.equal(missing.search, "?from=nav");
  assert.equal(missing.notFound, "No route matches /nowhere/at-all");

  // history.go(-3) skips the not-found page and both settings entries (the
  // action's redirect pushed one) at once.
  await driver.eval("history.go(-3)");
  await settle(`document.querySelector('[data-testid="page-search"]') && location.search === "?q=o&tag=ui&sort=desc"`);
  const goBack = await record("history-go-minus-3");
  assert.equal(goBack.searchQ, "o");

  // A deep link with a hash loads three nested loaders in one navigation.
  await driver.click('[data-testid="nav-home"]');
  await settle(`document.querySelector('[data-testid="page-home"]')`);
  await driver.click('[data-testid="jump"]');
  await settle(`document.querySelector('[data-testid="page-task"][data-id="t3"]')`);
  const jump = await record("deep-link");
  assert.equal(jump.pathname, "/projects/borealis/tasks/t3");
  assert.equal(jump.hash, "#notes");
  assert.deepEqual(jump.crumbs, ["Home", "Projects", "Borealis", "Map the sky"]);
  await snap("react-router-deep-link");

  return { checkpoints, screenshots };
}

export default {
  name: "lib-react-router",
  dir: "apps/lib-react-router",
  libraries: ["react-router"],
  script: runReactRouterScript,
};
