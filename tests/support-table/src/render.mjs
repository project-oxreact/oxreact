// SPDX-License-Identifier: MIT
// Renders docs/support.md from its three inputs. It is a pure function of
// them, so the committed page can be checked by rendering it again.

import { PAGE_ORDER, areaOf, familyOf } from "./areas.mjs";

const code = (text) => `\`${text}\``;
const byName = (a, b) => {
  const left = a.toLowerCase();
  const right = b.toLowerCase();
  return left < right ? -1 : left > right ? 1 : a < b ? -1 : a > b ? 1 : 0;
};
const count = (n) => n.toLocaleString("en-US");
const plural = (n, one, many = `${one}s`) => `${count(n)} ${n === 1 ? one : many}`;

/** The anchor GitHub and the docs site give a heading. */
export function slug(heading) {
  return heading.toLowerCase().replace(/[^\p{L}\p{N}\s_-]/gu, "").trim().replace(/\s/g, "-");
}

const list = (names, format = code) => [...names].sort(byName).map(format).join(", ");

/** A markdown table, or "None." for no rows. */
function table(headings, rows) {
  if (rows.length === 0) return ["None."];
  return [
    `| ${headings.join(" | ")} |`,
    `| ${headings.map(() => "---").join(" | ")} |`,
    ...rows.map((row) => `| ${row.join(" | ")} |`),
  ];
}

/** A collapsed list for a long one, so the page stays short. */
function details(summary, body) {
  return [`<details><summary>${summary}</summary>`, "", body, "", "</details>"].join("\n");
}

// ---- CSS ----

const CLASSES = [
  {
    key: "supported",
    heading: "Supported",
    meaning: "Style computes it, and neither layout nor paint is known to skip it.",
  },
  {
    key: "exceptions",
    heading: "Supported with exceptions",
    meaning: "Layout or paint ignores some of its values.",
  },
  {
    key: "layout",
    heading: "Ignored by layout",
    meaning: "Style computes it, but layout does not act on it.",
  },
  {
    key: "paint",
    heading: "Ignored by paint",
    meaning: "Style computes it, but paint does not draw it.",
  },
  {
    key: "dropped",
    heading: "Dropped by style",
    meaning: "Stylo knows the name but drops the declaration: a preference keeps it off, or the engine keeps it to itself.",
  },
];

function classOf(property) {
  return property.support === "ignored" ? property.by : property.support;
}

function sameSupport(a, b) {
  return classOf(a) === classOf(b) && JSON.stringify(a.gaps) === JSON.stringify(b.gaps) &&
    a.cssSupports === b.cssSupports;
}

/**
 * The properties to list, each with the aliases that share its support.
 * An alias whose support differs from its property's is listed on its own.
 */
export function groupProperties(properties) {
  const byNameMap = new Map(properties.map((property) => [property.name, property]));
  const entries = new Map();
  for (const property of properties) {
    if (property.kind !== "alias") entries.set(property.name, { ...property, aliases: [] });
  }
  for (const property of properties) {
    if (property.kind !== "alias") continue;
    const target = byNameMap.get(property.of);
    if (target !== undefined && sameSupport(property, target)) entries.get(property.of).aliases.push(property.name);
    else entries.set(property.name, { ...property, aliases: [] });
  }
  return [...entries.values()].sort((a, b) => byName(a.name, b.name));
}

function propertyName(entry) {
  const aliases = entry.aliases.length === 0 ? "" : ` (${list(entry.aliases)})`;
  return `${code(entry.name)}${aliases}`;
}

function describeGap(gap) {
  switch (gap.values) {
    case "keywords": return list(gap.list);
    case "except": return `any value but ${list(gap.list)}`;
    case "containing": return `any value containing ${gap.list.map(code).join(" or ")}`;
    default: return "every value";
  }
}

