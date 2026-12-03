// SPDX-License-Identifier: MIT
import { connectedInputTarget, Element, nativeRead, nodeId } from "../document.js";
import type { Document } from "../document.js";
import { dispatchTrustedEvent, Event } from "../events.js";
import { comparePoints, nodeLength, nodeRoot } from "../range.js";
import { applyDocumentSelection, documentSelectionAnchor } from "../selection.js";
import { editingHostFor } from "./host.js";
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

function extendPress(press: DocumentPress, unit: Unit): void {
  const { start, end } = press.base;
  const backward = comparePoints(unit.start.node, unit.start.offset, start.node, start.offset) < 0;
  const base = backward ? end : start;
  let focus = backward ? unit.start : unit.end;
  if (press.host && !press.host.contains(focus.node)) {
    focus = { node: press.host, offset: backward ? 0 : press.host.childNodes.length, upstream: !backward };
  }
  applyDocumentSelection(press.target.ownerDocument, base, focus, null, press.directionless);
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
  const base = liveAnchor ? { start: liveAnchor, end: liveAnchor } : unit;
  const press = { target, host: editingHostFor(base.start.node), clickCount, directionless, base };
  extendPress(press, unit);
  return press;
}

export function updateDocumentPress(press: DocumentPress, hit: Element | null, x: number, y: number): void {
  const { target, base } = press;
  const document = target.ownerDocument;
  if (!target.isConnected || [base.start, base.end].some(p => nodeRoot(p.node) !== document || p.offset > nodeLength(p.node))) return;
  const unit = hitUnit(hit ?? press.host ?? document.documentElement ?? target, x, y, press.clickCount, base.start);
  if (unit) extendPress(press, unit);
}
