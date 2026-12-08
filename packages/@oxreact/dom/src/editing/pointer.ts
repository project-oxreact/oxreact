// SPDX-License-Identifier: MIT
import { connectedInputTarget, Element, focusedElement, focusFromPointer, nativeRead, nodeId } from "../document.js";
import type { Document, Node } from "../document.js";
import { dispatchTrustedEvent, Event } from "../events.js";
import { comparePoints, nodeIndex, nodeLength, nodeRoot } from "../range.js";
import { applyDocumentSelection, documentSelection, documentSelectionAnchor } from "../selection.js";
import { editingHostFor, isEditable } from "./host.js";
import { revealMove } from "./movement.js";
import type { Point } from "./movement.js";

type Unit = { start: Point; end: Point };
export type DocumentPress = { target: Element; host: Element | null; clickCount: number; directionless: boolean; base: Unit };

function hitUnit(target: Element, x: number, y: number, clickCount: number, anchor: Point | null): Unit | null {
  if (!target.isConnected) return null;
  let result: unknown;
  try {
    result = nativeRead(target, 20, { x, y, clickCount, anchor: anchor ? nodeId(anchor.node) : 0, anchorOffset: anchor?.offset ?? 0 });
  } catch {
    // A retired document or a DOM without layout has no selectable hit.
    return null;
  }
  if (!Array.isArray(result) || result.length !== 2) return null;
  const point = (value: unknown): Point | null => {
    if (!Array.isArray(value)) return null;
    const [id, offset, upstream] = value;
    const node = connectedInputTarget(target.ownerDocument, id);
    return node && Number.isInteger(offset) && offset >= 0 && offset <= nodeLength(node) ? { node, offset, upstream } : null;
  };
  const start = point(result[0]), end = point(result[1]);
  return start && end ? { start, end } : null;
}

/**
 * A drag from inside an editing host hit tests the host itself once the
 * pointer leaves it, as Chromium does, so the platform decides which position
 * a point beside, above or below it means.
 */
function hitFrom(host: Element | null, hit: Element, x: number, y: number, clickCount: number, anchor: Point): Unit | null {
  return hitUnit(host === null || host.contains(hit) ? hit : host, x, y, clickCount, anchor);
}

const atoms = new Set(["br", "canvas", "hr", "iframe", "img", "input", "select", "textarea", "video"]);

/** Whether editing starts or stops at this node. */
function isBoundary(node: Node | undefined): boolean {
  return node instanceof Element && isEditable(node) !== isEditable(node.parentElement);
}

/** The editing host or non-editable island the node belongs to; null for the rest of the page. */
function editingContext(node: Node | null): Element | null {
  let element = node === null || node instanceof Element ? node : node.parentElement;
  while (element !== null && !isBoundary(element)) element = element.parentElement;
  return element;
}

const rendered = (node: Node): boolean => node instanceof Element || node.nodeType === 3 && /[^\t\n\f\r ]/.test(node.nodeValue!);

/** The caret position at the start or end of a node's content. */
function edge(node: Node, first: boolean): Point {
  for (;;) {
    if (node instanceof Element && atoms.has(node.localName)) {
      return { node: node.parentNode!, offset: nodeIndex(node) + (first ? 0 : 1), upstream: !first };
    }
    const children: Node[] = Array.from(node.childNodes);
    const child: Node | undefined = (first ? children : children.reverse()).find(rendered);
    if (child === undefined) return { node, offset: first ? 0 : nodeLength(node), upstream: !first };
    node = child;
  }
}

/** A position beside an editing boundary moves to the text on its own side; null when there is none. */
function besideBoundary(point: Point, deep = false): Point | null {
  if (!(point.node instanceof Element)) return point;
  const children = Array.from(point.node.childNodes);
  const before = isBoundary(children[point.offset]);
  const after = isBoundary(children[point.offset - 1]);
  if (!before && !after) return point;
  if (before && after) return null;
  const sibling = before ? children.slice(0, point.offset).reverse().find(rendered) : children.slice(point.offset).find(rendered);
  if (sibling === undefined || isBoundary(sibling)) return null;
  // Chromium extends to a following element's own first position, but a press goes into it.
  return !deep && after && sibling instanceof Element && !atoms.has(sibling.localName) ?
    { node: sibling, offset: 0, upstream: false } : edge(sibling, !before);
}

