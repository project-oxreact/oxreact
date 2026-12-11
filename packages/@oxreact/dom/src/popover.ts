// SPDX-License-Identifier: MIT

// The Popover API: the `popover` attribute, `showPopover()`, `hidePopover()`
// and `togglePopover()`, `beforetoggle` and `toggle` events, popover
// invokers (`popovertarget`), light dismiss and the Escape key.
//
// The algorithms follow the HTML Standard's popover section and the pinned
// Chromium. What this module owns is the state of each popover and the stacks
// of showing `auto` and `hint` popovers. The engine owns the rest: a showing
// popover has the `:popover-open` state (one SET_STATE bit), which turns on
// its user agent styles and puts it in the top layer after the popovers shown
// before it.
//
// Known limits, documented in docs/support.md: no `::backdrop` for popovers
// (the default is transparent), no `anchor` positioning, no `command` and
// `commandfor` invokers, no `popover` on SVG elements.

import {
  Document, Element, flatTreeParent, focus, focusable, focusedElement, HTMLButtonElement, HTMLDialogElement, HTMLElement, HTMLInputElement, implementsNode, isModalDialog,
  Node, popoverHooks, queueDocumentTask, ShadowRoot, shadowIncludingContains, stateOn,
} from "./document.js";
import { dispatchTrustedEvent, DOMException, ToggleEvent } from "./events.js";
import { ElementState } from "./journal.js";
import { shared } from "./related-realms.js";

type PopoverType = "auto" | "manual" | "hint";

type PopoverState = {
  /** What the `popover` attribute was when the popover last changed type. */
  type: PopoverType | null;
  showing: boolean;
  /** Set while a show or hide runs, so a re-entrant one does not clean up early. */
  busy: boolean;
  /** The element that opened this popover, for nesting. */
  invoker: HTMLElement | null;
  previousFocus: HTMLElement | null;
  /** The queued `toggle` event, which a later change replaces. */
  toggle: { cancelled: boolean; oldState: "open" | "closed" } | null;
};

type DocumentPopovers = {
  auto: HTMLElement[];
  hint: HTMLElement[];
  /** Every showing popover, `manual` ones too, for removal. */
  all: Set<HTMLElement>;
  pointerdown: HTMLElement | null;
};

const states = shared("popover.states", () => new WeakMap<Element, PopoverState>());
const documents = shared("popover.documents", () => new WeakMap<Document, DocumentPopovers>());
const explicitTargets = shared("popover.explicitTargets", () => new WeakMap<Element, Element | null>());

function typeOfAttribute(element: Element): PopoverType | null {
  const value = element.getAttribute("popover");
  if (value === null) return null;
  const keyword = value.replace(/[A-Z]/g, letter => letter.toLowerCase());
  return keyword === "" || keyword === "auto" ? "auto" : keyword === "hint" ? "hint" : "manual";
}

function stateOf(element: HTMLElement): PopoverState {
  let state = states.get(element);
  if (state === undefined) {
    state = { type: typeOfAttribute(element), showing: false, busy: false, invoker: null, previousFocus: null, toggle: null };
    states.set(element, state);
  }
  return state;
}

function popoversOf(document: Document): DocumentPopovers {
  let popovers = documents.get(document);
  if (popovers === undefined) documents.set(document, popovers = { auto: [], hint: [], all: new Set(), pointerdown: null });
  return popovers;
}

function isHTMLElement(value: unknown): value is HTMLElement {
  return implementsNode(value, HTMLElement) && (value as Element).namespaceURI === "http://www.w3.org/1999/xhtml";
}

function fail(name: string, message: string): never {
  throw new DOMException(message, name);
}

/** Checks the element can be shown or hidden. Returns false, or throws when asked to. */
function valid(element: HTMLElement, expectedShowing: boolean, throwExceptions: boolean, expectedDocument: Document | null): boolean {
  const state = stateOf(element);
  if (state.type === null) {
    if (throwExceptions) fail("NotSupportedError", "Not supported on elements that do not have a valid value for the 'popover' attribute");
    return false;
  }
  if (state.showing !== expectedShowing) return false;
  if (!element.isConnected) {
    if (throwExceptions) fail("InvalidStateError", "Invalid on disconnected popover elements.");
    return false;
  }
  if (expectedDocument !== null && element.ownerDocument !== expectedDocument) {
    if (throwExceptions) fail("InvalidStateError", "Invalid when the document changes while showing or hiding a popover element.");
    return false;
  }
  if (isModalDialog(element)) {
    if (throwExceptions) fail("InvalidStateError", "The element is a modal dialog, which is already in the top layer.");
    return false;
  }
  return true;
}