function cssSection(css, chromium) {
  const entries = groupProperties(css.properties);
  const inClass = (key) => entries.filter((entry) => classOf(entry) === key);
  const aliases = css.properties.filter((property) => property.kind === "alias").length;
  const longhands = css.properties.filter((property) => property.kind === "longhand").length;
  const shorthands = css.properties.filter((property) => property.kind === "shorthand").length;
  const known = new Set(css.properties.map((property) => property.name));
  const unknown = chromium.cssProperties.filter((name) => !known.has(name));
  const supportsOf = (key) => {
    const answers = new Set(inClass(key).map((entry) => entry.cssSupports));
    if (answers.size === 0) return "–";
    return answers.size === 1 ? String([...answers][0]) : "varies";
  };

  const out = [
    "## CSS",
    "",
    "[Stylo](https://github.com/servo/stylo) parses and computes the CSS; layout and paint decide what of it a",
    "window shows (see [§6 Style](architecture.md#6-style)). The development build prints a warning, once per",
    "property and stylesheet location, for each declaration this table does not call supported: the warnings",
    "and the table come from the same tables in",
    "[`crates/squark-style/src/support.rs`](../crates/squark-style/src/support.rs).",
    "",
    `Stylo's Servo build knows ${plural(longhands, "longhand")} and ${plural(shorthands, "shorthand")}, and ` +
      `${plural(aliases, "alias", "aliases")} for them, each judged as the property it names.`,
    "",
    "| Class | Properties | `CSS.supports()` | What happens |",
    "| --- | ---: | :---: | --- |",
    ...CLASSES.map((cls) =>
      `| [${cls.heading}](#${slug(cls.heading)}) | ${count(inClass(cls.key).length)} | ${supportsOf(cls.key)} | ${cls.meaning} |`),
    `| [Not known to Stylo](#not-known-to-stylo) | ${count(unknown.length)} in Chromium | false | ` +
      "Stylo drops it as any browser drops an unknown property. |",
    "",
    "`CSS.supports()` and `@supports` answer `false` for a declaration layout or paint ignores, including",
    "the ignored values of a property supported with exceptions, so an app takes its fallback path.",
    "Values such as `none` that ask for what the engine does anyway are supported and never warned",
    "about; the tables below list them where they matter.",
    "",
  ];

  out.push("### Supported with exceptions", "");
  out.push(...table(["Property", "Ignored values", "Ignored by"], inClass("exceptions").flatMap((entry) =>
    entry.gaps.map((gap) => [propertyName(entry), describeGap(gap), gap.consumer]))), "");

  for (const key of ["layout", "paint"]) {
    const cls = CLASSES.find((candidate) => candidate.key === key);
    out.push(`### ${cls.heading}`, "");
    out.push(...table(["Property", "Values that change nothing"], inClass(key).map((entry) =>
      [propertyName(entry), entry.noOps === undefined ? "" : list(entry.noOps)])), "");
  }

  out.push(
    "### Dropped by style",
    "",
    "Stylo drops these, so they never reach the cascade and `CSS.supports()` answers `false`. `none`, `auto`",
    "and `normal` are not warned about, nor are the values in brackets after a name: they leave the",
    "property where the engine has it anyway.",
    "",
    inClass("dropped").map((entry) => {
      const extra = (entry.noOps ?? []).filter((value) => !["none", "auto", "normal"].includes(value));
      return extra.length === 0 ? propertyName(entry) : `${propertyName(entry)} [${list(extra)}]`;
    }).join(", ") || "None.",
    "",
    "### Supported",
    "",
    details(`${plural(inClass("supported").length, "property", "properties")}`,
      inClass("supported").map(propertyName).join(", ")),
    "",
    "### Not known to Stylo",
    "",
    `The reference Chromium supports ${plural(unknown.length, "property", "properties")} that Stylo's Servo build`,
    "does not know. A declaration of one is dropped silently, and `CSS.supports()` answers `false`.",
  );
  if (css.unknownGapProperties.length > 0) {
    out.push(
      `The development build still names ${list(css.unknownGapProperties)} in its warnings as ignored by`,
      "layout or paint, though they never get that far.",
    );
  }
  out.push("", details(`${plural(unknown.length, "property", "properties")}`, list(unknown)), "");

  out.push(
    "### At-rules",
    "",
    "Stylo keeps or drops each at-rule as it parses an author stylesheet. A kept rule's declarations are",
    "then judged by the property tables above.",
    "",
    ...table(["At-rule", "Stylo", "Judged by"], css.atRules.map((rule) =>
      [code(rule.name), rule.kept ? "kept" : "dropped", code(rule.example)])),
  )
  out.push(
    "",
    "### Selectors",
    "",
    ...css.droppedSelectors.map((selector) =>
      `- A rule whose selector list contains ${code(selector)} is dropped whole, the other selectors in the list ` +
        `included, because Stylo cannot parse ${code(selector)}. The development build warns about it.`),
    "",
  );
  return out;
}

