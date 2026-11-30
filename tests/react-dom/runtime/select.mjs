// SPDX-License-Identifier: MIT
// The runtime lane runs exactly the cases cases.json excludes from the
// Node lane, by their full Jest names.

/** Every excluded case, in inventory order, with its suite and missing feature. */
export function excludedCases(inventory) {
  const cases = [];
  for (const [suite, { excluded }] of Object.entries(inventory.suites)) {
    for (const { name, missingFeature } of excluded) {
      if (!Object.hasOwn(inventory.missingFeatures, missingFeature)) {
        throw new Error(`${suite}: "${name}" names an unknown missing feature ${missingFeature}`);
      }
      cases.push({ suite, name, missingFeature });
    }
  }
  const names = cases.map(({ suite, name }) => `${suite}\0${name}`);
  if (new Set(names).size !== names.length) throw new Error("cases.json lists an excluded case twice");
  return cases;
}

/**
 * Every case of the inventory, passing ones first per suite, for a control
 * run of the whole suite set in the runtime.
 */
export function allCases(inventory) {
  const excluded = excludedCases(inventory);
  return Object.entries(inventory.suites).flatMap(([suite, { passing }]) => [
    ...passing.map(name => ({ suite, name, missingFeature: "none" })),
    ...excluded.filter(item => item.suite === suite),
  ]);
}

/** An anchored pattern that matches exactly the given full names. */
export function namePattern(cases) {
  if (cases.length === 0) throw new Error("No cases selected");
  return `^(?:${[...new Set(cases.map(({ name }) => name))].map(RegExp.escape).join("|")})$`;
}

/**
 * Lane results checked against the selection: one result per selected case,
 * nothing else, with a short reason for every case that did not pass. A
 * suite may define two tests with one full name; the inventory then lists
 * the name twice, and the n-th listing takes the n-th result.
 */
export function caseResults(cases, suites) {
  const bySuite = new Map(suites.map(suite => [suite.suite, suite]));
  const key = (suite, name) => `${suite}\0${name}`;
  const selected = new Map();
  for (const { suite, name } of cases) selected.set(key(suite, name), (selected.get(key(suite, name)) ?? 0) + 1);
  const taken = new Map();
  const results = [];
  for (const { suite, name, missingFeature } of cases) {
    const ran = bySuite.get(suite);
    const matches = ran?.results?.filter(result => result.name === name) ?? [];
    if (matches.length > selected.get(key(suite, name))) throw new Error(`${suite}: "${name}" ran ${matches.length} times`);
    const index = taken.get(key(suite, name)) ?? 0;
    taken.set(key(suite, name), index + 1);
    const result = matches[index];
    const status = result?.status === "passed" ? "pass" : "fail";
    const entry = { suite, name, missingFeature, status };
    if (status === "fail") {
      entry.reason = result === undefined
        ? `not run: ${ran?.error ?? "the suite reported no result for this case"}`
        : summarize(result.errors);
    }
    results.push(entry);
  }
  for (const suite of suites) {
    for (const result of suite.results ?? []) {
      if (!selected.has(key(suite.suite, result.name))) {
        throw new Error(`${suite.suite}: "${result.name}" ran but was not selected`);
      }
    }
  }
  return results;
}

/** The first meaningful line of a failure, without ANSI colour or stack frames. */
export function summarize(errors) {
  const text = (errors ?? []).join("\n").replace(/\u001b\[[0-9;]*m/g, "");
  const lines = text.split("\n").map(line => line.trim()).filter(line => line !== "" && !line.startsWith("at "));
  const summary = lines.slice(0, 3).join(" ").replace(/\s+/g, " ");
  return summary.length > 300 ? summary.slice(0, 297) + "..." : summary || "failed without an error message";
}
