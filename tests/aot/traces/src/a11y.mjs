// SPDX-License-Identifier: MIT
// Canonical accessibility tree normalization and rich state/relation assertions
// across Chromium (CDP AXTree), V8 oxreact-runtime (a11y.dump), and
// oxreact-compact (AccessKit trace {"a11y": true} or control a11y.dump).

const ACCESSKIT_ROLE_ALIASES = Object.freeze({
  Label: "statictext",
  StaticText: "statictext",
  TextRun: "textrun",
  InlineTextBox: "inlinetextbox",
  TextInput: "textbox",
  MultilineTextInput: "textbox",
  RadioButton: "radio",
  CheckBox: "checkbox",
  GenericContainer: "generic",
  RootWebArea: "rootwebarea",
  Window: "window",
  Document: "document",
  Main: "main",
  Heading: "heading",
  Button: "button",
  Group: "group",
  Region: "region",
  Status: "status",
  List: "list",
  ListItem: "listitem",
  Section: "region",
  ComboBox: "combobox",
  Slider: "slider",
  ProgressIndicator: "progressbar",
  Meter: "meter",
});

export const ROOT_FOCUS_ROLES = new Set(["rootwebarea", "window", "document"]);

const RICH_A11Y_KEYS = Object.freeze([
  "checked",
  "expanded",
  "disabled",
  "invalid",
  "description",
  "level",
  "selected",
  "details",
  "controls",
  "activeDescendant",
]);

function normalizeRole(rawRole) {
  if (typeof rawRole !== "string") return "";
  if (Object.hasOwn(ACCESSKIT_ROLE_ALIASES, rawRole)) {
    return ACCESSKIT_ROLE_ALIASES[rawRole];
  }
  return rawRole.toLowerCase();
}

function normalizeText(value) {
  if (value == null) return "";
  return String(value).replace(/\s+/g, " ").trim();
}

function normalizeTriState(value) {
  if (value === undefined || value === null) return undefined;
  if (typeof value === "boolean") return value ? "true" : "false";
  return String(value).toLowerCase();
}

function normalizeRelationList(list) {
  if (!Array.isArray(list)) return [];
  return list.map((item) => normalizeText(item)).filter(Boolean);
}

/**
 * Classifies how much accessibility information a raw engine dump contains:
 *   - "unsupported": host RPC returned unsupported sentinel
 *   - "full": includes state & relations (Chromium CDP, V8/compact a11y.dump)
 *   - "basic": only role/name/focused/value (compact batch --trace {"a11y":true})
 */
export function detectA11yRichness(engine, rawTree) {
  if (!rawTree || rawTree.__unsupported === true) return "unsupported";
  if (engine === "chromium" || Array.isArray(rawTree.frames)) return "full";
  if (Array.isArray(rawTree.nodes)) return "full";
  if (Array.isArray(rawTree)) {
    const hasRichField = rawTree.some(
      (n) =>
        n &&
        typeof n === "object" &&
        ("checked" in n ||
          "expanded" in n ||
          "disabled" in n ||
          "invalid" in n ||
          "description" in n ||
          "details" in n ||
          "controls" in n ||
          "level" in n),
    );
    return hasRichField ? "full" : "basic";
  }
  return "unsupported";
}

/**
 * Normalizes a Chromium CDP AXTree dump (`{ version, frames }`) into canonical
 * records including state (`checked`, `expanded`, `disabled`, `invalid`,
 * `description`, `level`, `selected`) and relations (`details`, `controls`,
 * `activeDescendant`).
 */
export function normalizeChromiumA11y(tree) {
  if (!tree || !Array.isArray(tree.frames)) return [];
  const out = [];
  for (const frame of tree.frames) {
    const byNodeId = new Map((frame.nodes ?? []).map((n) => [n.nodeId, n]));
    for (const node of frame.nodes ?? []) {
      if (node.ignored) continue;
      const propsRaw = Object.fromEntries(
        (node.properties ?? []).map((p) => [p.name, p.value]),
      );
      const propVal = (name) => propsRaw[name]?.value;
      const relatedIds = (name) => {
        const related = propsRaw[name]?.relatedNodes;
        if (!Array.isArray(related)) return [];
        return related
          .map((ref) => {
            if (ref.idref) return ref.idref;
            if (ref.text) return ref.text;
            const target = byNodeId.get(ref.backendDOMNodeId);
            return target?.name?.value ?? "";
          })
          .map(normalizeText)
          .filter(Boolean);
      };

      const role = normalizeRole(node.role?.value ?? "");
      const name = normalizeText(node.name?.value ?? "");
      const value = normalizeText(node.value?.value ?? "");
      const checkedRaw = propVal("checked") ?? propVal("pressed");
      const expandedRaw = propVal("expanded");
      const levelRaw = propVal("level");
      const selectedRaw = propVal("selected");

      out.push({
        role,
        name,
        focused: Boolean(propVal("focused")),
        value,
        checked: normalizeTriState(checkedRaw),
        expanded: typeof expandedRaw === "boolean" ? expandedRaw : undefined,
        disabled: Boolean(propVal("disabled")),
        invalid: normalizeTriState(propVal("invalid")) ?? "false",
        description: normalizeText(node.description?.value ?? ""),
        level: typeof levelRaw === "number" ? levelRaw : undefined,
        selected: typeof selectedRaw === "boolean" ? selectedRaw : undefined,
        details: relatedIds("details"),
        controls: relatedIds("controls"),
        activeDescendant: relatedIds("activedescendant")[0] ?? null,
      });
    }
  }
  return out;
}