/** The showing `auto` or `hint` popover that contains the node, nearest first. */
function nearestOpenPopover(node: Node | null): HTMLElement | null {
  for (let current = node; current !== null; current = flatTreeParent(current)) {
    if (!isHTMLElement(current)) continue;
    const state = states.get(current);
    if (state !== undefined && state.showing && (state.type === "auto" || state.type === "hint")) return current;
  }
  return null;
}

/**
 * The popover closest to the top of `list` that the new popover (or other
 * top layer element) is nested in: through the tree, through the element that
 * invoked it.
 */
function topmostAncestor(subject: HTMLElement | null, list: readonly HTMLElement[], invoker: HTMLElement | null, isPopover: boolean): HTMLElement | null {
  if (subject === null) return null;
  const positions = new Map<HTMLElement, number>();
  list.forEach((popover, index) => positions.set(popover, index));
  if (isPopover) positions.set(subject, list.length);
  let topmost: HTMLElement | null = null;
  const check = (candidate: Node | null): void => {
    const ancestor = nearestOpenPopover(candidate);
    if (ancestor === null || !positions.has(ancestor)) return;
    if (topmost === null || positions.get(ancestor)! > positions.get(topmost)!) topmost = ancestor;
  };
  check(flatTreeParent(subject));
  check(invoker);
  return topmost;
}

function remove<T>(list: T[], item: T): void {
  const index = list.indexOf(item);
  if (index !== -1) list.splice(index, 1);
}

function hideStackUntil(endpoint: HTMLElement | Document, list: HTMLElement[], focusPrevious: boolean, fireEvents: boolean, cascade = true): void {
  let previous: HTMLElement | null = null;
  for (;;) {
    let last: HTMLElement | null = null;
    let found = !isHTMLElement(endpoint);
    for (const popover of list) {
      if (popover === endpoint) found = true;
      else if (found) last = popover;
    }
    if (last === null) return;
    // A handler that keeps a popover from hiding must not keep us here.
    if (last === previous) {
      forget(last);
      return;
    }
    previous = last;
    hide(last, focusPrevious, fireEvents, false, null, null, cascade);
    const repeat = !isHTMLElement(endpoint) ? list.length > 0 : list.includes(endpoint) && list[list.length - 1] !== endpoint;
    if (!repeat) return;
  }
}

/** Hides what is above the endpoint: the hints, then the auto popovers, as needed. */
function hideAllUntil(endpoint: HTMLElement | Document, focusPrevious: boolean, fireEvents: boolean): void {
  const document = isHTMLElement(endpoint) ? endpoint.ownerDocument : endpoint as Document;
  if (isHTMLElement(endpoint) && !stateOf(endpoint).showing) return;
  const popovers = popoversOf(document);
  const everything = !isHTMLElement(endpoint);
  if (popovers.hint.length > 0 && (everything || popovers.hint.includes(endpoint as HTMLElement) || stateOf(endpoint as HTMLElement).type === "auto")) {
    // Hints sit above every auto popover, so they close before one does.
    hideStackUntil(everything || popovers.hint.includes(endpoint as HTMLElement) ? endpoint : document, popovers.hint, focusPrevious, fireEvents);
    if (!everything && popovers.hint.includes(endpoint as HTMLElement)) return;
  }
  if (popovers.auto.length > 0 && (everything || popovers.auto.includes(endpoint as HTMLElement))) {
    hideStackUntil(endpoint, popovers.auto, focusPrevious, fireEvents);
  }
}

function forget(element: HTMLElement): void {
  const popovers = popoversOf(element.ownerDocument);
  remove(popovers.auto, element);
  remove(popovers.hint, element);
  popovers.all.delete(element);
}

