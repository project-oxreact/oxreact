// SPDX-License-Identifier: MIT
// Canonical accessibility tree normalization and assertions across Chromium
// (CDP AXTree), V8 oxreact-runtime (a11y.dump), and oxreact-compact (AccessKit
// trace {"a11y": true}).

const ACCESSKIT_ROLE_ALIASES = Object.freeze({
  Label: "statictext",
  StaticText: "statictext",
  TextRun: "textrun",
  InlineTextBox: "inlinetextbox",
  TextInput: "textbox",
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
});

export const ROOT_FOCUS_ROLES = new Set(["rootwebarea", "window", "document"]);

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

/**
 * Normalizes a Chromium CDP AXTree dump (`{ version, frames }`) into canonical
 * `{ role, name, focused, value }` records.
 */
export function normalizeChromiumA11y(tree) {
  if (!tree || !Array.isArray(tree.frames)) return [];
  const out = [];
  for (const frame of tree.frames) {
    for (const node of frame.nodes ?? []) {
      if (node.ignored) continue;
      const props = Object.fromEntries(
        (node.properties ?? []).map((p) => [p.name, p.value?.value]),
      );
      const role = normalizeRole(node.role?.value ?? "");
      const name = normalizeText(node.name?.value ?? "");
      const value = normalizeText(node.value?.value ?? "");
      out.push({
        role,
        name,
        focused: Boolean(props.focused),
        value,
      });
    }
  }
  return out;
}

/**
 * Normalizes a V8 oxreact-runtime `a11y.dump` response (`{ nodes, focus }`).
 */
export function normalizeV8A11y(tree) {
  if (!tree || !Array.isArray(tree.nodes)) return [];
  const focusId = tree.focus;
  return tree.nodes.map((node) => {
    const rawRole = String(node.role ?? "");
    const role = normalizeRole(rawRole);
    const rawName = rawRole === "Label" || rawRole === "TextRun"
      ? (node.value ?? node.name ?? "")
      : (node.name ?? "");
    return {
      role,
      name: normalizeText(rawName),
      focused: focusId !== null && focusId !== undefined && node.id === focusId,
      value: normalizeText(node.value ?? ""),
    };
  });
}

/**
 * Normalizes an `oxreact-compact` `{"a11y": true}` step result
 * (`[{ role, name, focused, value }]`).
 */
export function normalizeCompactA11y(nodes) {
  if (!Array.isArray(nodes)) return [];
  return nodes.map((node) => {
    const rawRole = String(node?.role ?? "");
    const role = normalizeRole(rawRole);
    const rawName = rawRole === "Label" || rawRole === "TextRun"
      ? (node?.value ?? node?.name ?? "")
      : (node?.name ?? "");
    return {
      role,
      name: normalizeText(rawName),
      focused: Boolean(node?.focused),
      value: normalizeText(node?.value ?? ""),
    };
  });
}

/**
 * Dispatches normalization by engine identifier ("chromium" | "v8" | "compact").
 */
export function normalizeA11yTree(engine, rawTree) {
  if (engine === "chromium") return normalizeChromiumA11y(rawTree);
  if (engine === "v8") return normalizeV8A11y(rawTree);
  if (engine === "compact" || engine === "quickjs-ng") return normalizeCompactA11y(rawTree);
  // Fallback heuristic for already-normalized arrays.
  if (Array.isArray(rawTree)) return normalizeCompactA11y(rawTree);
  if (rawTree && Array.isArray(rawTree.frames)) return normalizeChromiumA11y(rawTree);
  if (rawTree && Array.isArray(rawTree.nodes)) return normalizeV8A11y(rawTree);
  return [];
}

/**
 * Evaluates a list of accessibility expectations against canonical nodes.
 * Each expectation:
 *   { role: string, name: string, focused?: boolean, count?: number, minCount?: number }
 * Returns { pass: boolean, checks: Array<{ expectation, pass, matchedCount, reason }> }.
 */
export function evaluateA11yExpectations(nodes, expectations, label = "a11y") {
  const checks = [];
  let allPass = true;

  for (const exp of expectations) {
    const targetRole = normalizeRole(exp.role);
    const targetName = normalizeText(exp.name);
    const matches = nodes.filter(
      (n) => n.role === targetRole && n.name === targetName,
    );

    let pass = true;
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

    if (!pass) allPass = false;
    checks.push({
      expectation: { role: targetRole, name: targetName, ...(exp.focused !== undefined ? { focused: exp.focused } : {}), ...(exp.count !== undefined ? { count: exp.count } : {}), ...(exp.minCount !== undefined ? { minCount: exp.minCount } : {}) },
      pass,
      matchedCount: matches.length,
      ...(reason ? { reason } : {}),
    });
  }

  return { pass: allPass, checks };
}