// ---- Web APIs ----

const display = (name, kind) => (kind === "function" ? code(`${name}()`) : code(name));

/** Families this large are summed up in a line; the full list follows. */
export const FAMILY_SIZE = 6;
/** Element interfaces are named one by one: which ones are missing matters. */
const LISTED_FAMILIES = new Set(["HTML…"]);

function families(names) {
  const groups = new Map();
  for (const name of names) {
    const family = familyOf(name);
    groups.set(family, [...(groups.get(family) ?? []), name]);
  }
  return [...groups].filter(([family, members]) => members.length >= FAMILY_SIZE && !LISTED_FAMILIES.has(family));
}

/** Names, with each large family summed up as `Prefix…` (n). */
export function summarize(names, kinds) {
  const summed = new Map(families(names));
  const parts = [];
  for (const [family, members] of summed) {
    parts.push({ key: family.replace("…", ""), text: `${code(family)} (${members.length})` });
  }
  for (const name of names) {
    if (!summed.has(familyOf(name))) parts.push({ key: name, text: display(name, kinds.get(name)) });
  }
  return parts.sort((a, b) => byName(a.key, b.key)).map((part) => part.text).join(", ");
}

function webSection(chromium, squark) {
  const kinds = new Map();
  for (const name of chromium.interfaces) kinds.set(name, "interface");
  for (const name of chromium.functions) kinds.set(name, "function");
  for (const name of chromium.objects) kinds.set(name, "object");
  const reference = [...kinds.keys()];
  const extra = Object.keys(squark).filter((name) => !kinds.has(name)).sort(byName);
  for (const name of extra) kinds.set(name, squark[name]);

  const areas = new Map(PAGE_ORDER.map((area) => [area, { chromium: [], defined: [], missing: [], extra: [] }]));
  for (const name of reference) {
    const area = areas.get(areaOf(name));
    area.chromium.push(name);
    (Object.hasOwn(squark, name) ? area.defined : area.missing).push(name);
  }
  for (const name of extra) areas.get(areaOf(name)).extra.push(name);
  const shown = PAGE_ORDER.filter((name) => {
    const area = areas.get(name);
    return area.chromium.length + area.extra.length > 0;
  });
  const total = (key) => shown.reduce((sum, name) => sum + areas.get(name)[key].length, 0);

  const out = [
    "## Web APIs",
    "",
    `squark-dom defines ${count(total("defined"))} of the ${count(reference.length)} interfaces, functions and`,
    "objects that the reference Chromium has on `window` (see",
    "[§11 Web APIs and libraries](architecture.md#11-web-apis-and-libraries)).",
    "",
    "**Not defined means absent.** `'Name' in window` is `false` for each name listed as not defined, so",
    "an app that detects the feature behaves as it does in a browser without it, and takes its fallback.",
    "",
    "Top-level windows in Linux apps, signed macOS app bundles, and Windows apps installed with their per-user installer expose",
    "[`Notification`](native-modules.md#desktop-notifications) while their notification service is available.",
    "",
    "ECMAScript's built-ins (`Promise`, `Intl`, `WebAssembly`, …) come from V8 and are not counted, nor",
    "are event handler properties (`onclick`, …) and plain values (`innerWidth`, …). Functions are",
    `shown with \`()\`. A family of ${FAMILY_SIZE} or more names is summed up as \`Prefix…\` or \`…Suffix\`,`,
    "and the full list follows it.",
    "",
    "| Area | In Chromium | Defined | Not defined |",
    "| --- | ---: | ---: | ---: |",
    ...shown.map((name) => {
      const area = areas.get(name);
      return `| [${name}](#${slug(name)}) | ${count(area.chromium.length)} | ` +
        `${count(area.defined.length)} | ${count(area.missing.length)} |`;
    }),
    `| **All** | **${count(reference.length)}** | **${count(total("defined"))}** | ` +
      `**${count(total("missing"))}** |`,
    "",
  ];
  if (extra.length > 0) {
    out.push(`squark-dom also defines ${list(extra, (name) => display(name, kinds.get(name)))}, which Chromium does not.`,
      "");
  }
  out.push(
    "The runtime also leaves `__squark`, its internal host bindings, on the global, and keeps the API",
    "of [native modules](native-modules.md) under a symbol rather than a name.",
    "On Linux, that API exposes [`tray`](native-modules.md#system-tray-on-linux) while the session has",
    "both a StatusNotifier watcher and a tray host. It exposes",
    "[`globalShortcut`](native-modules.md#global-shortcuts) on macOS, Windows and X11, and on Wayland desktops",
    "with the GlobalShortcuts portal.",
    "",
  );

  for (const name of shown) {
    const area = areas.get(name);
    out.push(`### ${name}`, "");
    const show = (names) => list(names, (item) => display(item, kinds.get(item)));
    out.push(`**Defined (${count(area.defined.length)}):** ${area.defined.length === 0 ? "none" : show(area.defined)}.`, "");
    if (area.extra.length > 0) out.push(`**Also defined, though Chromium does not:** ${show(area.extra)}.`, "");
    if (area.missing.length > 0) {
      out.push(`**Not defined (${count(area.missing.length)}):** ${summarize(area.missing, kinds)}.`, "");
      if (families(area.missing).length > 0) {
        out.push(details(`Every name not defined in ${name}`,
          list(area.missing, (item) => display(item, kinds.get(item)))), "");
      }
    }
  }
  return out;
}

