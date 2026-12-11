// SPDX-License-Identifier: MIT
import { noteUserActivation } from "./activation.js";
import {
  connectedInputTarget, focusedElement, detailsForSummary, accessibilityDisabled, Document, documentJournal, Element, HTMLElement, HTMLInputElement,
  nativeRead, replaceAccessibleText, setAccessibleSelection, setAccessibleValue, stepAccessibleValue,
} from "./document.js";
import { dispatchTrustedEvent, runNativeTask, KeyboardEvent, MouseEvent, PointerEvent } from "./events.js";
import { canSetPopoverExpanded } from "./popover.js";
import { scrollAccessibility } from "./scroll.js";
import { isEditingHost } from "./editing/host.js";
import { replaceHostText } from "./editing/paste.js";

const pointerEvents = { bubbles: true, cancelable: true, composed: true };
const arrowCodes = { ArrowLeft: 37, ArrowUp: 38, ArrowRight: 39, ArrowDown: 40 };

function arrowKey(target: Element, key: keyof typeof arrowCodes, time: number): void {
  const document = target.ownerDocument;
  const init = { ...pointerEvents, key, code: key, keyCode: arrowCodes[key], view: document.defaultView };
  dispatchTrustedEvent(target, new KeyboardEvent("keydown", init), time);
  if (target.isConnected && target.ownerDocument === document) dispatchTrustedEvent(target, new KeyboardEvent("keyup", init), time);
}

function targetCenter(target: Element, clip: boolean): { clientX: number; clientY: number } {
  const document = target.ownerDocument;
  if (!documentJournal(document)?.hasSink) return { clientX: 0, clientY: 0 };
  const box = nativeRead(target, 1) as { x: number; y: number; width: number; height: number };
  const view = document.defaultView as { innerWidth?: number; innerHeight?: number } | null;
  const center = (start: number, size: number, viewport?: number) => {
    if (!clip || viewport === undefined) return Math.floor(start + size / 2);
    return Math.floor((Math.min(viewport, Math.max(0, start)) + Math.min(viewport, Math.max(0, start + size))) / 2);
  };
  return { clientX: center(box.x, box.width, view?.innerWidth), clientY: center(box.y, box.height, view?.innerHeight) };
}

export type MenuAction = (op: "accessibility", action: string, target: Element) => boolean;

/** Native accessibility actions target a specific live node without moving the mouse. */
export function performAccessibility(document: Document, checkpoint: (() => void) | undefined, id: number, action: string, time: number, data?: unknown, menu?: MenuAction): boolean | void {
  const run = () => applyAction(document, id, action, time, data, menu);
  return checkpoint ? runNativeTask(checkpoint, run) : run();
}

function applyAction(document: Document, id: number, action: string, time: number, data?: unknown, menu?: MenuAction): boolean | void {
  const target = connectedInputTarget(document, id);
  if ((action.startsWith("scroll") || action === "setScrollOffset") && (target instanceof Element || target instanceof Document)) {
    scrollAccessibility(target, action, data);
    return;
  }
  if (!(target instanceof Element) || accessibilityDisabled(target)) return;
  if (menu?.("accessibility", action, target)) return action === "focus" && focusedElement(document, false) === target;
  if (action === "showContextMenu") {
    dispatchTrustedEvent(target, new PointerEvent("contextmenu", {
      ...pointerEvents, ...targetCenter(target, true), view: document.defaultView,
      pointerId: 1, pointerType: "mouse", button: -1,
    }), time);
    return;
  }
  if (action === "expand" || action === "collapse") {
    if (target.localName === "select") return;
    const expand = action === "expand";
    const popover = canSetPopoverExpanded(target, expand);
    if (popover === false) return;
    if (popover === undefined) {
      const details = detailsForSummary(target);
      const state = details ? String(details.hasAttribute("open")) : target.getAttribute("aria-expanded");
      if ((state !== "true" && state !== "false") || (state === "true") === expand) return;
    }
    if (target.getAttribute("role") === "treeitem") {
      arrowKey(target, action === "expand" ? "ArrowRight" : "ArrowLeft", time);
      return;
    }
    action = "click";
  }
  if (action === "increment" || action === "decrement") {
    if (target.getAttribute("aria-readonly") === "true") return;
    if (target instanceof HTMLInputElement && (target.type === "range" || target.type === "number")) {
      if (!target.readOnly) {
        noteUserActivation(document);
        stepAccessibleValue(target, action === "increment" ? 1 : -1, time);
      }
    } else if (["slider", "spinbutton"].includes(target.getAttribute("role") ?? "")) {
      noteUserActivation(document);
      const vertical = target.getAttribute("aria-orientation") === "vertical";
      const rtl = documentJournal(document)?.hasSink
        ? nativeRead(target, 4, { property: "direction", pseudo: null }) === "rtl"
        : target.getAttribute("dir") === "rtl";
      const increase = action === "increment";
      const key = vertical ? (increase ? "ArrowUp" : "ArrowDown") : increase !== rtl ? "ArrowRight" : "ArrowLeft";
      arrowKey(target, key, time);
    }
    return;
  }
  if (action === "setValue" && (typeof data === "string" || typeof data === "number")) {
    setAccessibleValue(target, data, time);
    return;
  }
  if (action === "setTextSelection") return setAccessibleSelection(target, data, time);
  if (action === "replaceSelectedText" && typeof data === "string") {
    if (target instanceof HTMLElement && isEditingHost(target) && target.getAttribute("aria-readonly") !== "true") {
      HTMLElement.prototype.focus.call(target);
      if (target.isConnected && target.ownerDocument === document && !accessibilityDisabled(target)) replaceHostText(target, data, time);
    } else replaceAccessibleText(target, data, time);
    return;
  }
  if (action === "blur") {
    if (target instanceof HTMLElement) HTMLElement.prototype.blur.call(target);
    return;
  }
  if (action === "focus") {
    if (target instanceof HTMLElement) HTMLElement.prototype.focus.call(target);
    noteUserActivation(document);
    return target.isConnected && focusedElement(document, false) === target;
  }
  if (action !== "click") return;
  const live = () => target.isConnected && target.ownerDocument === document;
  noteUserActivation(document);
  if (target instanceof HTMLElement) HTMLElement.prototype.focus.call(target);
  if (!live() || accessibilityDisabled(target)) return;

  const init = {
    ...pointerEvents, view: document.defaultView,
    ...targetCenter(target, false),
    pointerId: 1, pointerType: "mouse", isPrimary: true, button: 0,
  };
  const mouseEvents = dispatchTrustedEvent(target, new PointerEvent("pointerdown", { ...init, buttons: 1 }), time);
  if (mouseEvents && live()) dispatchTrustedEvent(target, new MouseEvent("mousedown", { ...init, buttons: 1 }), time);
  if (live()) dispatchTrustedEvent(target, new PointerEvent("pointerup", init), time);
  if (mouseEvents && live()) dispatchTrustedEvent(target, new MouseEvent("mouseup", init), time);
  if (live() && !accessibilityDisabled(target)) {
    dispatchTrustedEvent(target, new PointerEvent("click", { ...init, buttons: 1, detail: 1 }), time);
  }
}
