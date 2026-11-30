// SPDX-License-Identifier: MIT
// apps/lib-tanstack-router: TanStack Router with code-based routes. The
// script walks nested routes with params and loaders, stars a project and
// reloads every loader with router.invalidate(), goes back and forward
// through history.back(), history.go() and the router's own history, submits
// validated search params from a form and with a functional navigate, follows
// a beforeLoad redirect, and lands on a route-level and the root not-found
// component. Both engines start at "/", so checkpoints compare the path,
// search and hash rather than the origin.

import assert from "node:assert/strict";
import { createRecorder, selectOption, waitFor } from "../scripts/library-helpers.mjs";

function snapshot(driver) {
  return driver.eval(`(() => {
    const q = (s) => document.querySelector(s);
    const clean = (el) => el.textContent.replace(/\\s+/g, " ").trim();
    const text = (s) => { const el = q(s); return el ? clean(el) : null; };
    const texts = (s) => Array.from(document.querySelectorAll(s), clean);
    return {
      pathname: location.pathname,
      search: decodeURIComponent(location.search),
      hash: location.hash,
      shown: text('[data-testid="location"]'),
      historyIndex: history.state && typeof history.state.__TSR_index === "number" ? history.state.__TSR_index : null,
      pops: text('[data-testid="pops"]'),
      status: text('[data-testid="router-status"]'),
      activeNav: texts('.nav a[data-status="active"]'),
      crumbs: texts('[data-testid="crumbs"] li'),
      pages: Array.from(document.querySelectorAll('[data-testid^="page-"]'), (el) => el.getAttribute("data-testid")),
      projects: texts('[data-testid="project-list"] li'),
      activeProject: texts('[data-testid="project-list"] a[data-status="active"]'),
      project: text('[data-testid="project-name"]'),
      owner: text('[data-testid="project-owner"]'),
      stars: text('[data-testid="stars"]'),
      tasks: texts('[data-testid="task-list"] li'),
      activeTask: texts('[data-testid="task-list"] a[data-status="active"]'),
      task: text('[data-testid="task-title"]'),
      taskParams: text('[data-testid="task-params"]'),
      taskStatus: text('[data-testid="task-status"]'),
      projectError: text('[data-testid="project-error"]'),
      results: texts('[data-testid="results"] li'),
      searchQ: q('[data-testid="search-q"]')?.value ?? null,
      searchTag: q('[data-testid="search-tag"]')?.value ?? null,
      notFound: text('[data-testid="not-found-path"]'),
    };
  })()`);
}

