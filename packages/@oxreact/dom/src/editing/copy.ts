// SPDX-License-Identifier: MIT
// Copy and cut of a document selection, outside text controls.

import { childrenOf, Element, nativeRead, Text } from "../document.js";
import type { Document, Node } from "../document.js";
import { dispatchTrustedEvent, InputEvent } from "../events.js";
import { nodeIndex, StaticRange } from "../range.js";
import type { Range } from "../range.js";
import { documentSelection } from "../selection.js";
import { editingHostFor } from "./host.js";

export type DocumentClip = {
  /** Where the copy or cut event goes: the element the selection starts in. */
  target: Element;
  range: Range;
  /** The editing host a cut deletes from; null leaves the document alone. */
  host: Element | null;
};

const voidElements = new Set(["area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track", "wbr"]);
export const unserialized = new Set(["head", "noscript", "script", "style", "template"]);
export const atoms = new Set(["audio", "br", "canvas", "embed", "hr", "iframe", "img", "input", "object", "select", "textarea", "video"]);
export const blockTags = new Set("address article aside blockquote body dd details dialog div dl dt fieldset figcaption figure footer form h1 h2 h3 h4 h5 h6 header hgroup hr html li main menu nav ol p pre section summary table tbody td tfoot th thead tr ul".split(" "));
// Formatting around the whole selection that its markup keeps.
const formatting = new Set("a b code del em h1 h2 h3 h4 h5 h6 i ins mark pre s small strong sub sup u".split(" "));
// The inherited and text properties Chromium writes on copied markup.
const copiedProperties = ["color", "font-family", "font-size", "font-style", "font-variant-ligatures", "font-variant-caps",
  "font-weight", "letter-spacing", "orphans", "text-align", "text-indent", "text-transform", "widows", "word-spacing",
  "-webkit-text-stroke-width", "white-space", "text-decoration-thickness", "text-decoration-style", "text-decoration-color"];

export function computed(element: Element, property: string): string {
  try {
    return nativeRead(element, 4, { property, pseudo: null }) as string;
  } catch {
    // A DOM without layout knows only the inline style.
    return (element as Element & { style?: { getPropertyValue(name: string): string } }).style?.getPropertyValue(property) ?? "";
  }
}

export function isBlock(element: Element): boolean {
  const display = computed(element, "display");
  return display === "" ? blockTags.has(element.localName) : !/^(inline|contents|none|ruby)/.test(display);
}

function following(node: Node): Node | null {
  for (let current: Node | null = node; current !== null; current = current.parentNode) {
    if (current.nextSibling !== null) return current.nextSibling;
  }
  return null;
}

/** The element of the first text the range covers, or of its start. */
function startElement(document: Document, range: Range): Element {
  const { startContainer, startOffset } = range;
  const own = startContainer instanceof Element ? startContainer : startContainer.parentElement;
  const fallback = own ?? document.body ?? document.documentElement!;
  if (range.collapsed || startContainer instanceof Text && startOffset < startContainer.length) return fallback;
  let node: Node | null = startContainer instanceof Text ? following(startContainer) :
    childrenOf(startContainer)[startOffset] ?? following(startContainer);
  while (node !== null && range.intersectsNode(node)) {
    if (node instanceof Text && /[^\t\n\f\r ]/.test(node.data) && node.parentElement) return node.parentElement;
    node = childrenOf(node)[0] ?? following(node);
  }
  return fallback;
}

/** The document selection as copy and cut see it, if the document has one. */
export function documentClip(document: Document): DocumentClip | null {
  const selection = documentSelection(document);
  if (selection.rangeCount === 0) return null;
  const range = selection.getRangeAt(0).cloneRange();
  const host = editingHostFor(range.startContainer);
  return {
    target: startElement(document, range), range,
    host: host !== null && host === editingHostFor(range.endContainer) ? host : null,
  };
}