function queueToggle(element: HTMLElement, oldState: "open" | "closed", newState: "open" | "closed", source: HTMLElement | null): void {
  const state = stateOf(element);
  if (state.toggle !== null) {
    // An earlier event that has not fired yet is replaced; the new one starts where it did.
    oldState = state.toggle.oldState;
    state.toggle.cancelled = true;
  }
  const task = { cancelled: false, oldState };
  state.toggle = task;
  queueDocumentTask(element.ownerDocument, () => {
    if (task.cancelled) return;
    state.toggle = null;
    dispatchTrustedEvent(element, new ToggleEvent("toggle", { oldState, newState, source }));
  });
}

/** The first `autofocus` descendant (or the popover itself) that can take focus. */
function autofocusControl(popover: HTMLElement): HTMLElement | null {
  const candidates: HTMLElement[] = [];
  const visit = (node: Node): void => {
    for (let child = node.firstChild; child !== null; child = child.nextSibling) {
      if (isHTMLElement(child)) {
        if (child.hasAttribute("autofocus")) candidates.push(child);
        visit(child);
      }
    }
  };
  if (popover.hasAttribute("autofocus")) candidates.push(popover);
  visit(popover);
  return candidates.find(candidate => focusable(candidate)) ?? null;
}

function show(element: HTMLElement, throwExceptions: boolean, invoker: HTMLElement | null, source: HTMLElement | null): void {
  if (!valid(element, false, throwExceptions, null)) return;
  const document = element.ownerDocument;
  const state = stateOf(element);
  const nested = state.busy;
  if (!nested) state.busy = true;
  const cleanup = (): void => { if (!nested) state.busy = false; };
  const originalType = state.type!;
  const popovers = popoversOf(document);
  try {
    if (!dispatchTrustedEvent(element, new ToggleEvent("beforetoggle", { cancelable: true, oldState: "closed", newState: "open", source }))) return;
    if (!valid(element, false, throwExceptions, document)) return;
    let restoreFocus = false;
    if (originalType === "auto") {
      const ancestor = topmostAncestor(element, popovers.auto, invoker, true) ?? document;
      hideAllUntil(ancestor, false, true);
      restoreFocus = popovers.auto.length === 0 && popovers.hint.length === 0;
    } else if (originalType === "hint") {
      const ancestor = topmostAncestor(element, popovers.hint, invoker, true);
      hideStackUntil(ancestor ?? document, popovers.hint, false, true);
    }
    // Handlers may have changed the popover; the same checks as at the start.
    if (state.type !== originalType) {
      if (throwExceptions) fail("InvalidStateError", "The value of the popover attribute was changed while hiding the popover.");
      return;
    }
    if (!valid(element, false, throwExceptions, document)) return;
    const previouslyFocused = focusedElement(document, false) as HTMLElement | null;
    state.previousFocus = null;
    state.invoker = invoker;
    state.showing = true;
    popovers.all.add(element);
    if (originalType === "auto") popovers.auto.push(element);
    else if (originalType === "hint") popovers.hint.push(element);
    stateOn(element, ElementState.PopoverOpen, true);
    const control = autofocusControl(element);
    if (control !== null) focus(document, control, false);
    if (restoreFocus && state.type === "auto") state.previousFocus = previouslyFocused;
    queueToggle(element, "closed", "open", source);
  } finally {
    cleanup();
  }
}

function hide(
  element: HTMLElement, focusPrevious: boolean, fireEvents: boolean, throwExceptions: boolean,
  expectedDocument: Document | null, source: HTMLElement | null, cascade = true,
): void {
  if (!valid(element, true, throwExceptions, expectedDocument)) return;
  const document = element.ownerDocument;
  const state = stateOf(element);
  const nested = state.busy;
  if (!nested) state.busy = true;
  const cleanup = (): void => { if (!nested) state.busy = false; };
  const popovers = popoversOf(document);
  try {
    // Hiding an auto popover closes what was opened above it, hints included, unless told otherwise.
    if (cascade && (state.type === "auto" || state.type === "hint")) hideAllUntil(element, focusPrevious, fireEvents);
    if (!valid(element, true, throwExceptions, document)) return;
    const wasTopAuto = popovers.auto[popovers.auto.length - 1] === element;
    const wasTopHint = popovers.hint[popovers.hint.length - 1] === element;
    state.invoker = null;
    if (fireEvents) {
      dispatchTrustedEvent(element, new ToggleEvent("beforetoggle", { oldState: "open", newState: "closed", source }));
      if (wasTopAuto && popovers.auto[popovers.auto.length - 1] !== element) hideAllUntil(element, focusPrevious, false);
      if (wasTopHint && popovers.hint[popovers.hint.length - 1] !== element) hideAllUntil(element, focusPrevious, false);
      if (!valid(element, true, throwExceptions, document)) return;
    }
    stateOn(element, ElementState.PopoverOpen, false);
    const previous = state.previousFocus;
    if (previous !== null) {
      state.previousFocus = null;
      const active = focusedElement(document, false);
      if (focusPrevious && active !== null && shadowIncludingContains(element, active)) focus(document, previous, true);
    }
    state.showing = false;
    forget(element);
    if (fireEvents) queueToggle(element, "open", "closed", source);
  } finally {
    cleanup();
  }
}