async function runTanStackRouterScript(driver, { screenshotDir = null } = {}) {
  const { record, snap, checkpoints, screenshots } = createRecorder(driver, { screenshotDir, snapshot, settle: true });
  const settle = async (expr) => {
    await waitFor(driver, `${expr} && document.querySelector('[data-testid="router-status"]')?.textContent === "idle"`, {
      what: expr,
    });
    await driver.waitForIdle();
  };

  await driver.waitForSelector('[data-testid="page-home"]');
  await settle(`document.querySelector('[data-testid="page-home"]')`);
  const home = await record("home");
  assert.equal(home.pathname, "/");
  assert.deepEqual(home.activeNav, ["Home"]);
  await snap("tanstack-router-home");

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

  // router.invalidate() reruns every matched loader.
  await driver.click('[data-testid="star"]');
  await settle(
    `document.querySelector('[data-testid="stars"]')?.dataset.count === "4" && !document.querySelector('[data-testid="star"]').disabled`,
  );
  const starred = await record("starred");
  assert.equal(starred.projects[0], "Apollo4");
  await snap("tanstack-router-task");

  // history.back() from outside the app, then the router's own history.
  await driver.eval("history.back()");
  await settle(`location.pathname === "/projects/apollo" && !document.querySelector('[data-testid="page-task"]')`);
  const back = await record("history-back");
  assert.equal(back.pops, "popstate 1");

  await driver.click('[data-testid="forward"]');
  await settle(`document.querySelector('[data-testid="page-task"][data-id="t2"]')`);
  const forward = await record("router-forward");
  assert.equal(forward.pops, "popstate 2");

  await driver.click('[data-testid="back"]');
  await settle(`location.pathname === "/projects/apollo" && !document.querySelector('[data-testid="page-task"]')`);
  await driver.click('[data-testid="back"]');
  await settle(`location.pathname === "/projects" && document.querySelector('[data-testid="projects-index"]')`);
  const backTwice = await record("router-back-twice");
  assert.equal(backTwice.pops, "popstate 4");

  // A loader that throws notFound() renders the route's notFoundComponent.
  await driver.click('[data-testid="ghost-link"]');
  await settle(`document.querySelector('[data-testid="project-error"]')`);
  const ghost = await record("project-not-found");
  assert.equal(ghost.pathname, "/projects/ghost");
  assert.equal(ghost.projectError, "No project named ghost");

  // Validated search params: a form submit and a functional navigate.
  await driver.click('[data-testid="nav-search"]');
  await settle(`document.querySelector('[data-testid="page-search"]')`);
  const search = await record("search");
  assert.equal(search.results.length, 8);

  await driver.click('[data-testid="search-q"]');
  await driver.type("o");
  await selectOption(driver, '[data-testid="search-tag"]', "ui");
  await driver.click('[data-testid="search-submit"]');
  await settle(`document.querySelector('[data-testid="search-tag"]')?.value === "ui"`);
  const filtered = await record("search-submitted");
  assert.deepEqual(filtered.results, ["Button ui", "Popover ui", "Router ui", "Toast ui"]);

  await driver.click('[data-testid="sort-toggle"]');
  await settle(`document.querySelector('[data-testid="results"] li')?.textContent.startsWith("Toast")`);
  const sorted = await record("search-sorted");
  assert.deepEqual(sorted.results, ["Toast ui", "Router ui", "Popover ui", "Button ui"]);
  await snap("tanstack-router-search");

  // beforeLoad throws a redirect to another route with its own search.
  await driver.click('[data-testid="nav-admin"]');
  await settle(`document.querySelector('[data-testid="search-q"]')?.value === "r"`);
  const redirected = await record("admin-redirect");
  assert.equal(redirected.pathname, "/search");
  assert.equal(redirected.searchTag, "all");
  assert.deepEqual(redirected.results.slice(0, 2), ["Row store data", "Router ui"]);

  // The root notFoundComponent catches unknown paths.
  await driver.click('[data-testid="nav-missing"]');
  await settle(`document.querySelector('[data-testid="page-not-found"]')`);
  const missing = await record("not-found");
  assert.equal(missing.pathname, "/nowhere/at-all");
  assert.equal(missing.notFound, "No route matches /nowhere/at-all");

  await driver.eval("history.go(-2)");
  await settle(`document.querySelector('[data-testid="search-tag"]')?.value === "ui"`);
  const goBack = await record("history-go-minus-2");
  assert.equal(goBack.pathname, "/search");

  // A deep link with a hash runs three nested loaders in one navigation.
  await driver.click('[data-testid="nav-home"]');
  await settle(`document.querySelector('[data-testid="page-home"]')`);
  await driver.click('[data-testid="jump"]');
  await settle(`document.querySelector('[data-testid="page-task"][data-id="t3"]')`);
  const jump = await record("deep-link");
  assert.equal(jump.pathname, "/projects/borealis/tasks/t3");
  assert.equal(jump.hash, "#notes");
  assert.deepEqual(jump.crumbs, ["Home", "Projects", "Borealis", "Map the sky"]);
  await snap("tanstack-router-deep-link");

  return { checkpoints, screenshots };
}

export default {
  name: "lib-tanstack-router",
  dir: "apps/lib-tanstack-router",
  libraries: ["@tanstack/react-router"],
  script: runTanStackRouterScript,
};
