// SPDX-License-Identifier: MIT

import type { DataTransfer } from "./clipboard.js";
import type { StaticRange } from "./range.js";
import { shared, sharedSymbol } from "./related-realms.js";

import { ListenerFlags } from "./journal.js";

const legacyCodes: Record<string, number> = {
  IndexSizeError: 1, HierarchyRequestError: 3, WrongDocumentError: 4, NoModificationAllowedError: 7,
  InvalidCharacterError: 5, NotFoundError: 8, NotSupportedError: 9, InUseAttributeError: 10,
  InvalidStateError: 11, SyntaxError: 12, InvalidModificationError: 13, NamespaceError: 14, InvalidAccessError: 15,
  TypeMismatchError: 17, SecurityError: 18, NetworkError: 19, AbortError: 20, URLMismatchError: 21, QuotaExceededError: 22,
  TimeoutError: 23, InvalidNodeTypeError: 24, DataCloneError: 25,
};

export class DOMException extends Error {
  constructor(message = "", name = "Error") {
    super(String(message));
    this.name = String(name);
  }

  get code(): number {
    return Object.hasOwn(legacyCodes, this.name) ? legacyCodes[this.name] : 0;
  }
}

export const eventParent: unique symbol = sharedSymbol("events.eventParent") as typeof eventParent;
export const eventActivation: unique symbol = sharedSymbol("events.eventActivation") as typeof eventActivation;
export const defaultPassive: unique symbol = sharedSymbol("events.defaultPassive") as typeof defaultPassive;
const dispatch: unique symbol = sharedSymbol("events.dispatch") as typeof dispatch;

type EventInit = { bubbles?: boolean; cancelable?: boolean; composed?: boolean };
/** One entry of an event's path, as DOM's dispatch algorithm builds it. */
type PathStruct = {
  item: EventTarget;
  inShadowTree: boolean;
  shadowAdjustedTarget: EventTarget | null;
  relatedTarget: EventTarget | null;
  rootOfClosedTree: boolean;
  slotInClosedTree: boolean;
};
type EventState = {
  type: string;
  bubbles: boolean;
  cancelable: boolean;
  composed: boolean;
  target: EventTarget | null;
  /** The relatedTarget of a FocusEvent or MouseEvent, retargeted during dispatch. */
  relatedTarget: EventTarget | null;
  currentTarget: EventTarget | null;
  phase: number;
  path: PathStruct[];
  dispatching: boolean;
  initialized: boolean;
  trusted: boolean;
  stopped: boolean;
  immediate: boolean;
  canceled: boolean;
  passive: boolean;
  time: number;
};
const events = shared("events.events", () => new WeakMap<Event, EventState>());

export class Event {
  static readonly NONE = 0;
  static readonly CAPTURING_PHASE = 1;
  static readonly AT_TARGET = 2;
  static readonly BUBBLING_PHASE = 3;

  constructor(type: string, init?: EventInit | null) {
    if (arguments.length === 0) {
      throw new TypeError("Event requires a type");
    }
    const clock = globalThis as { performance?: { now(): number } };
    events.set(this, {
      type: String(type), bubbles: Boolean(init?.bubbles), cancelable: Boolean(init?.cancelable),
      composed: Boolean(init?.composed), target: null, relatedTarget: null, currentTarget: null, phase: Event.NONE,
      path: [], dispatching: false, initialized: true, trusted: false, stopped: false, immediate: false, canceled: false, passive: false, time: clock.performance?.now() ?? 0,
    });
  }

  get NONE(): number { return Event.NONE; }
  get CAPTURING_PHASE(): number { return Event.CAPTURING_PHASE; }
  get AT_TARGET(): number { return Event.AT_TARGET; }
  get BUBBLING_PHASE(): number { return Event.BUBBLING_PHASE; }
  get timeStamp(): number { return events.get(this)!.time; }
  get type(): string { return events.get(this)!.type; }
  get bubbles(): boolean { return events.get(this)!.bubbles; }
  get cancelable(): boolean { return events.get(this)!.cancelable; }
  get composed(): boolean { return events.get(this)!.composed; }
  get eventPhase(): number { return events.get(this)!.phase; }
  get isTrusted(): boolean { return events.get(this)!.trusted; }
  get target(): EventTarget | null { return events.get(this)!.target; }
  get srcElement(): EventTarget | null { return this.target; }
  get currentTarget(): EventTarget | null { return events.get(this)!.currentTarget; }
  get defaultPrevented(): boolean { return events.get(this)!.canceled; }
  get cancelBubble(): boolean { return events.get(this)!.stopped; }
  set cancelBubble(value: boolean) { if (value) this.stopPropagation(); }
  get returnValue(): boolean { return !this.defaultPrevented; }
  set returnValue(value: boolean) { if (!value) this.preventDefault(); }

  composedPath(): EventTarget[] {
    const { path, currentTarget } = events.get(this)!;
    if (path.length === 0 || currentTarget === null) return [];
    // DOM's composedPath(): leave out the targets in closed shadow trees
    // that the current target cannot see.
    const composed: EventTarget[] = [currentTarget];
    let currentIndex = 0;
    let targetLevel = 0;
    for (let index = path.length - 1; index >= 0; index--) {
      if (path[index].rootOfClosedTree) targetLevel++;
      if (path[index].item === currentTarget) {
        currentIndex = index;
        break;
      }
      if (path[index].slotInClosedTree) targetLevel--;
    }
    let level = targetLevel;
    let maxLevel = targetLevel;
    for (let index = currentIndex - 1; index >= 0; index--) {
      if (path[index].rootOfClosedTree) level++;
      if (level <= maxLevel) composed.unshift(path[index].item);
      if (path[index].slotInClosedTree) {
        level--;
        if (level < maxLevel) maxLevel = level;
      }
    }
    level = maxLevel = targetLevel;
    for (let index = currentIndex + 1; index < path.length; index++) {
      if (path[index].slotInClosedTree) level++;
      if (level <= maxLevel) composed.push(path[index].item);
      if (path[index].rootOfClosedTree) {
        level--;
        if (level < maxLevel) maxLevel = level;
      }
    }
    return composed;
  }

  preventDefault(): void {
    const state = events.get(this)!;
    if (state.cancelable && !state.passive) {
      state.canceled = true;
    }
  }

