// SPDX-License-Identifier: MIT
// Select all outside a text field.

import { childrenOf, Element, Text } from "../document.js";
import type { Document, Node } from "../document.js";
import { dispatchTrustedEvent, Event } from "../events.js";
import { nodeIndex } from "../range.js";
import { documentSelection } from "../selection.js";
import { atoms, computed, unserialized } from "./copy.js";
import { editingHostFor } from "./host.js";

type Point = [Node, number];

/** The outermost editing host around a node, through uneditable islands. */
function outermostHost(node: Node | null): Element | null {
  let outer: Element | null = null;
  for (let host = node === null ? null : editingHostFor(node); host !== null;
       host = host.parentElement === null ? null : editingHostFor(host.parentElement)) outer = host;
  return outer;
}

/** The first or last position in `node` that a selection can rest on. */
function edge(node: Node, last: boolean): Point | null {
  if (node instanceof Text) {
    return /^[\t\n\f\r ]*$/.test(node.data) ? null : [node, last ? node.length : 0];
  }
  if (!(node instanceof Element) || unserialized.has(node.localName) ||
      computed(node, "display") === "none" || computed(node, "user-select") === "none") return null;
  const parent = node.parentNode!;
  if (atoms.has(node.localName)) return [parent, nodeIndex(node) + (last ? 1 : 0)];
  if (node.localName === "br") {
    const previous = node.previousSibling;
    return last && previous instanceof Text ? [previous, previous.length] : [parent, nodeIndex(node)];
  }
  return edgeWithin(node, last);
}

function edgeWithin(parent: Node, last: boolean): Point | null {
  const children = childrenOf(parent);
  for (let index = 0; index < children.length; index++) {
    const point = edge(children[last ? children.length - 1 - index : index], last);
    if (point !== null) return point;
  }
  return null;
}

/** What Select All would take, or null when a host has nothing to select. */
export function selectAllRange(document: Document, focused: Element | null): { root: Node; start: Point; end: Point } | null {
  const host = outermostHost(focused) ?? outermostHost(documentSelection(document).anchorNode);
  const root = host ?? document.body ?? document.documentElement;
  if (root === null) return null;
  const start: Point = edgeWithin(root, false) ?? [root, 0];
  const end: Point = edgeWithin(root, true) ?? [root, 0];
  return host !== null && start[0] === end[0] && start[1] === end[1] ? null : { root, start, end };
}

/**
 * Chromium's Select All: the contents of the editing host that has the focus
 * or the selection, and otherwise of the page. False when an empty host keeps
 * its caret.
 */
export function selectAllContents(document: Document, focused: Element | null, time: number): boolean {
  const range = selectAllRange(document, focused);
  if (range === null) return false;
  const { root, start, end } = range;
  if (dispatchTrustedEvent(root, new Event("selectstart", { bubbles: true, cancelable: true, composed: true }), time) &&
      root.isConnected) documentSelection(document).setBaseAndExtent(...start, ...end);
  return true;
}
