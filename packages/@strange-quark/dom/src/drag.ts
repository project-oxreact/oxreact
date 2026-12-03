// SPDX-License-Identifier: MIT

// HTML drag and drop, following Chromium: in-page drags arm on a non-cancelled
// mousedown on a draggable source and start once the pointer moves 4 CSS
// pixels; external file drags enter through the same dragenter / dragover /
// dragleave / drop path with no source element (so no dragstart, drag or
// dragend). Escape cancels. The drag image is recorded for the painter.

import { dragTransfer } from "./clipboard.js";
import type { DataTransfer, DropEffect, EffectAllowed } from "./clipboard.js";
import type { Document, Element } from "./document.js";
import { dispatchTrustedEvent, MouseEvent } from "./events.js";
import type { MouseInit } from "./events.js";
import type { DOMFile } from "./file-list.js";

type DragEventInit = MouseInit & { dataTransfer?: DataTransfer | null };

export class DragEvent extends MouseEvent {
  readonly dataTransfer: DataTransfer | null;
  constructor(type: string, init: DragEventInit = {}) {
    super(type, init);
    this.dataTransfer = init.dataTransfer ?? null;
  }
}

/** Chromium's drag threshold (kDragThresholdX/Y), in CSS pixels. */
export const DRAG_THRESHOLD = 4;

type Armed = { source: Element; x: number; y: number; pointerId: number };
type Operation = {
  /** Null for drops originating outside the page. */
  source: Element | null;
  transfer: DataTransfer;
  under: Element | null;
  effect: DropEffect;
};

export type DragHost = {
  postTask(callback: () => void): void;
  /** The drag image changed (null when the drag ends). */
  dragImage?(element: Element | null, x: number, y: number, pointerX?: number, pointerY?: number): void;
  /** The pointer moved while an in-page drag image is active. */
  dragImageMove?(pointerX: number, pointerY: number): void;
};

function attribute(element: Element, name: string): string | null {
  return element.getAttribute(name);
}

/** The element a drag starting at `target` carries, if any. */
export function dragSource(target: Element | null): Element | null {
  for (let node: Element | null = target; node !== null; node = node.parentElement) {
    const draggable = attribute(node, "draggable");
    if (draggable !== null) {
      const value = draggable.toLowerCase();
      if (value === "true") return node;
      if (value === "false") return null;
    }
    const name = node.localName;
    if (name === "img" && node.namespaceURI === "http://www.w3.org/1999/xhtml") return node;
    if (name === "a" && node.hasAttribute("href")) return node;
    // Form controls keep pointer gestures for their own editing.
    if (name === "input" || name === "textarea" || name === "select" || name === "button") return null;
  }
  return null;
}

function defaultEffect(allowed: EffectAllowed): DropEffect {
  switch (allowed) {
    case "none": return "none";
    case "link": case "linkMove": return "link";
    case "move": return "move";
    default: return "copy";
  }
}

function allows(allowed: EffectAllowed, effect: DropEffect): boolean {
  if (effect === "none") return false;
  switch (allowed) {
    case "all": case "uninitialized": return true;
    case "copyLink": return effect === "copy" || effect === "link";
    case "copyMove": return effect === "copy" || effect === "move";
    case "linkMove": return effect === "link" || effect === "move";
    default: return allowed === effect;
  }
}

function defaultHotspot(source: Element, armedX: number, armedY: number): [number, number] {
  const getRect = (source as unknown as {
    getBoundingClientRect?: () => { left: number; top: number; width: number; height: number };
  }).getBoundingClientRect;
  if (typeof getRect !== "function") return [0, 0];
  const rect = getRect.call(source);
  if (!rect || (rect.width === 0 && rect.height === 0)) return [0, 0];
  return [armedX - rect.left, armedY - rect.top];
}

function editable(element: Element | null): boolean {
  if (element === null) return false;
  const name = element.localName;
  if (name === "textarea") return !element.hasAttribute("disabled") && !element.hasAttribute("readonly");
  if (name !== "input") return false;
  const type = (attribute(element, "type") ?? "text").toLowerCase();
  return ["text", "search", "url", "tel", "email", "password", ""].includes(type) &&
    !element.hasAttribute("disabled") && !element.hasAttribute("readonly");
}

export class DragController {
  #armed: Armed | null = null;
  #operation: Operation | null = null;
  // A drag cancelled before its button was released (Escape) still owns
  // that release: the page sees neither mouseup nor click for it.
  #swallowRelease = false;
  readonly #document: Document;
  readonly #host: DragHost;

  constructor(document: Document, host: DragHost) {
    this.#document = document;
    this.#host = host;
  }

  /** True while an in-page drag owns the primary mouse pointer. */
  get dragging(): boolean {
    return this.#operation !== null && this.#operation.source !== null;
  }

  /** True while an external drag (such as OS files) is hovering the page. */
  get externalDragging(): boolean {
    return this.#operation !== null && this.#operation.source === null;
  }

  /** After a non-cancelled primary mousedown on `target`. */
  arm(target: Element | null, x: number, y: number, pointerId: number): void {
    const source = dragSource(target);
    this.#armed = source === null ? null : { source, x, y, pointerId };
  }