  stopPropagation(): void {
    events.get(this)!.stopped = true;
  }

  stopImmediatePropagation(): void {
    const state = events.get(this)!;
    state.stopped = true;
    state.immediate = true;
  }

  initEvent(type: string, bubbles = false, cancelable = false): void {
    const state = events.get(this)!;
    if (state.dispatching) return;
    state.type = String(type);
    state.initialized = true;
    state.trusted = false;
    state.bubbles = Boolean(bubbles);
    state.cancelable = Boolean(cancelable);
    state.target = null;
    state.stopped = false;
    state.immediate = false;
    state.canceled = false;
  }
}

export class CustomEvent extends Event {
  readonly detail: unknown;

  constructor(type: string, init?: EventInit & { detail?: unknown }) {
    if (arguments.length === 0) throw new TypeError("CustomEvent requires a type");
    super(type, init);
    this.detail = init?.detail ?? null;
  }
}

type Callback = ((event: Event) => void) | { handleEvent(event: Event): void };
type Signal = {
  readonly aborted: boolean;
  addEventListener(type: "abort", callback: () => void, options: { once: boolean }): void;
  removeEventListener(type: "abort", callback: () => void): void;
};
type ListenerOptions = boolean | { capture?: boolean; once?: boolean; passive?: boolean; signal?: Signal | null };
type Listener = {
  callback: Callback;
  capture: boolean;
  passive: boolean;
  once: boolean;
  signal: Signal | null;
  abort?: () => void;
  removed: boolean;
};
// Most DOM nodes never receive a listener. This marks their EventTarget
// identity until the first registration needs a private map.
const emptyListeners = shared("events.emptyListeners", () => new Map<string, Listener[]>());
const listeners = shared("events.listeners", () => new WeakMap<EventTarget, Map<string, Listener[]>>());

export const messageListenersChanged: unique symbol = sharedSymbol("events.messageListenersChanged") as typeof messageListenersChanged;
export const listenerFlagsChanged: unique symbol = sharedSymbol("events.listenerFlagsChanged") as typeof listenerFlagsChanged;
const listenerReports = shared("events.listenerReports", () => new WeakMap<EventTarget, (flags: number) => void>());
const listenerFlags = shared("events.listenerFlags", () => new WeakMap<EventTarget, number>());

export function observeListenerFlags(target: EventTarget, report: (flags: number) => void): void {
  listenerReports.set(target, report);
  const flags = listenerFlags.get(target);
  if (flags !== undefined) report(flags);
}

function updateListenerFlags(target: EventTarget, type: string): void {
  if ((type === "message" || type === "messageerror") && target[messageListenersChanged]) {
    const groups = listeners.get(target)!;
    target[messageListenersChanged](Boolean(groups.get("message")?.length || groups.get("messageerror")?.length));
  }
  if (type !== "wheel" && type !== "touchmove") return;
  const groups = listeners.get(target)!;
  const blocking = (type: string) => groups.get(type)?.some(listener => !listener.passive) ?? false;
  const flags = (blocking("wheel") ? ListenerFlags.NonPassiveWheel : 0) |
    (blocking("touchmove") ? ListenerFlags.NonPassiveTouchmove : 0);
  if (flags === (listenerFlags.get(target) ?? 0)) return;
  if (flags === 0) listenerFlags.delete(target);
  else listenerFlags.set(target, flags);
  target[listenerFlagsChanged](flags);
}

function remove(target: EventTarget, type: string, list: Listener[], listener: Listener): void {
  if (listener.removed) return;
  listener.removed = true;
  list.splice(list.indexOf(listener), 1);
  if (listener.abort !== undefined) {
    listener.signal!.removeEventListener("abort", listener.abort);
  }
  updateListenerFlags(target, type);
}

// The runtime calls a listener itself and reports a throw from where it
// happened (a catch here runs after that frame is gone); without a runtime,
// the catch in dispatch reports it from here. Dispatch is hot, so the lookup
// is cached against the identity of the window's `__oxreact`: a frame that
// navigates gets a new one, with its own `callListener`, in the same realm.
type ListenerCall = (fn: Function, receiver: unknown, event: Event) => void;
let cachedHost: unknown;
let cachedCall: ListenerCall | undefined;
function hostListenerCall(): ListenerCall | undefined {
  const host = (globalThis as { __oxreact?: { callListener?: ListenerCall } }).__oxreact;
  if (host !== cachedHost) {
    cachedHost = host;
    cachedCall = host?.callListener;
  }
  return cachedCall;
}

function report(error: unknown): void {
  const host = globalThis as { reportError?: (error: unknown) => void; console?: { error(error: unknown): void } };
  if (host.reportError !== undefined) host.reportError(error);
  else host.console?.error(error);
}

// A browser invokes the listeners of an event it dispatches itself, such as
// one for user input, with no script on the stack, so HTML's "clean up after
// running script" performs a microtask checkpoint after each of them. A
// listener's own dispatches, and dispatches from microtasks, run with
// script on the stack and get none.
let nativeCheckpoint: (() => void) | null = null;
let listenerDepth = 0;

/** Runs a host task whose dispatches perform a microtask checkpoint after each listener. */
export function runNativeTask<T>(checkpoint: () => void, task: () => T): T {
  const previous = nativeCheckpoint;
  nativeCheckpoint = checkpoint;
  try {
    return task();
  } finally {
    nativeCheckpoint = previous;
  }
}

function cleanUpAfterListener(): void {
  const checkpoint = nativeCheckpoint;
  if (listenerDepth !== 0 || checkpoint === null) return;
  nativeCheckpoint = null;
  try {
    checkpoint();
  } finally {
    nativeCheckpoint = checkpoint;
  }
}

