// SPDX-License-Identifier: MIT

import type { Element, Node } from "../document.js";
import { DOMException } from "../events.js";

type EditingState = "true" | "false" | "plaintext-only" | "inherit";
const inputModes = new Set(["none", "text", "tel", "url", "email", "numeric", "decimal", "search"]);

function asciiLower(value: string): string {
  return value.replace(/[A-Z]/g, char => char.toLowerCase());
}

export function editingState(element: Element): EditingState {
  const value = asciiLower(element.getAttribute("contenteditable") ?? "inherit");
  if (value === "") return "true";
  return value === "true" || value === "false" || value === "plaintext-only" ? value : "inherit";
}

export function setEditingState(element: Element, value: string): void {
  const state = asciiLower(String(value));
  if (state === "inherit") element.removeAttribute("contenteditable");
  else if (state === "true" || state === "false" || state === "plaintext-only") {
    element.setAttribute("contenteditable", state);
  } else throw new DOMException("Invalid contentEditable state", "SyntaxError");
}

export function isEditable(element: Element | null): boolean {
  while (element?.namespaceURI === "http://www.w3.org/1999/xhtml") {
    const state = editingState(element);
    if (state !== "inherit") return state !== "false";
    element = element.parentElement;
  }
  return false;
}

export function inputMode(element: Element): string {
  const value = asciiLower(element.getAttribute("inputmode") ?? "");
  return inputModes.has(value) ? value : "";
}

export function isEditingHost(element: Element): boolean {
  const state = editingState(element);
  return (state === "true" || state === "plaintext-only") && !isEditable(element.parentElement);
}

/** Nested editable declarations belong to the outer host until a false or foreign boundary. */
export function editingHostFor(node: Node): Element | null {
  let element = node.nodeType === 1 ? node as Element : node.parentElement;
  let host = null;
  while (element?.namespaceURI === "http://www.w3.org/1999/xhtml") {
    const state = editingState(element);
    if (state === "false") break;
    if (state !== "inherit") host = element;
    element = element.parentElement;
  }
  return host;
}

type CaretStyle = (element: Element, property: "display" | "visibility" | "white-space") => string;
const atomicElements = new Set(["br", "img", "input", "textarea", "button", "select", "iframe", "hr", "canvas", "video", "object", "embed"]);

/** First insertion boundary on focus, before any pointer or keyboard movement. */
export function firstEditingPoint(host: Element, read: CaretStyle): [Node, number] {
  function first(parent: Element): [Node, number] | null {
    let index = 0;
    for (const child of parent.childNodes) {
      if (child.nodeType === 3 && child.nodeValue && read(parent, "visibility") === "visible") {
        const mode = read(parent, "white-space");
        const leading = /^(?:pre$|pre-wrap|break-spaces|preserve(?: |$))/.test(mode) ? 0 :
          (mode === "pre-line" ? /^[ \t\f]*/ : /^[ \t\r\n\f]*/).exec(child.nodeValue)![0].length;
        if (leading < child.nodeValue.length) return [child, leading];
      }
      if (child.nodeType === 1) {
        const element = child as Element;
        if (!element.hasAttribute("hidden") && !element.hasAttribute("inert") && read(element, "display") !== "none") {
          if (editingState(element) === "false" || element.namespaceURI !== host.namespaceURI || atomicElements.has(element.localName)) {
            if (read(element, "visibility") === "visible") return [parent, index];
          } else {
            const point = first(element);
            if (point) return point;
          }
        }
      }
      index++;
    }
    return null;
  }
  return first(host) ?? [host, 0];
}