// Hooks from document.ts ----------------------------------------------------

popoverHooks.attributeChanged = (element: HTMLElement, name: string): void => {
  if (name === "popovertarget") {
    // Setting or removing the attribute undoes an element given to popoverTargetElement.
    explicitTargets.delete(element);
    return;
  }
  const state = stateOf(element);
  const next = typeOfAttribute(element);
  if (next === state.type) return;
  // The popover is hidden as what it was; only then does it become what it is.
  if (state.showing) hide(element, true, true, false, null, null);
  if (state.showing) {
    // A handler refused or the element was disconnected: leave no stale entry.
    state.showing = false;
    stateOn(element, ElementState.PopoverOpen, false);
    forget(element);
  }
  // A `beforetoggle` handler may have changed the attribute again; what it says now wins.
  state.type = typeOfAttribute(element);
};

popoverHooks.removed = (document: Document, node: Node): void => {
  const popovers = documents.get(document);
  if (popovers === undefined || popovers.all.size === 0) return;
  for (const popover of [...popovers.all]) {
    if (!shadowIncludingContains(node, popover)) continue;
    // A removed popover hides without events or focus changes, as in browsers.
    const state = stateOf(popover);
    if (state.showing) {
      // What is stacked above it was opened from it, so it goes too, as hiding does.
      const above = stackedAbove(popover);
      state.showing = false;
      state.invoker = null;
      state.previousFocus = null;
      stateOn(popover, ElementState.PopoverOpen, false);
      forget(popover);
      if (state.toggle !== null) state.toggle.cancelled = true;
      state.toggle = null;
      for (const nested of above) {
        if (!stateOf(nested).showing || shadowIncludingContains(node, nested)) continue;
        hide(nested, false, false, false, null, null);
      }
    }
  }
};

/** The showing popovers above this one: hints above autos, and later ones above earlier. */
function stackedAbove(popover: HTMLElement): HTMLElement[] {
  const popovers = popoversOf(popover.ownerDocument);
  const type = stateOf(popover).type;
  const index = (type === "auto" ? popovers.auto : popovers.hint).indexOf(popover);
  if (index === -1) return [];
  if (type === "auto") return [...popovers.auto.slice(index + 1), ...popovers.hint];
  return popovers.hint.slice(index + 1);
}

popoverHooks.dialogOpening = (dialog: HTMLDialogElement, modal: boolean): void => {
  if (modal && states.get(dialog)?.showing) fail("InvalidStateError", "The dialog is showing as a popover and cannot be opened as a modal.");
  // The popovers the dialog sits inside stay; the rest close, manual ones aside.
  // Each stack has its own endpoint: hints above the hint it is in, autos above its auto ancestor.
  const popovers = documents.get(dialog.ownerDocument);
  if (popovers === undefined || popovers.auto.length + popovers.hint.length === 0) return;
  const document = dialog.ownerDocument;
  const hint = topmostAncestor(dialog, popovers.hint, null, false);
  hideStackUntil(hint ?? document, popovers.hint, false, true);
  // An auto popover can hold the hint the dialog is in, so that chain counts too.
  const autos = [topmostAncestor(dialog, popovers.auto, null, false),
    hint === null ? null : topmostAncestor(hint, popovers.auto, stateOf(hint).invoker, false)];
  const auto = autos.reduce((top, next) =>
    next !== null && (top === null || popovers.auto.indexOf(next) > popovers.auto.indexOf(top)) ? next : top, null);
  // The hints that stay belong to the dialog's own chain, so closing an auto popover does not close them.
  hideStackUntil(auto ?? document, popovers.auto, false, true, false);
};

