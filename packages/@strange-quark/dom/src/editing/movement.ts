// SPDX-License-Identifier: MIT
import { connectedInputTarget, Element, nativeRead, nodeId } from "../document.js";
import type { Document, Node } from "../document.js";
import { isEditable } from "./host.js";
import { nodeRoot } from "../range.js";

export type Point = { node: Node; offset: number; upstream: boolean };
export type Navigation = { anchorUpstream: boolean; upstream: boolean; xHint: number | null };
export const initialNavigation: Navigation = { anchorUpstream: false, upstream: false, xHint: null };
type Moved = { node: number; offset: number; upstream: boolean; xHint: number | null };

export function movementScope(node: Node): Element | null {
  let element = node instanceof Element ? node : node.parentElement;
  if (!isEditable(element)) return null;
  while (element?.parentElement && isEditable(element.parentElement)) element = element.parentElement;
  return element;
}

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
  nativeRead(host, 17, [nodeId(point.node), point.offset]);
}