const escapeText = (text: string): string => text.replace(/&/g, "&amp;").replace(/ /g, "&nbsp;").replace(/</g, "&lt;").replace(/>/g, "&gt;");
const escapeAttribute = (text: string): string => escapeText(text).replace(/"/g, "&quot;");

function styleText(element: Element): string {
  return copiedProperties.map(property => {
    const value = computed(element, property);
    return value === "" ? "" : `${property}: ${value};`;
  }).filter(Boolean).join(" ");
}

function openTag(element: Element, style: string): string {
  let markup = "<" + element.localName;
  let styled = style === "";
  for (const { name, value } of element.attributes) {
    if (name.startsWith("on")) continue;
    const merged = name === "style" && !styled ? `${value.replace(/;\s*$/, "")}${value.trim() ? "; " : ""}${style}` : value;
    styled ||= name === "style";
    markup += ` ${name}="${escapeAttribute(merged)}"`;
  }
  if (!styled) markup += ` style="${escapeAttribute(style)}"`;
  return markup + ">";
}

/** The selected markup, carrying the styles it had where it was. */
export function selectionMarkup(range: Range): string {
  function serialize(node: Node, top: boolean): string {
    if (!range.intersectsNode(node)) return "";
    if (node instanceof Text) {
      const data = node.data.slice(node === range.startContainer ? range.startOffset : 0,
        node === range.endContainer ? range.endOffset : node.length);
      if (data === "") return "";
      const parent = node.parentElement;
      return top && parent ? `<span style="${escapeAttribute(styleText(parent))}">${escapeText(data)}</span>` : escapeText(data);
    }
    if (!(node instanceof Element) || unserialized.has(node.localName) || computed(node, "display") === "none" ||
        computed(node, "user-select") === "none") return "";
    const children = childrenOf(node).map(child => serialize(child, false)).join("");
    if (voidElements.has(node.localName)) return openTag(node, top ? styleText(node) : "");
    // An element the range only touches adds nothing.
    if (children === "" && (node.contains(range.startContainer) || node.contains(range.endContainer))) return "";
    return openTag(node, top ? styleText(node) : "") + children + `</${node.localName}>`;
  }
  const common = range.commonAncestorContainer;
  if (common instanceof Text) return serialize(common, true);
  let markup = childrenOf(common).map(child => serialize(child, true)).join("");
  for (let element = common instanceof Element ? common : null; element !== null && formatting.has(element.localName);
       element = element.parentElement) {
    markup = openTag(element, styleText(element)) + markup + `</${element.localName}>`;
  }
  return markup;
}

export function blockOf(node: Node, host: Element): Element {
  let element = node instanceof Element ? node : node.parentElement!;
  while (element !== host && !isBlock(element)) element = element.parentElement!;
  return element;
}

function hasContent(node: Node): boolean {
  if (node instanceof Text) return node.length !== 0;
  if (!(node instanceof Element)) return false;
  return atoms.has(node.localName) || childrenOf(node).some(hasContent);
}

/** The character beside a caret within its block, skipping empty nodes. */
function neighbour(node: Node, offset: number, block: Element, forward: boolean): { node: Text; offset: number } | null {
  if (node instanceof Text && (forward ? offset < node.length : offset > 0)) return { node, offset: forward ? offset : offset - 1 };
  let current: Node = node;
  let next: Node | null = node instanceof Text ? null : childrenOf(node)[forward ? offset : offset - 1] ?? null;
  for (;;) {
    while (next === null) {
      if (current === block) return null;
      next = forward ? current.nextSibling : current.previousSibling;
      if (next === null) current = current.parentNode!;
    }
    if (next instanceof Text) {
      if (next.length !== 0) return { node: next, offset: forward ? 0 : next.length - 1 };
    } else if (next instanceof Element && (atoms.has(next.localName) || isBlock(next))) return null;
    current = next;
    next = childrenOf(current)[forward ? 0 : childrenOf(current).length - 1] ?? null;
  }
}

/** Spaces that the deletion brought together or to a line's edge stay visible. */
function keepSpaces(node: Node, offset: number, block: Element): void {
  const element = node instanceof Element ? node : node.parentElement!;
  if (/^(pre|break-spaces|preserve)/.test(computed(element, "white-space"))) return;
  const before = neighbour(node, offset, block, false);
  const after = neighbour(node, offset, block, true);
  const space = (at: typeof before) => at !== null && at.node.data[at.offset] === " ";
  const keep = (at: NonNullable<typeof before>) => at.node.replaceData(at.offset, 1, " ");
  if (space(before) && space(after)) keep(before!.node === after!.node ? before! : after!);
  else if (space(before) && after === null) keep(before!);
  else if (space(after) && before === null) keep(after!);
}

/**
 * Remove the selected content as a cut does in an editing host. An insertion
 * to follow settles the spaces at the gap itself.
 */
export function deleteSelection(range: Range, host: Element, settleSpaces = true): void {
  const { startContainer, startOffset } = range;
  const startBlock = blockOf(startContainer, host);
  const endBlock = blockOf(range.endContainer, host);
  const deletion = range.cloneRange();
  deletion.deleteContents();
  let node: Node = deletion.startContainer;
  let offset = deletion.startOffset;
  if (startContainer instanceof Text && host.contains(startContainer)) [node, offset] = [startContainer, startOffset];

  // The rest of the last block joins the first one.
  const joins = startBlock !== endBlock && host.contains(endBlock) && host.contains(startBlock) && !endBlock.contains(startBlock);
  if (joins) {
    let parent = endBlock.parentElement!;
    if (startBlock.contains(endBlock)) {
      while (endBlock.firstChild) parent.insertBefore(endBlock.firstChild, endBlock);
    } else {
      while (endBlock.firstChild) startBlock.append(endBlock.firstChild);
    }
    endBlock.remove();
    while (parent !== host && !parent.contains(startBlock) && !hasContent(parent)) {
      const above: Element = parent.parentElement!;
      parent.remove();
      parent = above;
    }
  }

  // Drop the text and inline formatting the deletion emptied.
  while (node !== host && !hasContent(node) && !(node instanceof Element && isBlock(node))) {
    const parent: Node = node.parentNode!;
    const index = nodeIndex(node);
    parent.removeChild(node);
    [node, offset] = [parent, index];
  }
  if (!(node instanceof Text)) {
    const previous = childrenOf(node)[offset - 1];
    if (previous instanceof Text) [node, offset] = [previous, previous.length];
  }

  // Text that a join brought together becomes one node.
  if (joins && node instanceof Text && node.nextSibling instanceof Text) {
    node.appendData(node.nextSibling.data);
    node.nextSibling.remove();
  }

  const block = blockOf(node, host);
  if (!hasContent(block)) {
    block.append(block.ownerDocument.createElement("br"));
    [node, offset] = [block, 0];
  } else if (settleSpaces) keepSpaces(node, offset, block);
  documentSelection(host.ownerDocument).collapse(node, offset);
}

/** The editing part of a cut, once the clipboard holds the selection. */
export function cutSelection(clip: DocumentClip, time: number): void {
  const init = { inputType: "deleteByCut", bubbles: true, composed: true };
  const before = new InputEvent("beforeinput", { ...init, cancelable: true, targetRanges: [new StaticRange(clip.range)] });
  if (!dispatchTrustedEvent(clip.target, before, time)) return;
  // A listener may have moved the selection or ended editing.
  const live = documentClip(clip.target.ownerDocument);
  if (live === null || live.host === null || live.range.collapsed) return;
  deleteSelection(live.range, live.host);
  dispatchTrustedEvent(live.host, new InputEvent("input", init), time);
}