/**
 * Normalizes an AccessKit `a11y.dump` response (`{ nodes, focus }`) from either
 * V8 `oxreact-runtime` or `oxreact-compact`.
 */
export function normalizeAccessKitDump(tree) {
  if (!tree || !Array.isArray(tree.nodes)) return [];
  const focusId = tree.focus;
  const byId = new Map(tree.nodes.map((n) => [n.id, n]));
  const resolveTargets = (ids) => {
    if (!Array.isArray(ids)) return [];
    return ids
      .map((id) => {
        const target = byId.get(id);
        if (!target) return "";
        return target.authorId || target.name || "";
      })
      .map(normalizeText)
      .filter(Boolean);
  };

  return tree.nodes.map((node) => {
    const rawRole = String(node.role ?? "");
    const role = normalizeRole(rawRole);
    const rawName =
      rawRole === "Label" || rawRole === "TextRun"
        ? (node.value ?? node.name ?? "")
        : (node.name ?? "");
    const activeTarget =
      node.activeDescendant !== undefined && node.activeDescendant !== null
        ? byId.get(node.activeDescendant)
        : null;

    return {
      role,
      name: normalizeText(rawName),
      focused: focusId !== null && focusId !== undefined && node.id === focusId,
      value: normalizeText(node.value ?? ""),
      authorId: node.authorId ?? null,
      checked: normalizeTriState(node.checked),
      expanded: typeof node.expanded === "boolean" ? node.expanded : undefined,
      disabled: Boolean(node.disabled),
      invalid: normalizeTriState(node.invalid) ?? "false",
      description: normalizeText(node.description ?? ""),
      level: typeof node.level === "number" ? node.level : undefined,
      selected: typeof node.selected === "boolean" ? node.selected : undefined,
      details: resolveTargets(node.details),
      controls: resolveTargets(node.controls),
      activeDescendant: activeTarget
        ? normalizeText(activeTarget.authorId || activeTarget.name || "")
        : null,
    };
  });
}

export const normalizeV8A11y = normalizeAccessKitDump;

/**
 * Normalizes an `oxreact-compact` accessibility payload — either a full
 * `a11y.dump` object `{ nodes, focus }` or a batch `--trace` `{"a11y": true}`
 * array `[{ role, name, focused, value }]`.
 */
export function normalizeCompactA11y(rawTree) {
  if (!rawTree || rawTree.__unsupported === true) return [];
  if (Array.isArray(rawTree.nodes)) {
    return normalizeAccessKitDump(rawTree);
  }
  if (!Array.isArray(rawTree)) return [];
  return rawTree.map((node) => {
    const rawRole = String(node?.role ?? "");
    const role = normalizeRole(rawRole);
    const rawName =
      rawRole === "Label" || rawRole === "TextRun"
        ? (node?.value ?? node?.name ?? "")
        : (node?.name ?? "");
    return {
      role,
      name: normalizeText(rawName),
      focused: Boolean(node?.focused),
      value: normalizeText(node?.value ?? ""),
      authorId: node?.authorId ?? null,
      checked: normalizeTriState(node?.checked),
      expanded: typeof node?.expanded === "boolean" ? node.expanded : undefined,
      disabled: typeof node?.disabled === "boolean" ? node.disabled : undefined,
      invalid: node?.invalid !== undefined ? normalizeTriState(node.invalid) : undefined,
      description: node?.description !== undefined ? normalizeText(node.description) : undefined,
      level: typeof node?.level === "number" ? node.level : undefined,
      selected: typeof node?.selected === "boolean" ? node.selected : undefined,
      details: Array.isArray(node?.details) ? normalizeRelationList(node.details) : undefined,
      controls: Array.isArray(node?.controls) ? normalizeRelationList(node.controls) : undefined,
      activeDescendant: node?.activeDescendant ?? undefined,
    };
  });
}

/**
 * Dispatches normalization by engine identifier ("chromium" | "v8" | "compact").
 */
export function normalizeA11yTree(engine, rawTree) {
  if (!rawTree || rawTree.__unsupported === true) return [];
  if (engine === "chromium") return normalizeChromiumA11y(rawTree);
  if (engine === "v8") return normalizeV8A11y(rawTree);
  if (engine === "compact" || engine === "quickjs-ng") return normalizeCompactA11y(rawTree);
  if (Array.isArray(rawTree)) return normalizeCompactA11y(rawTree);
  if (rawTree && Array.isArray(rawTree.frames)) return normalizeChromiumA11y(rawTree);
  if (rawTree && Array.isArray(rawTree.nodes)) return normalizeAccessKitDump(rawTree);
  return [];
}