/**
 * Keep a selection's focus in the editing context of its anchor, as Chromium
 * does: it stops at the edge of the anchor's host, and stops short of the
 * content of a host or island it reaches into.
 */
function withinBoundaries(base: Point, focus: Point, backward: boolean): Point {
  const own = editingContext(base.node);
  let other = editingContext(focus.node);
  if (own === other) return besideBoundary(focus) ?? focus;
  if (own !== null && !own.contains(focus.node)) return edge(own, backward);
  for (let outer = editingContext(other!.parentElement); outer !== own; outer = editingContext(other!.parentElement)) other = outer;
  return { node: other!, offset: backward ? other!.childNodes.length : 0, upstream: backward };
}

/**
 * Chromium focuses the host a selection was started in, or else the one it
 * starts in, as when a drag from after a host runs back into it.
 */
function focusSelectionHost(base: Point, focus: Point, backward: boolean, time: number): void {
  const host = editingHostFor(base.node) ?? editingHostFor((backward ? focus : base).node);
  if (host === null) return;
  const active = focusedElement(host.ownerDocument);
  if (active === null || !host.contains(active)) focusFromPointer(host.ownerDocument, host, time);
}

function extendPress(press: DocumentPress, unit: Unit, time: number): void {
  const { start, end } = press.base;
  const backward = comparePoints(unit.start.node, unit.start.offset, start.node, start.offset) < 0;
  const base = backward ? end : start;
  const focus = withinBoundaries(base, backward ? unit.start : unit.end, backward);
  applyDocumentSelection(press.target.ownerDocument, base, focus, null, press.directionless);
  focusSelectionHost(base, focus, backward, time);
  if (press.host && base.node === focus.node && base.offset === focus.offset) revealMove(press.host, focus);
}

export function beginDocumentPress(document: Document, target: Element, x: number, y: number,
  clickCount: number, shift: boolean, directionless: boolean, time: number): DocumentPress | null {
  const anchor = shift ? documentSelectionAnchor(document) : null;
  const first = hitUnit(target, x, y, 1, anchor);
  if (!first || !dispatchTrustedEvent(first.start.node, new Event("selectstart", { bubbles: true, cancelable: true }), time)) return null;
  // A listener can reflow the paragraph, move the target or remove its frame.
  if (!target.isConnected || target.ownerDocument !== document || !document.defaultView) return null;
  const unit = hitUnit(target, x, y, clickCount, anchor);
  if (!unit) return null;
  const liveAnchor = shift ? documentSelectionAnchor(document, unit.start) : null;
  const start = liveAnchor ?? besideBoundary(unit.start, true);
  const end = liveAnchor ?? besideBoundary(unit.end, true);
  // Pressed between hosts, with no text on this side of them to anchor in.
  if (start === null || end === null) {
    documentSelection(document).removeAllRanges();
    return null;
  }
  const base = { start, end };
  const press = { target, host: editingHostFor(base.start.node), clickCount, directionless, base };
  extendPress(press, liveAnchor ? unit : base, time);
  return press;
}

export function updateDocumentPress(press: DocumentPress, hit: Element | null, x: number, y: number, time: number): void {
  const { target, base } = press;
  const document = target.ownerDocument;
  if (!target.isConnected || [base.start, base.end].some(p => nodeRoot(p.node) !== document || p.offset > nodeLength(p.node))) return;
  const unit = hitFrom(press.host, hit ?? press.host ?? document.documentElement ?? target, x, y, press.clickCount, base.start);
  if (unit) extendPress(press, unit, time);
}