popoverHooks.closeRequest = (document: Document): void => {
  const popovers = documents.get(document);
  if (popovers === undefined) return;
  const top = popovers.hint[popovers.hint.length - 1] ?? popovers.auto[popovers.auto.length - 1];
  if (top !== undefined) hide(top, true, true, false, null, null);
};

/** The popover that a click on the node counts as inside: its own, or the one it invokes. */
function clickedPopover(document: Document, target: Node): HTMLElement | null {
  const popovers = popoversOf(document);
  const inside = nearestOpenPopover(target);
  let invoked: HTMLElement | null = null;
  for (let node: Node | null = target; node !== null && invoked === null; node = flatTreeParent(node)) {
    if (!isHTMLElement(node)) continue;
    const popover = invokerTarget(node);
    if (popover !== null) {
      const state = stateOf(popover);
      if (state.showing && (state.type === "auto" || state.type === "hint")) invoked = popover;
    }
  }
  const order = [...popovers.auto, ...popovers.hint];
  const candidates = [inside, invoked].filter((candidate): candidate is HTMLElement => candidate !== null);
  candidates.sort((a, b) => order.indexOf(b) - order.indexOf(a));
  return candidates[0] ?? null;
}

popoverHooks.pointer = (document: Document, type: "pointerdown" | "pointerup", target: Node): void => {
  const popovers = documents.get(document);
  if (popovers === undefined || popovers.auto.length + popovers.hint.length === 0) {
    if (popovers !== undefined) popovers.pointerdown = null;
    return;
  }
  const clicked = clickedPopover(document, target);
  if (type === "pointerdown") {
    popovers.pointerdown = clicked;
    return;
  }
  const sameTarget = clicked === popovers.pointerdown;
  popovers.pointerdown = null;
  if (sameTarget) hideAllUntil(clicked ?? document, false, true);
};

// Invokers ------------------------------------------------------------------

function invokerTypes(element: HTMLElement): boolean {
  if (implementsNode(element, HTMLButtonElement)) return true;
  return implementsNode(element, HTMLInputElement) && ["button", "image", "reset", "submit"].includes(element.type);
}

/** The element `popovertarget` or `popoverTargetElement` names, if it is a popover. */
function invokerTarget(element: HTMLElement): HTMLElement | null {
  if (!invokerTypes(element)) return null;
  const target = targetElement(element);
  return isHTMLElement(target) && stateOf(target).type !== null ? target : null;
}

function targetElement(element: HTMLElement): Element | null {
  if (explicitTargets.has(element)) {
    const explicit = explicitTargets.get(element)!;
    if (explicit === null || !element.isConnected && !explicit.isConnected) return explicit;
    // An explicit target counts only when this element's tree can see it.
    const root = element.getRootNode();
    return explicit.getRootNode() === root || shadowIncludingContains(root, explicit) ? explicit : null;
  }
  const id = element.getAttribute("popovertarget");
  if (id === null || id === "") return null;
  const root = element.getRootNode() as Document | ShadowRoot;
  return typeof (root as Document).getElementById === "function" ? (root as Document).getElementById(id) : null;
}

function targetAction(element: HTMLElement): "toggle" | "show" | "hide" {
  const value = (element.getAttribute("popovertargetaction") ?? "").replace(/[A-Z]/g, letter => letter.toLowerCase());
  return value === "show" || value === "hide" ? value : "toggle";
}

function activatesForm(element: HTMLElement): boolean {
  const { form, type } = element as HTMLButtonElement | HTMLInputElement;
  return form !== null && (type === "submit" || type === "reset" || type === "image");
}

/** Revalidate a native expand/collapse request before dispatching its click. */
export function canSetPopoverExpanded(element: Element, expand: boolean): boolean | undefined {
  if (!isHTMLElement(element)) return undefined;
  const target = invokerTarget(element);
  if (!target || shadowIncludingContains(target, element)) return undefined;
  if (activatesForm(element)) return false;
  const action = targetAction(element);
  return stateOf(target).showing !== expand && action !== (expand ? "hide" : "show");
}

