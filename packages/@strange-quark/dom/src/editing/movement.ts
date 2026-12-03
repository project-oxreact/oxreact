// SPDX-License-Identifier: MIT
import { connectedInputTarget, nativeRead, nodeId } from "../document.js";
import type { Document, Element, Node } from "../document.js";
import { nodeRoot } from "../range.js";
import { syncCaretScroll } from "../scroll.js";

export type Point = { node: Node; offset: number; upstream: boolean };
export type Navigation = { anchorUpstream: boolean; upstream: boolean; xHint: number | null; directionless: boolean };
export const initialNavigation: Navigation = { anchorUpstream: false, upstream: false, xHint: null, directionless: false };
type Moved = { node: number; offset: number; upstream: boolean; xHint: number | null };

/** Measure one move. The caller decides whether to publish a new selection. */
export function measureMove(document: Document, anchor: Point, from: Point, scope: Element | null,
  alter: string, direction: string, granularity: string, xHint: number | null): { focus: Point; xHint: number | null } | null {
  if (nodeRoot(anchor.node) !== document || nodeRoot(from.node) !== document ||
      (scope !== null && nodeRoot(scope) !== document)) return null;
  const reply = nativeRead(from.node, 19, {
    anchor: nodeId(anchor.node), anchorOffset: anchor.offset, anchorUpstream: anchor.upstream,
    offset: from.offset, upstream: from.upstream, scope: scope ? nodeId(scope) : 0, alter, direction, granularity, xHint,
  }) as Moved | null;
  if (!reply) return null;
  const node = connectedInputTarget(document, reply.node);
  return node ? { focus: { node, offset: reply.offset, upstream: reply.upstream }, xHint: reply.xHint } : null;
}

export function revealMove(host: Element, point: Point): void {
  if (nativeRead(host, 17, [nodeId(point.node), point.offset])) {
    syncCaretScroll(host.ownerDocument, point.node.nodeType === 1 ? point.node as Element : point.node.parentElement);
  }
}
