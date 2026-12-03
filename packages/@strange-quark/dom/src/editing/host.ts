// SPDX-License-Identifier: MIT

import type { Element } from "../document.js";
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