function invoke(path: readonly PathStruct[], index: number, event: Event, state: EventState, capture: boolean): void {
  const struct = path[index];
  for (let preceding = index; preceding >= 0; preceding--) {
    if (path[preceding].shadowAdjustedTarget !== null) {
      state.target = path[preceding].shadowAdjustedTarget;
      break;
    }
  }
  state.relatedTarget = struct.relatedTarget;
  if (state.stopped) return;
  const target = struct.item;
  state.currentTarget = target;
  const list = listeners.get(target)!.get(state.type);
  for (const listener of list?.slice() ?? []) {
    if (listener.removed || listener.capture !== capture || listener.signal?.aborted) continue;
    if (listener.once) remove(target, state.type, list!, listener);
    state.passive = listener.passive;
    const view = (globalThis as { window?: { event?: Event } }).window;
    const previous = view?.event;
    // window.event stays out of shadow trees.
    if (view !== undefined && !struct.inShadowTree) view.event = event;
    listenerDepth++;
    try {
      const callback = listener.callback;
      const call = hostListenerCall();
      if (typeof callback === "function") {
        if (call !== undefined) call(callback, target, event);
        else callback.call(target, event);
      } else {
        const method = callback.handleEvent;
        if (call !== undefined && typeof method === "function") call(method, callback, event);
        else callback.handleEvent(event);
      }
    } catch (error) {
      report(error);
    } finally {
      listenerDepth--;
      // The checkpoint belongs to the callback, so window.event is still set.
      cleanUpAfterListener();
      if (view !== undefined) view.event = previous;
      state.passive = false;
    }
    if (state.immediate) break;
  }
}

/**
 * What dispatch needs to know about shadow trees. oxreact-dom's document
 * module installs it; without it every target is in one light tree.
 */
export type ShadowTrees = {
  /** The root of a node's tree, or null for a target that is not a node. */
  root(target: EventTarget): EventTarget | null;
  /** The host of a shadow root, or null for any other node. */
  host(root: EventTarget): EventTarget | null;
  closed(root: EventTarget): boolean;
  /** Whether `ancestor` is a shadow-including inclusive ancestor of `node`. */
  includes(ancestor: EventTarget, node: EventTarget): boolean;
  /** Whether a slottable is assigned to a slot. */
  assigned(node: EventTarget): boolean;
};
let shadowTrees: ShadowTrees | undefined;

export function installShadowTrees(trees: ShadowTrees): void {
  shadowTrees = trees;
}

/** DOM's retargeting: the first of `target` and its hosts that `against` can see. */
export function retarget(target: EventTarget | null, against: EventTarget): EventTarget | null {
  const trees = shadowTrees;
  while (target !== null && trees !== undefined) {
    const root = trees.root(target);
    const host = root === null ? null : trees.host(root);
    if (host === null || trees.includes(root!, against)) return target;
    target = host;
  }
  return target;
}

function inShadowTree(target: EventTarget | null): boolean {
  const root = target === null ? null : shadowTrees?.root(target) ?? null;
  return root !== null && shadowTrees!.host(root) !== null;
}

function appendToPath(path: PathStruct[], item: EventTarget, shadowAdjustedTarget: EventTarget | null,
                      relatedTarget: EventTarget | null, slotInClosedTree: boolean, light: boolean): void {
  const trees = shadowTrees;
  path.push({
    item, shadowAdjustedTarget, relatedTarget, slotInClosedTree, inShadowTree: !light && inShadowTree(item),
    rootOfClosedTree: !light && trees !== undefined && trees.host(item) !== null && trees.closed(item),
  });
}

/** Share the listener storage with a Node's named-property wrapper. */
export function aliasEventTarget(target: EventTarget, wrapper: EventTarget): void {
  listeners.set(wrapper, listeners.get(target)!);
}

export class EventTarget {
  constructor() {
    listeners.set(this, emptyListeners);
  }

  declare [messageListenersChanged]?: (active: boolean) => void;
  [listenerFlagsChanged](flags: number): void { listenerReports.get(this)?.(flags); }

  /** DOM's "get the parent", given the first invocation target of the event's path. */
  [eventParent](_event: Event, _origin: EventTarget): EventTarget | null {
    return null;
  }

  [eventActivation](_event: MouseEvent): ((canceled: boolean) => void) | undefined {
    return undefined;
  }

  [defaultPassive](): boolean { return false; }

  addEventListener(type: string, callback: Callback | null, options?: ListenerOptions | null): void {
    if (arguments.length < 2) throw new TypeError("addEventListener requires a type and callback");
    type = String(type);
    const dictionary = typeof options === "object" ? options : null;
    const capture = typeof options === "boolean" ? options : Boolean(dictionary?.capture);
    const once = Boolean(dictionary?.once);
    const passive = dictionary?.passive === undefined
      ? (type === "wheel" || type === "touchstart" || type === "touchmove") && this[defaultPassive]()
      : Boolean(dictionary.passive);
    const signal = dictionary?.signal;
    if (signal !== undefined && (signal === null || typeof signal.aborted !== "boolean" || typeof signal.addEventListener !== "function")) {
      throw new TypeError("Expected an AbortSignal");
    }
    if (callback == null || signal?.aborted) return;
    if (typeof callback !== "function" && typeof callback !== "object") throw new TypeError("Invalid event listener");
    let groups = listeners.get(this)!;
    if (groups === emptyListeners) {
      groups = new Map();
      listeners.set(this, groups);
    }
    let list = groups.get(type);
    if (list === undefined) {
      list = [];
      groups.set(type, list);
    }
    if (list.some((entry) => entry.callback === callback && entry.capture === capture)) return;

    const listener: Listener = { callback, capture, passive, once, signal: signal ?? null, removed: false };
    list.push(listener);
    if (signal !== undefined) {
      const owned = list;
      listener.abort = () => remove(this, type, owned, listener);
      signal.addEventListener("abort", listener.abort, { once: true });
    }
    updateListenerFlags(this, type);
  }

  removeEventListener(type: string, callback: Callback | null, options?: ListenerOptions | null): void {
    if (arguments.length < 2) throw new TypeError("removeEventListener requires a type and callback");
    const capture = typeof options === "boolean" ? options : Boolean(options?.capture);
    type = String(type);
    const list = listeners.get(this)!.get(type);
    const listener = list?.find((entry) => entry.callback === callback && entry.capture === capture);
    if (listener !== undefined) remove(this, type, list!, listener);
  }

  dispatchEvent(event: Event): boolean {
    return this[dispatch](event, false);
  }