  disarm(): void {
    this.#armed = null;
  }

  #event(type: string, target: Element, init: MouseInit, cancelable: boolean, time?: number): boolean {
    const operation = this.#operation!;
    const event = new DragEvent(type, {
      ...init,
      bubbles: true,
      cancelable,
      composed: true,
      button: 0,
      dataTransfer: operation.transfer,
    });
    return dispatchTrustedEvent(target, event, time);
  }

  /**
   * A pointer move with the primary button down. Returns true when the drag
   * consumed it, so no pointer or mouse events go to the page.
   */
  move(hit: Element | null, init: MouseInit & { clientX: number; clientY: number }, pointerId: number, cancelPointer: () => void, time?: number): boolean {
    if (this.#operation === null) {
      const armed = this.#armed;
      if (armed === null || armed.pointerId !== pointerId) return false;
      if (Math.abs(init.clientX - armed.x) < DRAG_THRESHOLD && Math.abs(init.clientY - armed.y) < DRAG_THRESHOLD) return false;
      this.#armed = null;
      if (!armed.source.isConnected) return false;
      const transfer = dragTransfer.create(callback => this.#host.postTask(callback));
      dragTransfer.state(transfer).effectAllowed = "uninitialized";
      const source = armed.source;
      if (source.localName === "a") {
        const href = (source as unknown as { href: string }).href;
        transfer.setData("text/uri-list", href);
        transfer.setData("text/plain", href);
      } else if (source.localName === "img") {
        const src = (source as unknown as { src: string }).src;
        transfer.setData("text/uri-list", src);
      }
      this.#operation = { source, transfer, under: null, effect: "none" };
      dragTransfer.mode(transfer, "readwrite");
      const started = this.#event("dragstart", source, init, true, time);
      dragTransfer.mode(transfer, "protected");
      if (!started) {
        this.#operation = null;
        return false;
      }
      cancelPointer();
      const image = dragTransfer.state(transfer).image;
      const [hotspotX, hotspotY] = image !== null
        ? [image.x, image.y]
        : defaultHotspot(source, armed.x, armed.y);
      this.#host.dragImage?.(
        (image?.element as Element | undefined) ?? source,
        hotspotX,
        hotspotY,
        init.screenX ?? init.clientX,
        init.screenY ?? init.clientY,
      );
    } else {
      this.#host.dragImageMove?.(init.screenX ?? init.clientX, init.screenY ?? init.clientY);
    }
    this.#step(hit, init, time);
    return true;
  }

  #step(hit: Element | null, init: MouseInit, time?: number): void {
    const operation = this.#operation!;
    if (operation.source !== null && !this.#event("drag", operation.source, init, true, time)) {
      this.cancel(init, true, time);
      return;
    }
    this.#stepTarget(hit, init, time);
  }

  #enterTarget(hit: Element | null, init: MouseInit, time?: number): void {
    const operation = this.#operation!;
    const state = dragTransfer.state(operation.transfer);
    const hadView = this.#document.defaultView !== null;
    if (hit !== operation.under) {
      const previous = operation.under;
      operation.under = hit;
      if (hit !== null) {
        state.dropEffect = defaultEffect(state.effectAllowed);
        this.#event("dragenter", hit, init, true, time);
        if (hadView && this.#document.defaultView === null) {
          this.#operation = null;
          return;
        }
      }
      if (previous?.isConnected) {
        this.#event("dragleave", previous, init, false, time);
        if (hadView && this.#document.defaultView === null) {
          this.#operation = null;
        }
      }
    }
  }

  #overTarget(init: MouseInit, time?: number): void {
    const operation = this.#operation;
    if (operation === null) return;
    const hadView = this.#document.defaultView !== null;
    const state = dragTransfer.state(operation.transfer);
    if (operation.under === null) {
      operation.effect = "none";
      return;
    }
    state.dropEffect = defaultEffect(state.effectAllowed);
    const accepted = !this.#event("dragover", operation.under, init, true, time);
    if (hadView && this.#document.defaultView === null) {
      this.#operation = null;
      return;
    }
    if (accepted) {
      operation.effect = allows(state.effectAllowed, state.dropEffect) ? state.dropEffect : "none";
    } else {
      // An editable text field accepts text drops by default.
      operation.effect = editable(operation.under) && operation.transfer.types.includes("text/plain")
        ? defaultEffect(state.effectAllowed)
        : "none";
    }
  }

  #stepTarget(hit: Element | null, init: MouseInit, time?: number): void {
    this.#enterTarget(hit, init, time);
    this.#overTarget(init, time);
  }

  #ensureExternalOperation(mimes: readonly string[], init: MouseInit, time?: number): void {
    if (this.#operation !== null && this.#operation.source !== null) {
      this.cancel(init, false, time);
    }
    if (this.#operation === null) {
      const transfer = dragTransfer.create(callback => this.#host.postTask(callback));
      dragTransfer.state(transfer).effectAllowed = "all";
      dragTransfer.setPendingFiles(transfer, mimes);
      dragTransfer.mode(transfer, "protected");
      this.#operation = { source: null, transfer, under: null, effect: "none" };
    } else if (mimes.length !== 0 && this.#operation.transfer.items.length === 0) {
      dragTransfer.setPendingFiles(this.#operation.transfer, mimes);
    }
  }

  /**
   * Enter phase of a cross-document external drag: fires `dragenter` on `hit`
   * without running `dragover` yet so the host can deliver `dragleave` to the
   * previous document first (HTML DnD order: enter new -> leave old -> over new).
   */
  externalEnter(hit: Element | null, mimes: readonly string[], init: MouseInit, time?: number): boolean {
    this.#ensureExternalOperation(mimes, init, time);
    this.#enterTarget(hit, init, time);
    return false;
  }

  /** Over phase following `externalEnter` after the previous document has left. */
  externalOver(hit: Element | null, mimes: readonly string[], init: MouseInit, time?: number): boolean {
    this.#ensureExternalOperation(mimes, init, time);
    if (this.#operation !== null && hit !== this.#operation.under) {
      this.#stepTarget(hit, init, time);
    } else {
      this.#overTarget(init, time);
    }
    return this.#operation !== null && this.#operation.effect !== "none";
  }

  /**
   * Files from another application entered or moved over the window.
   * Returns true when the current target accepts the drop.
   */
  externalHover(hit: Element | null, mimes: readonly string[], init: MouseInit, time?: number): boolean {
    this.#ensureExternalOperation(mimes, init, time);
    this.#stepTarget(hit, init, time);
    return this.#operation !== null && this.#operation.effect !== "none";
  }

  /**
   * Files from another application were dropped on the window.
   * Fires `drop` only if `dragover` was accepted (preventDefault), matching Chromium.
   */
  externalDrop(hit: Element | null, files: readonly DOMFile[], init: MouseInit, time?: number): boolean {
    if (this.#operation !== null && this.#operation.source !== null) {
      this.cancel(init, false, time);
    }
    if (this.#operation === null) {
      if (hit === null) return false;
      this.externalHover(hit, files.map(file => file.type), init, time);
    } else if (hit !== this.#operation.under) {
      this.#stepTarget(hit, init, time);
    }
    const operation = this.#operation;
    if (operation === null) return false;
    const state = dragTransfer.state(operation.transfer);
    let handled = false;
    if (operation.effect !== "none" && operation.under?.isConnected) {
      state.dropEffect = operation.effect;
      dragTransfer.setFiles(operation.transfer, files);
      dragTransfer.mode(operation.transfer, "readonly");
      handled = !this.#event("drop", operation.under, init, true, time);
      dragTransfer.mode(operation.transfer, "protected");
    } else if (operation.under?.isConnected) {
      this.#event("dragleave", operation.under, init, false, time);
    }
    this.#operation = null;
    return handled;
  }

  /** An external drag left the window or was cancelled before dropping. */
  externalLeave(init: MouseInit = {}, time?: number): boolean {
    const operation = this.#operation;
    if (operation === null || operation.source !== null) return false;
    if (operation.under?.isConnected) this.#event("dragleave", operation.under, init, false, time);
    this.#operation = null;
    return true;
  }

  /** The primary button was released. Returns true when a drag consumed it. */
  release(init: MouseInit, time?: number): boolean {
    this.#armed = null;
    const operation = this.#operation;
    if (operation === null || operation.source === null) return false;
    const state = dragTransfer.state(operation.transfer);
    let effect: DropEffect = "none";
    if (operation.effect !== "none" && operation.under?.isConnected) {
      state.dropEffect = operation.effect;
      dragTransfer.mode(operation.transfer, "readonly");
      const handled = !this.#event("drop", operation.under, init, true, time);
      dragTransfer.mode(operation.transfer, "protected");
      if (handled) effect = state.dropEffect;
      else if (editable(operation.under)) effect = operation.effect;
    } else if (operation.under?.isConnected) {
      this.#event("dragleave", operation.under, init, false, time);
    }
    this.#finish(effect, init, time);
    return true;
  }

  /** The release that ends a cancelled drag's gesture, if it is still pending. */
  takeRelease(): boolean {
    const swallow = this.#swallowRelease;
    this.#swallowRelease = false;
    return swallow;
  }

  /** Escape, a window blur or a cancelled pointer ends the drag without a drop. */
  cancel(init: MouseInit = {}, buttonHeld = true, time?: number): boolean {
    this.#armed = null;
    const operation = this.#operation;
    if (operation === null) return false;
    if (operation.source === null) {
      return this.externalLeave(init, time);
    }
    this.#swallowRelease = buttonHeld;
    if (operation.under?.isConnected) this.#event("dragleave", operation.under, init, false, time);
    this.#finish("none", init, time);
    return true;
  }

  #finish(effect: DropEffect, init: MouseInit, time?: number): void {
    const operation = this.#operation!;
    dragTransfer.state(operation.transfer).dropEffect = effect;
    if (operation.source?.isConnected) this.#event("dragend", operation.source, init, false, time);
    else this.#event("dragend", this.#document as unknown as Element, init, false, time);
    this.#operation = null;
    this.#host.dragImage?.(null, 0, 0, 0, 0);
  }
}