popoverHooks.invoker = (element: HTMLElement): ((canceled: boolean) => void) | undefined => {
  if (!invokerTypes(element) || activatesForm(element)) return undefined;
  const target = invokerTarget(element);
  if (target === null) return undefined;
  return canceled => {
    if (canceled) return;
    const state = stateOf(target);
    const action = targetAction(element);
    if (state.showing && (action === "hide" || action === "toggle")) hide(target, true, true, false, null, element);
    else if (!state.showing && (action === "show" || action === "toggle")) show(target, false, element, element);
  };
};

// The interfaces ------------------------------------------------------------

function define(target: object, name: string, descriptor: PropertyDescriptor): void {
  Object.defineProperty(target, name, { configurable: true, enumerable: true, ...descriptor });
}

function method(target: object, name: string, value: Function): void {
  Object.defineProperty(target, name, { configurable: true, enumerable: true, writable: true, value });
}

function sourceOption(options: unknown): HTMLElement | null {
  if (options === null || options === undefined || typeof options === "boolean") return null;
  if (typeof options !== "object" && typeof options !== "function") {
    throw new TypeError("Failed to execute 'showPopover' on 'HTMLElement': The provided value is not of type 'ShowPopoverOptions'.");
  }
  const source = (options as { source?: unknown }).source;
  if (source === undefined) return null;
  if (!isHTMLElement(source)) {
    throw new TypeError("Failed to execute 'showPopover' on 'HTMLElement': Failed to read the 'source' property from 'ShowPopoverOptions': Failed to convert value to 'HTMLElement'.");
  }
  return source;
}

define(HTMLElement.prototype, "popover", {
  get(this: HTMLElement): string | null {
    const type = typeOfAttribute(this);
    return type;
  },
  set(this: HTMLElement, value: unknown) {
    if (value === null || value === undefined) this.removeAttribute("popover");
    else this.setAttribute("popover", String(value));
  },
});

method(HTMLElement.prototype, "showPopover", function showPopover(this: HTMLElement, options?: unknown): void {
  const source = sourceOption(options);
  show(this, true, source, source);
});

method(HTMLElement.prototype, "hidePopover", function hidePopover(this: HTMLElement): void {
  hide(this, true, true, true, null, null);
});

method(HTMLElement.prototype, "togglePopover", function togglePopover(this: HTMLElement, options?: unknown): boolean {
  let force: boolean | undefined;
  let source: HTMLElement | null = null;
  if (typeof options === "boolean") force = options;
  else if (options !== undefined && options !== null) {
    if (typeof options !== "object" && typeof options !== "function") {
      throw new TypeError("Failed to execute 'togglePopover' on 'HTMLElement': The provided value is not of type 'TogglePopoverOptions'.");
    }
    const forced = (options as { force?: unknown }).force;
    if (forced !== undefined) force = Boolean(forced);
    source = sourceOption(options);
  }
  const state = stateOf(this);
  if (state.showing && force !== true) hide(this, true, true, true, null, source);
  else if (!state.showing && force !== false) show(this, true, source, source);
  else valid(this, state.showing, true, null);
  return stateOf(this).showing;
});

for (const type of [HTMLButtonElement, HTMLInputElement]) {
  define(type.prototype, "popoverTargetElement", {
    get(this: HTMLElement): Element | null {
      return targetElement(this);
    },
    set(this: HTMLElement, value: unknown) {
      if (value !== null && !implementsNode(value, Element)) {
        throw new TypeError("Failed to set the 'popoverTargetElement' property on 'HTMLElement': The provided value is not of type 'Element'.");
      }
      // The attribute changes first, which forgets the old element; then the new one is remembered.
      if (value === null) this.removeAttribute("popovertarget");
      else this.setAttribute("popovertarget", "");
      explicitTargets.set(this, value as Element | null);
    },
  });
  define(type.prototype, "popoverTargetAction", {
    get(this: HTMLElement): string {
      return targetAction(this);
    },
    set(this: HTMLElement, value: unknown) {
      this.setAttribute("popovertargetaction", String(value));
    },
  });
}