  [dispatch](event: Event, trusted: boolean): boolean {
    const state = events.get(event);
    if (state === undefined) throw new TypeError("Expected an Event");
    if (state.dispatching || !state.initialized) throw new DOMException("The event cannot be dispatched", "InvalidStateError");

    // DOM's dispatch algorithm, with shadow-boundary retargeting.
    state.dispatching = true;
    state.trusted = trusted;
    state.target = this;
    const trees = shadowTrees;
    const originalRelated = state.relatedTarget;
    let relatedTarget = retarget(originalRelated, this);
    let clearTargets = false;
    let activate: ((canceled: boolean) => void) | undefined;
    try {
      if (this === relatedTarget && this !== originalRelated && !(event instanceof ToggleEvent)) return !state.canceled;
      const path: PathStruct[] = [];
      // Until the path reaches a slot, a target outside shadow trees has only
      // ancestors in its own tree, which needs no retargeting.
      let light = !inShadowTree(this);
      appendToPath(path, this, this, relatedTarget, false, light);
      let target: EventTarget = this;
      let slottable: EventTarget | null = trees?.assigned(this) ? this : null;
      let slotInClosedTree = false;
      let parent = this[eventParent](event, this);
      while (parent !== null) {
        if (slottable !== null) {
          light = false;
          slottable = null;
          const root = trees!.root(parent);
          if (root !== null && trees!.host(root) !== null && trees!.closed(root)) slotInClosedTree = true;
        }
        if (trees?.assigned(parent)) slottable = parent;
        relatedTarget = retarget(originalRelated, parent);
        const targetRoot = light ? null : trees?.root(target) ?? null;
        if (targetRoot === null || trees!.root(parent) === null || trees!.includes(targetRoot, parent)) {
          appendToPath(path, parent, null, relatedTarget, slotInClosedTree, light);
        } else if (parent === relatedTarget && !(event instanceof ToggleEvent)) {
          // A related target ends the path; a toggle's source is only retargeted.
          parent = null;
        } else {
          target = parent;
          appendToPath(path, parent, target, relatedTarget, slotInClosedTree, light);
        }
        if (parent !== null) parent = parent[eventParent](event, this);
        slotInClosedTree = false;
      }
      state.path = path;
      const last = path.findLast(struct => struct.shadowAdjustedTarget !== null)!;
      clearTargets = inShadowTree(last.shadowAdjustedTarget) || inShadowTree(last.relatedTarget);
      if (state.type === "click" && event instanceof MouseEvent) {
        // The target, then retargeted targets, then (for bubbling clicks)
        // every ancestor, as the activation target search runs.
        for (const [index, struct] of path.entries()) {
          if (index !== 0 && struct.shadowAdjustedTarget === null && !state.bubbles) continue;
          activate = struct.item[eventActivation](event);
          if (activate !== undefined) break;
        }
      }
      for (let index = path.length - 1; index >= 0; index--) {
        state.phase = path[index].shadowAdjustedTarget !== null ? Event.AT_TARGET : Event.CAPTURING_PHASE;
        invoke(path, index, event, state, true);
      }
      for (let index = 0; index < path.length; index++) {
        if (path[index].shadowAdjustedTarget !== null) state.phase = Event.AT_TARGET;
        else if (!state.bubbles) continue;
        else state.phase = Event.BUBBLING_PHASE;
        invoke(path, index, event, state, false);
      }
    } finally {
      state.phase = Event.NONE;
      state.currentTarget = null;
      state.path = [];
      state.dispatching = false;
      state.stopped = false;
      state.immediate = false;
      if (clearTargets) state.target = null;
      if (event instanceof ToggleEvent) {
        // The source stays, retargeted out of every shadow tree as the legacy
        // behavior of the attribute has it, where a related target is cleared.
        let outer = originalRelated;
        while (outer !== null && inShadowTree(outer)) outer = shadowTrees!.host(shadowTrees!.root(outer)!) as EventTarget | null;
        state.relatedTarget = outer;
      } else if (clearTargets) state.relatedTarget = null;
    }
    activate?.(state.canceled);
    return !state.canceled;
  }
}

export function dispatchTrustedEvent(target: EventTarget, event: Event, time?: number): boolean {
  if (time !== undefined) events.get(event)!.time = time;
  return target[dispatch](event, true);
}

type WindowErrorHandler = (event: Event | string, source?: string, line?: number, column?: number, error?: unknown) => unknown;
const windowErrorHandlers = new WeakMap<Window, { callback: WindowErrorHandler; listener: (event: Event) => void }>();

const windowTargets = new WeakSet<object>();
export class Window extends EventTarget {
  static [Symbol.hasInstance](value: object): boolean {
    return (this === Window && windowTargets.has(value)) || Function.prototype[Symbol.hasInstance].call(this, value);
  }

  private constructor() {
    super();
    throw new TypeError("Illegal Window constructor");
  }

  get onerror(): WindowErrorHandler | null { return windowErrorHandlers.get(this)?.callback ?? null; }
  set onerror(callback: WindowErrorHandler | null) {
    const handler = windowErrorHandlers.get(this);
    if (typeof callback !== "function") {
      if (handler !== undefined) {
        this.removeEventListener("error", handler.listener);
        windowErrorHandlers.delete(this);
      }
      return;
    }
    if (handler !== undefined) {
      handler.callback = callback;
      return;
    }
    const listener = (event: Event) => {
      const handle = windowErrorHandlers.get(this)!.callback;
      if (event instanceof ErrorEvent) {
        if (handle.call(this, event.message, event.filename, event.lineno, event.colno, event.error) === true) {
          event.preventDefault();
        }
      } else if (handle.call(this, event) === false) {
        event.preventDefault();
      }
    };
    windowErrorHandlers.set(this, { callback, listener });
    this.addEventListener("error", listener);
  }

  override [defaultPassive](): boolean { return true; }
}

/** Give each installed document its own Window prototype and named properties object. */
export function installDocumentWindow(global: object, namedProperties: object) {
  const windowType = function Window() { throw new TypeError("Illegal Window constructor"); };
  Object.setPrototypeOf(windowType, EventTarget);
  windowType.prototype = Object.create(namedProperties, Object.getOwnPropertyDescriptors(Window.prototype));
  Object.defineProperty(windowType.prototype, "constructor", { value: windowType, writable: true, configurable: true });
  windowTargets.add(global);
  return { view: installWindowEventTarget(global, windowType.prototype), windowType };
}

const installedWindows = new WeakSet<object>();