// ---- Page ----

/**
 * @param {object} inputs
 * @param {object} inputs.css crates/squark-style/tests/support_table.json
 * @param {object} inputs.chromium tests/support-table/data/chromium.json
 * @param {Record<string, string>} inputs.squark the names squark-dom defines, with their kinds
 */
export function renderPage({ css, chromium, squark }) {
  const lines = [
    "# Support table",
    "",
    "<!-- Generated by tests/support-table/src/generate.mjs from the code. Do not edit it by hand. -->",
    "",
    "What Strange Quark supports, generated from its code and compared with the reference Chromium,",
    `${chromium.version}. [CSS](#css) comes from the tables behind the development build's CSS warnings,`,
    "[Web APIs](#web-apis) from what squark-dom defines on `window`. `cargo test` and `npm test` fail when",
    "the code changes and this page does not; [How this page is made](#how-this-page-is-made) says how",
    "to regenerate it.",
    "",
    ...cssSection(css, chromium),
    ...webSection(chromium, squark),
    "## How this page is made",
    "",
    "- **CSS.** [`crates/squark-style/tests/support_table.rs`](../crates/squark-style/tests/support_table.rs)",
    "  asks [`support.rs`](../crates/squark-style/src/support.rs) to classify every property Stylo's",
    "  property list holds, with the same tables and functions the warnings and `CSS.supports()` use,",
    "  and checks the result against",
    "  [`support_table.json`](../crates/squark-style/tests/support_table.json).",
    "- **Web APIs.** [`window.mjs`](../tests/support-table/src/window.mjs) installs squark-dom's build",
    "  in a fresh Node `vm` realm, with the install calls squark-js makes, and lists what the window",
    "  then defines.",
    "- **Chromium.** [`chromium.json`](../tests/support-table/data/chromium.json) holds the pinned",
    "  Chromium's window and CSS properties, read on a secure page by",
    "  [`chromium.mjs`](../tests/support-table/src/chromium.mjs).",
    "- **This page.** [`generate.mjs`](../tests/support-table/src/generate.mjs) renders it from the",
    "  three. `npm test` renders it again and fails if this file differs.",
    "",
    "After a change to what Strange Quark supports:",
    "",
    "```sh",
    "SQUARK_UPDATE_GOLDEN=1 cargo test -p squark-style --test support_table",
    "npm run build --workspace @strange-quark/dom",
    "npm run generate --workspace @strange-quark/support-table",
    "```",
    "",
    "After the pinned Chromium changes, run `npm run chromium --workspace @strange-quark/support-table`",
    "first.",
    "",
  ];
  return lines.join("\n");
}