/**
 * Evaluates a list of accessibility expectations against canonical nodes.
 * Each expectation supports:
 *   { role, name, focused?, count?, minCount?, checked?, expanded?, disabled?,
 *     invalid?, description?, level?, selected?, details?, controls? }
 *
 * When `richness === "unsupported"` or when a `"basic"` tree omits a required
 * state/relation property, marks the check `pass: false, unsupported: true`
 * rather than falsely passing.
 */
export function evaluateA11yExpectations(
  nodes,
  expectations,
  label = "a11y",
  { richness = "full", unsupportedReason = null } = {},
) {
  const checks = [];
  let allPass = true;
  let unsupportedCount = 0;

  for (const exp of expectations) {
    const targetRole = normalizeRole(exp.role);
    const targetName = normalizeText(exp.name);
    const summaryExp = {
      role: targetRole,
      name: targetName,
      ...(exp.focused !== undefined ? { focused: exp.focused } : {}),
      ...(exp.count !== undefined ? { count: exp.count } : {}),
      ...(exp.minCount !== undefined ? { minCount: exp.minCount } : {}),
    };
    for (const key of RICH_A11Y_KEYS) {
      if (exp[key] !== undefined) summaryExp[key] = exp[key];
    }

    if (richness === "unsupported") {
      allPass = false;
      unsupportedCount++;
      checks.push({
        expectation: summaryExp,
        pass: false,
        unsupported: true,
        matchedCount: 0,
        reason: `${label}: accessibility tree unsupported (${unsupportedReason ?? "host lacks a11y.dump RPC"})`,
      });
      continue;
    }

    const matches = nodes.filter(
      (n) => n.role === targetRole && n.name === targetName,
    );

    let pass = true;
    let unsupported = false;
    let reason = null;

    if (exp.minCount !== undefined) {
      if (matches.length < exp.minCount) {
        pass = false;
        reason = `${label}: expected >= ${exp.minCount} ${targetRole} "${targetName}", found ${matches.length}`;
      }
    } else {
      const expectedCount = exp.count ?? 1;
      if (matches.length !== expectedCount) {
        pass = false;
        reason = `${label}: expected ${expectedCount} ${targetRole} "${targetName}", found ${matches.length}`;
      }
    }

    if (pass && exp.focused !== undefined) {
      const expectedFocused = Boolean(exp.focused);
      const anyMatch = matches.some((m) => m.focused === expectedFocused);
      const allMatch = matches.length > 0 && matches.every((m) => m.focused === expectedFocused);
      if (!allMatch && !(exp.minCount !== undefined && anyMatch)) {
        pass = false;
        reason = `${label}: ${targetRole} "${targetName}" expected focused=${expectedFocused}, got [${matches.map((m) => m.focused).join(", ")}]`;
      }
    }

    if (pass && matches.length > 0) {
      for (const key of RICH_A11Y_KEYS) {
        if (exp[key] === undefined) continue;
        if (richness === "basic" && matches.every((m) => m[key] === undefined)) {
          pass = false;
          unsupported = true;
          unsupportedCount++;
          reason = `${label}: ${targetRole} "${targetName}" requires "${key}" state/relation, but host only returned basic {role,name,focused,value} a11y payload`;
          break;
        }
        if (key === "details" || key === "controls") {
          const expectedList = normalizeRelationList(exp[key]);
          const ok = matches.every((m) => {
            const actual = normalizeRelationList(m[key]);
            return expectedList.every((item) => actual.includes(item));
          });
          if (!ok) {
            pass = false;
            reason = `${label}: ${targetRole} "${targetName}" expected ${key} containing ${JSON.stringify(expectedList)}, got ${JSON.stringify(matches.map((m) => m[key]))}`;
            break;
          }
        } else if (key === "description") {
          const expectedDesc = normalizeText(exp[key]);
          const ok = matches.every((m) => normalizeText(m.description) === expectedDesc);
          if (!ok) {
            pass = false;
            reason = `${label}: ${targetRole} "${targetName}" expected description=${JSON.stringify(expectedDesc)}, got ${JSON.stringify(matches.map((m) => m.description))}`;
            break;
          }
        } else if (key === "checked" || key === "invalid") {
          const expectedTri = normalizeTriState(exp[key]);
          const ok = matches.every((m) => normalizeTriState(m[key]) === expectedTri);
          if (!ok) {
            pass = false;
            reason = `${label}: ${targetRole} "${targetName}" expected ${key}=${JSON.stringify(expectedTri)}, got ${JSON.stringify(matches.map((m) => m[key]))}`;
            break;
          }
        } else {
          const ok = matches.every((m) => m[key] === exp[key]);
          if (!ok) {
            pass = false;
            reason = `${label}: ${targetRole} "${targetName}" expected ${key}=${JSON.stringify(exp[key])}, got ${JSON.stringify(matches.map((m) => m[key]))}`;
            break;
          }
        }
      }
    }

    if (!pass) allPass = false;
    checks.push({
      expectation: summaryExp,
      pass,
      ...(unsupported ? { unsupported: true } : {}),
      matchedCount: matches.length,
      ...(reason ? { reason } : {}),
    });
  }

  return { pass: allPass, unsupportedCount, checks };
}