/** Applies EventTarget behavior to the realm's existing global object. */
export function installWindowEventTarget(global: object, prototype: object = Window.prototype): EventTarget {
  const target = global as EventTarget;
  Object.setPrototypeOf(target, prototype);
  if (!installedWindows.has(target)) {
    installedWindows.add(target);
    listeners.set(target, emptyListeners);
    listenerFlags.delete(target);
    listenerReports.delete(target);
  }
  for (const key of ["addEventListener", "removeEventListener", "dispatchEvent"] as const) {
    Object.defineProperty(target, key, {
      value: EventTarget.prototype[key].bind(target), configurable: true, writable: true,
    });
  }
  return target;
}

type UIInit = EventInit & { view?: EventTarget | null; detail?: number };
type FocusInit = UIInit & { relatedTarget?: EventTarget | null };
export type MouseInit = FocusInit & ModifierInit & {
  button?: number; buttons?: number; clientX?: number; clientY?: number; screenX?: number; screenY?: number;
  movementX?: number; movementY?: number; ctrlKey?: boolean; altKey?: boolean; shiftKey?: boolean; metaKey?: boolean;
};

function windowView(view: unknown): EventTarget | null {
  if (view == null) return null;
  if (!(view instanceof Window)) throw new TypeError("The event view is not a Window");
  return view;
}

export class UIEvent extends Event {
  #view: EventTarget | null;
  #detail: number;

  // A defaulted dictionary keeps the constructor's length at 1, as WebIDL has it.
  constructor(type: string, init: UIInit | null = {}) {
    if (arguments.length === 0) throw new TypeError("UIEvent requires a type");
    super(type, init);
    this.#view = windowView(init?.view);
    this.#detail = Number(init?.detail ?? 0) | 0;
  }

  get view(): EventTarget | null { return this.#view; }
  get detail(): number { return this.#detail; }
  get which(): number { return 0; }

  initUIEvent(type: string, bubbles = false, cancelable = false, view: EventTarget | null = null, detail = 0): void {
    if (arguments.length === 0) throw new TypeError("initUIEvent requires a type");
    if (events.get(this)!.dispatching) return;
    this.initEvent(type, bubbles, cancelable);
    this.#view = windowView(view);
    this.#detail = Number(detail) | 0;
  }
}

export class FocusEvent extends UIEvent {
  constructor(type: string, init: FocusInit | null = {}) {
    if (arguments.length === 0) throw new TypeError("FocusEvent requires a type");
    super(type, init);
    events.get(this)!.relatedTarget = init?.relatedTarget ?? null;
  }

  get relatedTarget(): EventTarget | null { return events.get(this)!.relatedTarget; }
}

type MouseState = {
  button: number; buttons: number; clientX: number; clientY: number; screenX: number; screenY: number;
  movementX: number; movementY: number; ctrlKey: boolean; altKey: boolean; shiftKey: boolean; metaKey: boolean;
};
type RelativePosition = { target: EventTarget | null; offsetX: number; offsetY: number; layerX: number; layerY: number };
type Box = { left: number; top: number };
type LaidOut = EventTarget & {
  nodeType: number; parentElement: LaidOut | null; clientLeft?: number; clientTop?: number; getBoundingClientRect?(): Box;
};
type View = EventTarget & {
  scrollX?: number; scrollY?: number;
  getComputedStyle?(element: LaidOut): { getPropertyValue(name: string): string };
};

function laidOutElement(target: EventTarget | null): target is LaidOut {
  return (target as Partial<LaidOut> | null)?.nodeType === 1 &&
    typeof (target as LaidOut).getBoundingClientRect === "function";
}

// The nearest box that paints into its own layer, as Chromium's layerX/layerY
// measure from: positioned, transformed, translucent, filtered or clipping.
function enclosingLayer(element: LaidOut, view: View | null): LaidOut | null {
  const style = view?.getComputedStyle;
  if (style === undefined) return null;
  for (let node: LaidOut | null = element; node !== null; node = node.parentElement) {
    const computed = style.call(view, node);
    if (computed.getPropertyValue("position") !== "static" || computed.getPropertyValue("transform") !== "none" ||
        computed.getPropertyValue("filter") !== "none" || computed.getPropertyValue("overflow-x") !== "visible" ||
        Number(computed.getPropertyValue("opacity") || 1) < 1) return node;
  }
  return null;
}

export class MouseEvent extends UIEvent {
  #state: MouseState;
  #page: readonly [number, number] | undefined;
  #relative: RelativePosition | undefined;

  constructor(type: string, init: MouseInit | null = {}) {
    init ??= {};
    if (arguments.length === 0) throw new TypeError("MouseEvent requires a type");
    super(type, init);
    this.#state = {
      button: Number(init.button) << 16 >> 16, buttons: Number(init.buttons) & 0xffff,
      clientX: Number(init.clientX) || 0, clientY: Number(init.clientY) || 0,
      screenX: Number(init.screenX) || 0, screenY: Number(init.screenY) || 0,
      movementX: Number(init.movementX) || 0, movementY: Number(init.movementY) || 0,
      ctrlKey: Boolean(init.ctrlKey), altKey: Boolean(init.altKey), shiftKey: Boolean(init.shiftKey), metaKey: Boolean(init.metaKey),
    };
    events.get(this)!.relatedTarget = init.relatedTarget ?? null;
    noteModifiers(this, init);
  }

  get button(): number { return this.#state.button; }
  get buttons(): number { return this.#state.buttons; }
  get clientX(): number { return this.#state.clientX; }
  get clientY(): number { return this.#state.clientY; }
  get screenX(): number { return this.#state.screenX; }
  get screenY(): number { return this.#state.screenY; }
  get movementX(): number { return this.#state.movementX; }
  get movementY(): number { return this.#state.movementY; }
  get ctrlKey(): boolean { return this.#state.ctrlKey; }
  get altKey(): boolean { return this.#state.altKey; }
  get shiftKey(): boolean { return this.#state.shiftKey; }
  get metaKey(): boolean { return this.#state.metaKey; }
  get relatedTarget(): EventTarget | null { return events.get(this)!.relatedTarget; }
  get x(): number { return this.clientX; }
  get y(): number { return this.clientY; }
  override get which(): number { return this.button + 1; }

  /** Viewport coordinates plus the view's scroll offset, read once like Chromium's page location. */
  get pageX(): number { return this.#pageLocation()[0]; }
  get pageY(): number { return this.#pageLocation()[1]; }
  /** Coordinates relative to the target's padding edge. */
  get offsetX(): number { return this.#relativePosition().offsetX; }
  get offsetY(): number { return this.#relativePosition().offsetY; }
  get layerX(): number { return this.#relativePosition().layerX; }
  get layerY(): number { return this.#relativePosition().layerY; }

  getModifierState(key: string): boolean { return modifier(this, key); }

  #pageLocation(): readonly [number, number] {
    if (this.#page === undefined) {
      const view = this.view as View | null;
      const scrollX = Number(view?.scrollX ?? 0);
      const scrollY = Number(view?.scrollY ?? 0);
      this.#page = [this.clientX + (Number.isFinite(scrollX) ? scrollX : 0), this.clientY + (Number.isFinite(scrollY) ? scrollY : 0)];
    }
    return this.#page;
  }

  #relativePosition(): RelativePosition {
    const target = this.target;
    if (this.#relative?.target === target) return this.#relative;
    const [pageX, pageY] = this.#pageLocation();
    const position = { target, offsetX: pageX, offsetY: pageY, layerX: Math.trunc(pageX), layerY: Math.trunc(pageY) };
    if (laidOutElement(target)) {
      try {
        const box = target.getBoundingClientRect!();
        position.offsetX = this.clientX - box.left - (target.clientLeft ?? 0);
        position.offsetY = this.clientY - box.top - (target.clientTop ?? 0);
        const layer = enclosingLayer(target, this.view as View | null);
        if (layer !== null) {
          const origin = layer === target ? box : layer.getBoundingClientRect!();
          position.layerX = Math.trunc(this.clientX - origin.left);
          position.layerY = Math.trunc(this.clientY - origin.top);
        }
      } catch {
        // A target without layout keeps page coordinates, as Chromium does.
      }
    }
    return this.#relative = position;
  }

  initMouseEvent(type: string, bubbles = false, cancelable = false, view: EventTarget | null = null,
    detail = 0, screenX = 0, screenY = 0, clientX = 0, clientY = 0, ctrlKey = false,
    altKey = false, shiftKey = false, metaKey = false, button = 0, relatedTarget: EventTarget | null = null): void {
    if (arguments.length === 0) throw new TypeError("initMouseEvent requires a type");
    if (events.get(this)!.dispatching) return;
    this.initUIEvent(type, bubbles, cancelable, view, detail);
    Object.assign(this.#state, {
      screenX: Number(screenX) || 0, screenY: Number(screenY) || 0, clientX: Number(clientX) || 0, clientY: Number(clientY) || 0,
      ctrlKey: Boolean(ctrlKey), altKey: Boolean(altKey), shiftKey: Boolean(shiftKey), metaKey: Boolean(metaKey),
      button: Number(button) | 0,
    });
    events.get(this)!.relatedTarget = relatedTarget;
    this.#page = undefined;
    this.#relative = undefined;
  }
}

type PointerInit = MouseInit & {
  pointerId?: number; width?: number; height?: number; pressure?: number; tangentialPressure?: number;
  tiltX?: number; tiltY?: number; twist?: number; altitudeAngle?: number; azimuthAngle?: number;
  pointerType?: string; isPrimary?: boolean;
  coalescedEvents?: Iterable<PointerEvent>; predictedEvents?: Iterable<PointerEvent>;
};
const coalescedEvents = new WeakMap<PointerEvent, PointerEvent[]>();
const predictedEvents = new WeakMap<PointerEvent, PointerEvent[]>();

const HALF_PI = Math.PI / 2;

// Pointer Events 3's conversions between the tilt and spherical angle pairs.
function tiltToSpherical(tiltX: number, tiltY: number): [altitude: number, azimuth: number] {
  const radX = tiltX * Math.PI / 180;
  const radY = tiltY * Math.PI / 180;
  const edge = Math.abs(tiltX) === 90 || Math.abs(tiltY) === 90;
  let azimuth = 0;
  if (tiltX === 0) {
    if (tiltY > 0) azimuth = HALF_PI;
    else if (tiltY < 0) azimuth = 3 * HALF_PI;
  } else if (tiltY === 0) {
    if (tiltX < 0) azimuth = Math.PI;
  } else if (!edge) {
    azimuth = Math.atan2(Math.tan(radY), Math.tan(radX));
    if (azimuth < 0) azimuth += 2 * Math.PI;
  }
  let altitude: number;
  if (edge) altitude = 0;
  else if (tiltX === 0) altitude = HALF_PI - Math.abs(radY);
  else if (tiltY === 0) altitude = HALF_PI - Math.abs(radX);
  else altitude = Math.atan(1 / Math.hypot(Math.tan(radX), Math.tan(radY)));
  return [altitude, azimuth];
}

function sphericalToTilt(altitude: number, azimuth: number): [tiltX: number, tiltY: number] {
  let radX = 0;
  let radY = 0;
  if (altitude === 0) {
    if (azimuth === 0 || azimuth === 2 * Math.PI) radX = HALF_PI;
    else if (azimuth === HALF_PI) radY = HALF_PI;
    else if (azimuth === Math.PI) radX = -HALF_PI;
    else if (azimuth === 3 * HALF_PI) radY = -HALF_PI;
    else if (azimuth > 0 && azimuth < HALF_PI) [radX, radY] = [HALF_PI, HALF_PI];
    else if (azimuth > HALF_PI && azimuth < Math.PI) [radX, radY] = [-HALF_PI, HALF_PI];
    else if (azimuth > Math.PI && azimuth < 3 * HALF_PI) [radX, radY] = [-HALF_PI, -HALF_PI];
    else if (azimuth > 3 * HALF_PI && azimuth < 2 * Math.PI) [radX, radY] = [HALF_PI, -HALF_PI];
  } else {
    const tan = Math.tan(altitude);
    radX = Math.atan(Math.cos(azimuth) / tan);
    radY = Math.atan(Math.sin(azimuth) / tan);
  }
  // tiltX and tiltY are `long`s: whole degrees, and never -0.
  return [Math.round(radX * 180 / Math.PI) | 0, Math.round(radY * 180 / Math.PI) | 0];
}

function pointerEvents(list: Iterable<PointerEvent> | undefined, member: string): PointerEvent[] {
  if (list === undefined) return [];
  const events = [...list];
  for (const event of events) {
    if (!(event instanceof PointerEvent)) throw new TypeError(`PointerEventInit.${member} must hold PointerEvents`);
  }
  return events;
}

export class PointerEvent extends MouseEvent {
  readonly pointerId: number;
  readonly width: number;
  readonly height: number;
  readonly pressure: number;
  readonly tangentialPressure: number;
  readonly tiltX: number;
  readonly tiltY: number;
  readonly twist: number;
  readonly altitudeAngle: number;
  readonly azimuthAngle: number;
  readonly pointerType: string;
  readonly isPrimary: boolean;

  constructor(type: string, init: PointerInit | null = {}) {
    init ??= {};
    if (arguments.length === 0) throw new TypeError("PointerEvent requires a type");
    super(type, init);
    this.pointerId = Number(init.pointerId) | 0;
    this.width = Number(init.width ?? 1);
    this.height = Number(init.height ?? 1);
    this.pressure = Number(init.pressure ?? 0);
    this.tangentialPressure = Number(init.tangentialPressure ?? 0);
    this.twist = Number(init.twist) | 0;
    this.pointerType = String(init.pointerType ?? "");
    this.isPrimary = Boolean(init.isPrimary);
    const hasTilt = init.tiltX !== undefined || init.tiltY !== undefined;
    const hasAngle = init.altitudeAngle !== undefined || init.azimuthAngle !== undefined;
    let tiltX = Number(init.tiltX) | 0;
    let tiltY = Number(init.tiltY) | 0;
    let altitude = init.altitudeAngle === undefined ? HALF_PI : Number(init.altitudeAngle);
    let azimuth = init.azimuthAngle === undefined ? 0 : Number(init.azimuthAngle);
    // One pair given alone sets the other; both or neither keep their own values.
    if (hasTilt && !hasAngle) [altitude, azimuth] = tiltToSpherical(tiltX, tiltY);
    else if (hasAngle && !hasTilt) [tiltX, tiltY] = sphericalToTilt(altitude, azimuth);
    this.tiltX = tiltX;
    this.tiltY = tiltY;
    this.altitudeAngle = altitude;
    this.azimuthAngle = azimuth;
    const coalesced = pointerEvents(init.coalescedEvents, "coalescedEvents");
    if (coalesced.length !== 0) coalescedEvents.set(this, coalesced);
    const predicted = pointerEvents(init.predictedEvents, "predictedEvents");
    if (predicted.length !== 0) predictedEvents.set(this, predicted);
  }

  getCoalescedEvents(): PointerEvent[] { return coalescedEvents.get(this)?.slice() ?? []; }
  getPredictedEvents(): PointerEvent[] { return predictedEvents.get(this)?.slice() ?? []; }
}

export function setPointerSamples(event: PointerEvent, samples: PointerEvent[], times: readonly number[], target: EventTarget): void {
  for (const [index, sample] of samples.entries()) {
    const state = events.get(sample)!;
    state.trusted = true;
    state.time = times[index];
    state.target = target;
  }
  coalescedEvents.set(event, samples);
}

export class WheelEvent extends MouseEvent {
  static readonly DOM_DELTA_PIXEL = 0;
  static readonly DOM_DELTA_LINE = 1;
  static readonly DOM_DELTA_PAGE = 2;

  readonly deltaX: number;
  readonly deltaY: number;
  readonly deltaZ: number;
  readonly deltaMode: number;

  constructor(type: string, init: MouseInit & { deltaX?: number; deltaY?: number; deltaZ?: number; deltaMode?: number } | null = {}) {
    init ??= {};
    if (arguments.length === 0) throw new TypeError("WheelEvent requires a type");
    super(type, init);
    this.deltaX = Number(init.deltaX ?? 0);
    this.deltaY = Number(init.deltaY ?? 0);
    this.deltaZ = Number(init.deltaZ ?? 0);
    this.deltaMode = Number(init.deltaMode) >>> 0;
  }
}

function interfaceConstants(constructor: object, prefix: string): void {
  for (const key of Object.keys(constructor).filter(name => name.startsWith(prefix))) {
    Object.defineProperty((constructor as { prototype: object }).prototype, key, {
      value: (constructor as Record<string, number>)[key], enumerable: true,
    });
  }
}
interfaceConstants(WheelEvent, "DOM_DELTA_");

// EventModifierInit members beyond the four key flags, as Chromium accepts them.
const modifierNames = ["AltGraph", "CapsLock", "Fn", "FnLock", "Hyper", "NumLock", "ScrollLock", "Super", "Symbol", "SymbolLock"];
const lockedModifiers = new WeakMap<UIEvent, ReadonlySet<string>>();

export type ModifierInit = { [key: `modifier${string}`]: boolean | undefined };

function noteModifiers(event: UIEvent, init: ModifierInit): void {
  const active = modifierNames.filter(name => Boolean(init[`modifier${name}`]));
  if (active.length !== 0) lockedModifiers.set(event, new Set(active));
}

function modifier(event: MouseEvent | KeyboardEvent, key: string): boolean {
  switch (key) {
    case "Alt": return event.altKey;
    case "Control": return event.ctrlKey;
    case "Meta": return event.metaKey;
    case "Shift": return event.shiftKey;
    default: return lockedModifiers.get(event)?.has(key) ?? false;
  }
}

export type KeyboardInit = UIInit & ModifierInit & {
  key?: string; code?: string; location?: number; repeat?: boolean; isComposing?: boolean;
  ctrlKey?: boolean; altKey?: boolean; shiftKey?: boolean; metaKey?: boolean; keyCode?: number; charCode?: number;
};

export class KeyboardEvent extends UIEvent {
  static readonly DOM_KEY_LOCATION_STANDARD = 0;
  static readonly DOM_KEY_LOCATION_LEFT = 1;
  static readonly DOM_KEY_LOCATION_RIGHT = 2;
  static readonly DOM_KEY_LOCATION_NUMPAD = 3;

  readonly key: string;
  readonly code: string;
  readonly location: number;
  readonly repeat: boolean;
  readonly isComposing: boolean;
  readonly ctrlKey: boolean;
  readonly altKey: boolean;
  readonly shiftKey: boolean;
  readonly metaKey: boolean;
  readonly keyCode: number;
  readonly charCode: number;
  constructor(type: string, init: KeyboardInit | null = {}) {
    init ??= {};
    if (arguments.length === 0) throw new TypeError("KeyboardEvent requires a type");
    super(type, init);
    this.key = String(init.key ?? "");
    this.code = String(init.code ?? "");
    this.location = Number(init.location) >>> 0;
    this.repeat = Boolean(init.repeat);
    this.isComposing = Boolean(init.isComposing);
    this.ctrlKey = Boolean(init.ctrlKey);
    this.altKey = Boolean(init.altKey);
    this.shiftKey = Boolean(init.shiftKey);
    this.metaKey = Boolean(init.metaKey);
    this.keyCode = Number(init.keyCode) >>> 0;
    this.charCode = Number(init.charCode) >>> 0;
    noteModifiers(this, init);
  }

  override get which(): number { return this.type === "keypress" ? this.charCode : this.keyCode; }
  getModifierState(key: string): boolean { return modifier(this, key); }
}

interfaceConstants(KeyboardEvent, "DOM_KEY_LOCATION_");

export class InputEvent extends UIEvent {
  readonly data: string | null;
  readonly inputType: string;
  readonly isComposing: boolean;
  readonly dataTransfer: DataTransfer | null;
  #targetRanges: StaticRange[];

  constructor(type: string, init: UIInit & {
    data?: string | null; inputType?: string; isComposing?: boolean;
    dataTransfer?: DataTransfer | null; targetRanges?: StaticRange[];
  } | null = {}) {
    init ??= {};
    if (arguments.length === 0) throw new TypeError("InputEvent requires a type");
    super(type, init);
    this.data = init.data == null ? null : String(init.data);
    this.inputType = String(init.inputType ?? "");
    this.isComposing = Boolean(init.isComposing);
    this.dataTransfer = init.dataTransfer ?? null;
    this.#targetRanges = [...init.targetRanges ?? []];
  }

  /** What the edit will replace, in an editing host. */
  getTargetRanges(): StaticRange[] { return [...this.#targetRanges]; }
}

export class SubmitEvent extends Event {
  readonly submitter: EventTarget | null;

  constructor(type: string, init: EventInit & { submitter?: EventTarget | null } | null = {}) {
    init ??= {};
    super(type, init);
    this.submitter = init.submitter ?? null;
  }
}

export class ToggleEvent extends Event {
  #oldState: string;
  #newState: string;

  constructor(type: string, init: EventInit & { oldState?: string; newState?: string; source?: EventTarget | null } | null = {}) {
    if (arguments.length === 0) throw new TypeError("Failed to construct 'ToggleEvent': 1 argument required, but only 0 present.");
    init ??= {};
    super(type, init);
    // DOMString members with an empty default: undefined is absent, null is "null".
    this.#oldState = init.oldState === undefined ? "" : String(init.oldState);
    this.#newState = init.newState === undefined ? "" : String(init.newState);
    const source = init.source ?? null;
    if (source !== null && !(source instanceof EventTarget)) {
      throw new TypeError("Failed to construct 'ToggleEvent': Failed to read the 'source' property from 'ToggleEventInit': Failed to convert value to 'Element'.");
    }
    // The source takes the slot a related target has, so dispatch retargets it for each listener.
    events.get(this)!.relatedTarget = source;
  }

  get oldState(): string { return this.#oldState; }
  get newState(): string { return this.#newState; }
  get source(): EventTarget | null { return events.get(this)!.relatedTarget; }
}

export class ErrorEvent extends Event {
  readonly error: unknown;
  readonly message: string;
  readonly filename: string;
  readonly lineno: number;
  readonly colno: number;
  constructor(type: string, init: EventInit & {
    error?: unknown; message?: string; filename?: string; lineno?: number; colno?: number;
  } | null = {}) {
    init ??= {};
    super(type, init);
    this.error = init.error ?? null;
    this.message = String(init.message ?? "");
    this.filename = String(init.filename ?? "");
    this.lineno = Number(init.lineno) >>> 0;
    this.colno = Number(init.colno) >>> 0;
  }
}

export class PromiseRejectionEvent extends Event {
  readonly promise: Promise<unknown>;
  readonly reason: unknown;
  constructor(type: string, init: EventInit & { promise?: Promise<unknown>; reason?: unknown }) {
    if (arguments.length === 0) {
      throw new TypeError("Failed to construct 'PromiseRejectionEvent': 2 arguments required, but only 0 present.");
    }
    if (arguments.length < 2 || init === undefined || init === null) {
      throw new TypeError("Failed to construct 'PromiseRejectionEvent': 2 arguments required, but only 1 present.");
    }
    super(type, init);
    if (!(init.promise instanceof Promise)) {
      throw new TypeError("Failed to construct 'PromiseRejectionEvent': required member promise is undefined.");
    }
    this.promise = init.promise;
    this.reason = init.reason;
  }
}

export class ProgressEvent extends Event {
  readonly lengthComputable: boolean;
  readonly loaded: number;
  readonly total: number;
  constructor(type: string, init: EventInit & { lengthComputable?: boolean; loaded?: number; total?: number } | null = {}) {
    init ??= {};
    super(type, init);
    this.lengthComputable = Boolean(init.lengthComputable);
    this.loaded = Number(init.loaded ?? 0);
    this.total = Number(init.total ?? 0);
  }
}

export class CompositionEvent extends UIEvent {
  readonly data: string;
  constructor(type: string, init: UIInit & { data?: string } | null = {}) {
    init ??= {};
    if (arguments.length === 0) throw new TypeError("CompositionEvent requires a type");
    super(type, init);
    this.data = String(init.data ?? "");
  }
}

export function createLegacyEvent(interfaceName: string): Event {
  const name = String(interfaceName).toLowerCase();
  const constructors: Record<string, typeof Event> = {
    event: Event, events: Event, htmlevents: Event, svgevents: Event, uievent: UIEvent, uievents: UIEvent,
    mouseevent: MouseEvent, mouseevents: MouseEvent, customevent: CustomEvent, focusevent: FocusEvent,
    keyboardevent: KeyboardEvent, compositionevent: CompositionEvent,
  };
  if (!Object.hasOwn(constructors, name)) throw new DOMException("Unknown event interface", "NotSupportedError");
  const event = new constructors[name]("");
  events.get(event)!.initialized = false;
  return event;
}
