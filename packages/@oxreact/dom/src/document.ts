// SPDX-License-Identifier: MIT

import { shared, sharedSymbol } from "./related-realms.js";

import { canvasContext, canvasDataURL, canvasToBlob, resizeCanvas } from "./canvas.js";
import type { CanvasRenderingContext2D } from "./canvas.js";

import { AtomKind, ElementState, FocusFlags, Journal, NO_STRING, NodeType, Opcode, RECORD_BYTES, SELECTION_BACKWARD, STYLE_IMPORTANT } from "./journal.js";
import type { JournalAtom } from "./journal.js";
import {
  aliasEventTarget, CompositionEvent, createLegacyEvent, CustomEvent, defaultPassive, dispatchTrustedEvent, DOMException,
  ErrorEvent, PromiseRejectionEvent, Event, eventActivation, EventTarget, eventParent, FocusEvent, InputEvent, installShadowTrees, installDocumentWindow,
  KeyboardEvent, listenerFlagsChanged, MouseEvent, observeListenerFlags, PointerEvent, ProgressEvent, retarget, SubmitEvent, ToggleEvent, UIEvent,
  WheelEvent, Window,
} from "./events.js";
import { dataset, DOMTokenList, HTMLCollection, NodeList } from "./collections.js";
import { reflectedEvent } from "./handlers.js";
import { FileList, fileList } from "./file-list.js";
import { documentClip } from "./editing/copy.js";
import { editingState, inputMode, isEditable, isEditingHost, setEditingState } from "./editing/host.js";
import { selectAllContents, selectAllRange } from "./editing/select-all.js";
import { renderedInnerText } from "./inner-text.js";
import type { DOMFile } from "./file-list.js";
import { AbortController, AbortSignal } from "./abort.js";
import { hasTransientActivation } from "./activation.js";
import { computedStyle, CSSStyleDeclaration } from "./style.js";
import { NodeFilter, NodeIterator, nodeIterator, nodeIteratorsBeforeRemove, TreeWalker, treeWalker } from "./tree-walker.js";
import { MutationObserver, MutationRecord, observeDetachedSubtree, queueMutation, signalSlotChange } from "./mutation.js";
import {
  AbstractRange, createRange, installRangeGeometry, NodeRange, Range, rangesAfterInsert, rangesBeforeRemove, rangesMergeText,
  rangesReplaceData, rangesSplitText, StaticRange,
} from "./range.js";
import { documentSelection, editingHostFocused, publishSelection, Selection, selectionTreeChanged, textControlFocused, textControlSelectionChanged } from "./selection.js";
import {
  ceReactions, ceWrap, customElementAdopted, customElementAttributeChanged, customElementInserted, customElementRemoved,
  customElementsActive, enqueueUpgrade, htmlElementConstructor, installCustomElements, isValidCustomElementName,
  lookupDefinition, markCustom, markFailed, reportException,
} from "./custom-elements.js";
import { createRenderProbe, installRenderSignal } from "./render-hook.js";
import type { CustomElementDefinition } from "./custom-elements.js";

import {
  createSheet, CSSRule, CSSRuleList, CSSStyleSheet, detachSheet, installConstructedSheets, isConstructed, styleSheetList,
  StyleSheetList,
} from "./stylesheet.js";
import type { Constructed } from "./stylesheet.js";

const HTML_NAMESPACE = "http://www.w3.org/1999/xhtml";
const SVG_NAMESPACE = "http://www.w3.org/2000/svg";
const XML_NAMESPACE = "http://www.w3.org/XML/1998/namespace";
const XMLNS_NAMESPACE = "http://www.w3.org/2000/xmlns/";
const MAX_SLOT = 0x00ff_ffff;
const ELEMENT = 1;
const ATTRIBUTE = 2;
const TEXT = 3;

type QuirksMode = 0 | 1 | 2;
type NamedProperty = (node: Node, name: string) => unknown;
type ReadyState = "loading" | "interactive" | "complete";
type BootstrapBatch = readonly [records: ArrayBuffer, strings: readonly string[]];
type Attribute = {
  name: string;
  localName: string;
  prefix: string | null;
  namespaceURI: string | null;
  value: string;
};

type NodeState = {
  editable?: boolean;
  interfaces: Map<string, Function>;
  id: number;
  type: number;
  owner: Document | null;
  parent: Node | null;
  children?: Node[];
  value: string | null;
  templateContent?: true;
  tracked?: TrackedNode;
  attributes?: Map<string, Attribute>;
  /** A shadow root's host. */
  host?: Element;
  /** The shadow root an element hosts. */
  shadow?: ShadowRoot;
  /** The slot a slottable is assigned to. */
  assignedSlot?: HTMLSlotElement | null;
  /** The slot whose assign() lists this slottable. */
  manualSlot?: HTMLSlotElement | null;
};
const nodes = shared("document.nodes", () => new WeakMap<Node, NodeState>());
const nodeInterfaces = new Map<string, Function>();
const interfaceNames = new WeakMap<Function, string>();

/** Web IDL accepts a wrapper created in a different same-origin realm. */
export function implementsNode<T>(value: unknown, type: Function & { prototype: T }): value is T {
  if (value instanceof type) return true;
  const interfaces = nodes.get(value as Node)?.interfaces;
  if (!interfaces || interfaces === nodeInterfaces) return false;
  const name = interfaceNames.get(type);
  const foreign = name && interfaces.get(name);
  return !!foreign && value instanceof foreign;
}

const noChildren: readonly Node[] = [];

type Allocator = { nextSlot: number };
const allocators = new WeakMap<Journal, Allocator>();
type TrackedNode = { id: number; ref: WeakRef<Node>; parent: number; tracker: NodeTracker };
type NodeTracker = {
  journal: Journal;
  index: Map<number, TrackedNode>;
  cleanup: FinalizationRegistry<TrackedNode>;
  pendingImages?: Map<number, HTMLImageElement>;
};
const runtimeNodes = shared("document.runtimeNodes", () => new WeakMap<Journal, NodeTracker>());

function releaseCollectedNode({ id, tracker: { index, journal } }: TrackedNode): void {
  // Mirror release detaches children. A parent and child retain each other
  // in JS, so an unreachable child can release its unreachable ancestors first.
  const chain: TrackedNode[] = [];
  let entry = index.get(id);
  while (entry !== undefined) {
    if (entry.ref.deref() !== undefined) return;
    chain.push(entry);
    entry = index.get(entry.parent);
  }
  for (const node of chain.reverse()) {
    journal.release(node.id);
    index.delete(node.id);
  }
}

function rememberNode(journal: Journal | null, state: NodeState, node: Node, finalize: boolean): void {
  if (journal === null) return;
  const tracker = runtimeNodes.get(journal);
  if (tracker === undefined) return;
  const { id } = state;
  const tracked: TrackedNode = { id, ref: new WeakRef(node), parent: 0, tracker };
  state.tracked = tracked;
  tracker.index.set(id, tracked);
  // The document belongs to the engine until the isolate is torn down.
  // QuickJS-ng strongly marks unregister tokens. The existing tracking
  // record identifies this registration without keeping the node alive.
  if (finalize) tracker.cleanup.register(node, tracked, tracked);
}

type DocumentState = {
  modalDialogs?: HTMLDialogElement[];
  packedEditingRoots?: Element[];
  journal: Journal | null;
  allocator: Allocator | null;
  quirks: QuirksMode;
  html: boolean;
  contentType: string;
  view: EventTarget | null;
  frames?: FrameList;
  windowElements?: Map<string, Element[]>;
  frameOwner?: HTMLIFrameElement;
  browsingFocusRevision?: number;
  frameNetwork?: FrameNetwork;
  loaded?: () => void;
  parsed?: boolean;
  fallbackBase?: string;
  frameServiceBase?: string;
  baseElements?: boolean;
  loadScript?: (script: HTMLScriptElement) => void;
  platform?: PlatformActions;
  navigateLink?: (url: string, target: string, rel: string) => void;
  active: HTMLElement | null;
  focusChain: Element[];
  focusRevision: number;
  focusVisible: boolean;
  /** The host window has focus (true until the host says otherwise). */
  windowFocused?: boolean;
  /** The host window is shown and not occluded or minimised. */
  windowVisible?: boolean;
  keyboardModality: boolean;
  inputDetached?: (child: Node) => void;
  inputWindowBlur?: () => void;
  url: string;
  ready: ReadyState;
  sheetOwners: Map<number, Element>;
  styleSheets?: StyleSheetList;
  cssom?: SheetHost;
  bindings?: DocumentBindings;
};
type PlatformActions = {
  /** On macOS only the Command key makes a Select All shortcut. */
  mac?: boolean;
  windows?: boolean;
  clipboard?: (target: Element, key: string, time: number) => void;
  open?: (accept: string[], multiple: boolean) => Promise<DOMFile[] | null>;
  save?: (url: string, name: string) => void;
  openExternal?: (url: string) => void;
  report: (error: unknown) => void;
};

export function installPlatformActions(document: Document, actions: PlatformActions): void {
  documents.get(document)!.platform = actions;
}

export function installLinkNavigation(document: Document, navigate: (url: string, target: string, rel: string) => void): void {
  documents.get(document)!.navigateLink = navigate;
}

export function openExternal(document: Document, url: string): void {
  documents.get(document)!.platform?.openExternal?.(url);
}

const documents = shared("document.documents", () => new WeakMap<Document, DocumentState>());
let realmDocument: Document | undefined;

function nodeState(node: Node): NodeState { return nodes.get(node)!; }

export function childrenOf(node: Node): readonly Node[] { return nodeState(node).children ?? noChildren; }

export function ownerOf(node: Node): Document {
  return implementsNode(node, Document) ? node : nodeState(node).owner!;
}

export function defaultDocument(): Document {
  return realmDocument ??= createDocument(new Journal());
}

function lowerAscii(text: string): string {
  return text.replace(/[A-Z]/g, (letter) => letter.toLowerCase());
}

function upperAscii(text: string): string {
  return text.replace(/[a-z]/g, (letter) => letter.toUpperCase());
}

function allocate(document: Document): number {
  const { allocator, journal } = documents.get(document)!;
  if (journal === null || allocator === null) return 0;
  const recycled = journal.takeRecycledNodeId();
  if (recycled !== undefined) return recycled;
  if (allocator.nextSlot > MAX_SLOT) throw new RangeError("The document ran out of node slots");
  return allocator.nextSlot++;
}

export function journalFor(node: Node): Journal | null { return documents.get(ownerOf(node))!.journal; }

export function nodeId(node: Node): number {
  const state = nodeState(node);
  if (state.id === 0) {
    const journal = journalFor(node);
    if (journal === null) return 0;
    // A packed document already has its ID. A standalone document enters the
    // journal only when it first becomes a mutation target.
    state.id = allocate(ownerOf(node));
    journal.record(Opcode.CreateNode, state.id, NodeType.Document, NO_STRING);
    rememberNode(journal, state, node, false);
  }
  return state.id;
}

function fail(name: string, message: string): never { throw new DOMException(message, name); }

const nodeLists = new WeakMap<Node, NodeList<Node>>();
const elementLists = new WeakMap<Node, HTMLCollection<Element>>();

export class Node extends EventTarget {
  static readonly ELEMENT_NODE = 1;
  static readonly ATTRIBUTE_NODE = 2;
  static readonly TEXT_NODE = 3;
  static readonly CDATA_SECTION_NODE = 4;
  static readonly ENTITY_REFERENCE_NODE = 5;
  static readonly ENTITY_NODE = 6;
  static readonly PROCESSING_INSTRUCTION_NODE = 7;
  static readonly COMMENT_NODE = 8;
  static readonly DOCUMENT_NODE = 9;
  static readonly DOCUMENT_TYPE_NODE = 10;
  static readonly DOCUMENT_FRAGMENT_NODE = 11;
  static readonly NOTATION_NODE = 12;
  static readonly DOCUMENT_POSITION_DISCONNECTED = 1;
  static readonly DOCUMENT_POSITION_PRECEDING = 2;
  static readonly DOCUMENT_POSITION_FOLLOWING = 4;
  static readonly DOCUMENT_POSITION_CONTAINS = 8;
  static readonly DOCUMENT_POSITION_CONTAINED_BY = 16;
  static readonly DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC = 32;

  protected constructor(id: number, type: number, owner: Document | null, value: string | null = null,
                        named?: NamedProperty) {
    super();
    if (new.target === Node) throw new TypeError("Illegal Node constructor");
    // The proxy must be returned from super() so subclass private members
    // are installed on the same object that script and event dispatch see.
    const node: Node = named === undefined ? this : new Proxy(this, {
      get(target, key, receiver) {
        if (typeof key === "string" && !Reflect.has(target, key)) {
          const item = named(receiver as Node, key);
          if (item !== null && item !== undefined) return item;
        }
        return Reflect.get(target, key, receiver);
      },
      has(target, key) {
        return Reflect.has(target, key) || typeof key === "string" && named(node, key) != null;
      },
    });
    if (node !== this) aliasEventTarget(this, node);
    const state = { id, type, owner, parent: null, value, interfaces: nodeInterfaces };
    nodes.set(node, state);
    if (owner !== null) rememberNode(documents.get(owner)!.journal, state, node, true);
    return node;
  }

  override [listenerFlagsChanged](flags: number): void {
    journalFor(this)?.record(Opcode.Listeners, nodeId(this), flags, 0);
  }

  override [defaultPassive](): boolean {
    return implementsNode(this, Document) || implementsNode(this, Element) && this.ownerDocument.body === this;
  }

  override [eventParent](event: Event, _origin: EventTarget): EventTarget | null {
    if (implementsNode(this, Document)) return event.type === "load" ? null : this.defaultView;
    return nodeState(this).assignedSlot ?? this.parentNode;
  }

  get nodeType(): number { return nodeState(this).type; }

  // Subclasses override nodeName, but scripts may call this getter from
  // Node.prototype on any node, so it answers for every kind.
  get nodeName(): string {
    switch (this.nodeType) {
      case ELEMENT: return (this as Node as Element).tagName;
      case ATTRIBUTE: return (this as Node as Attr).name;
      case TEXT: return "#text";
      case NodeType.Comment: return "#comment";
      case NodeType.Document: return "#document";
      case NodeType.DocumentType: return (this as Node as DocumentType).name;
      case NodeType.DocumentFragment: return "#document-fragment";
      default: throw new TypeError("Unknown node kind");
    }
  }

  get ownerDocument(): Document | null { return nodeState(this).owner; }
  get parentNode(): Node | null { return nodeState(this).parent; }
  get parentElement(): Element | null { return implementsNode(this.parentNode, Element) ? this.parentNode : null; }
  get firstChild(): Node | null { return childrenOf(this)[0] ?? null; }
  get lastChild(): Node | null { return childrenOf(this).at(-1) ?? null; }
  get nextSibling(): Node | null { return sibling(this, 1); }
  get previousSibling(): Node | null { return sibling(this, -1); }
  get baseURI(): string {
    const doc = ownerOf(this), state = documents.get(doc)!;
    const fallback = state.fallbackBase ?? doc.URL;
    if (state.baseElements) {
      for (const node of descendants(doc)) {
        if (node instanceof HTMLElement && node.localName === "base" && node.hasAttribute("href"))
          return frameURL(node.getAttribute("href")!, fallback)?.href ?? fallback;
      }
    }
    return fallback;
  }
  get isConnected(): boolean { return implementsNode(shadowIncludingRoot(this), Document); }

  get childNodes(): NodeList<Node> {
    let list = nodeLists.get(this);
    if (list === undefined) {
      list = new NodeList(() => childrenOf(this));
      nodeLists.set(this, list);
    }
    return list;
  }

  hasChildNodes(): boolean { return this.firstChild !== null; }

  getRootNode(options?: { composed?: boolean } | null): Node {
    return options?.composed ? shadowIncludingRoot(this) : rootOf(this);
  }

  contains(other: Node | null): boolean {
    if (other == null) return false;
    if (!nodes.has(other)) throw new TypeError("Expected a Node");
    for (let node: Node | null = other; node !== null; node = node.parentNode) {
      if (node === this) return true;
    }
    return false;
  }

  isSameNode(other: Node | null): boolean { return this === other; }

  compareDocumentPosition(other: Node): number {
    expectNode(other);
    if (other === this) return 0;
    const path = (node: Node): Node[] => {
      const result: Node[] = [];
      for (let current: Node | null = node; current !== null; current = current.parentNode) result.push(current);
      return result.reverse();
    };
    const first = path(this);
    const second = path(other);
    if (first[0] !== second[0]) {
      return Node.DOCUMENT_POSITION_DISCONNECTED | Node.DOCUMENT_POSITION_IMPLEMENTATION_SPECIFIC |
        (comparisonOrder(first[0]) < comparisonOrder(second[0]) ?
          Node.DOCUMENT_POSITION_FOLLOWING : Node.DOCUMENT_POSITION_PRECEDING);
    }
    let shared = 1;
    while (first[shared] !== undefined && first[shared] === second[shared]) shared++;
    if (shared === first.length) return Node.DOCUMENT_POSITION_FOLLOWING | Node.DOCUMENT_POSITION_CONTAINED_BY;
    if (shared === second.length) return Node.DOCUMENT_POSITION_PRECEDING | Node.DOCUMENT_POSITION_CONTAINS;
    const siblings = childrenOf(first[shared - 1]);
    return siblings.indexOf(first[shared]) < siblings.indexOf(second[shared]) ?
      Node.DOCUMENT_POSITION_FOLLOWING : Node.DOCUMENT_POSITION_PRECEDING;
  }

  get nodeValue(): string | null { return nodeState(this).value; }
  set nodeValue(value: string | null) {
    const state = nodeState(this);
    if (state.value !== null) replaceCharacterData(this, 0, state.value.length, value == null ? "" : String(value));
  }

  get textContent(): string | null {
    if (this.nodeType === NodeType.Document || this.nodeType === NodeType.DocumentType || this.nodeValue !== null) {
      return this.nodeValue;
    }
    const text: string[] = [];
    for (const node of descendants(this)) if (implementsNode(node, Text)) text.push(node.data);
    return text.join("");
  }

  set textContent(value: string | null) {
    if (this.nodeValue !== null) this.nodeValue = value;
    else if (implementsNode(this, Element) || implementsNode(this, DocumentFragment)) {
      const text = value == null ? "" : String(value);
      this.replaceChildren(...(text === "" ? [] : [text]));
    }
  }

  appendChild<T extends Node>(child: T): T { return this.insertBefore(child, null); }

  insertBefore<T extends Node>(child: T, before: Node | null): T {
    if (arguments.length < 2) throw new TypeError("insertBefore requires a child and reference");
    mutate(this, [child], before ?? null);
    return child;
  }

  removeChild<T extends Node>(child: T): T {
    expectNode(child);
    if (child.parentNode !== this) fail("NotFoundError", "The node to be removed is not a child of this node.");
    unlink(this, child);
    return child;
  }

  replaceChild<T extends Node>(child: Node, oldChild: T): T {
    expectNode(oldChild);
    if (oldChild.parentNode !== this) fail("NotFoundError", "The node to be removed is not a child of this node.");
    mutate(this, [child], oldChild, [oldChild]);
    return oldChild;
  }

  normalize(): void {
    for (let child = this.firstChild; child !== null;) {
      if (!implementsNode(child, Text)) {
        child.normalize();
        child = child.nextSibling;
        continue;
      }
      if (child.length === 0) {
        const next = child.nextSibling;
        this.removeChild(child);
        child = next;
        continue;
      }
      const merged: Text[] = [];
      for (let next = child.nextSibling; implementsNode(next, Text); next = next.nextSibling) merged.push(next);
      if (merged.length !== 0) {
        let length = child.length;
        replaceCharacterData(child, length, 0, merged.map(text => text.data).join(""));
        const index = childrenOf(this).indexOf(child);
        for (const [position, text] of merged.entries()) {
          rangesMergeText(child, text, length, this, index + 1 + position);
          length += text.length;
        }
        for (const text of merged) this.removeChild(text);
      }
      child = child.nextSibling;
    }
  }

  cloneNode(deep = false): Node {
    if (implementsNode(this, ShadowRoot)) fail("NotSupportedError", "A shadow root cannot be cloned");
    if (implementsNode(this, Attr)) return cloneNodeInto(this, this.ownerDocument, false);
    return cloneNodeInto(this, ownerOf(this), Boolean(deep), !inTemplateContents(this));
  }
}

for (const key of Object.keys(Node).filter((name) => name.endsWith("_NODE") || name.startsWith("DOCUMENT_POSITION_"))) {
  Object.defineProperty(Node.prototype, key, { value: Node[key as keyof typeof Node], enumerable: true });
}

const comparisonIds = new WeakMap<Node, number>();
let nextComparisonId = 0;

function comparisonOrder(node: Node): number {
  let id = comparisonIds.get(node);
  if (id === undefined) {
    id = nextComparisonId++;
    comparisonIds.set(node, id);
  }
  return id;
}

export function expectNode(value: unknown): asserts value is Node {
  if (typeof value !== "object" || value === null || !nodes.has(value as Node)) throw new TypeError("Expected a Node");
}

function sibling(node: Node, direction: number): Node | null {
  const parent = node.parentNode;
  if (parent === null) return null;
  const siblings = childrenOf(parent);
  return siblings[siblings.indexOf(node) + direction] ?? null;
}

export function* descendants(parent: Node): IterableIterator<Node> {
  const roots = childrenOf(parent);
  if (roots.length === 0) return;
  const pending = roots.slice().reverse();
  while (pending.length !== 0) {
    const node = pending.pop()!;
    yield node;
    const children = childrenOf(node);
    for (let index = children.length - 1; index >= 0; index--) pending.push(children[index]);
  }
}

/** Shadow-including descendants in shadow-including tree order: a host's shadow root and its tree come before its children. */
export function* shadowIncludingDescendants(parent: Node): IterableIterator<Node> {
  const pending: Node[] = [];
  const push = (node: Node) => {
    const children = childrenOf(node);
    for (let index = children.length - 1; index >= 0; index--) pending.push(children[index]);
    const shadow = nodeState(node).shadow;
    if (shadow !== undefined) pending.push(shadow);
  };
  push(parent);
  while (pending.length !== 0) {
    const node = pending.pop()!;
    yield node;
    push(node);
  }
}

export function rootOf(node: Node): Node {
  let root = node;
  for (let parent = nodeState(root).parent; parent !== null; parent = nodeState(root).parent) root = parent;
  return root;
}

/** The host of a shadow root, or null for any other node. */
export function shadowHostOf(node: Node): Element | null {
  return nodeState(node).host ?? null;
}

/** The shadow root an element hosts, whatever its mode. */
export function shadowRootOf(element: Node): ShadowRoot | null {
  return nodeState(element).shadow ?? null;
}

export function shadowIncludingRoot(node: Node): Node {
  let root = rootOf(node);
  for (let host = nodeState(root).host; host !== undefined; host = nodeState(root).host) root = rootOf(host);
  return root;
}

/** The parent, or the host of a shadow root. */
function composedParent(node: Node): Node | null {
  return nodeState(node).parent ?? nodeState(node).host ?? null;
}

export function shadowIncludingContains(ancestor: Node, node: Node): boolean {
  for (let current: Node | null = node; current !== null; current = composedParent(current)) {
    if (current === ancestor) return true;
  }
  return false;
}

/** The parent in the flat tree: a slotted node's slot, a shadow root's host, or the parent. */
export function flatTreeParent(node: Node): Node | null {
  const state = nodeState(node);
  return state.assignedSlot ?? state.parent ?? state.host ?? null;
}

/** Whether `ancestor` is a flat tree inclusive ancestor of `node`. */
export function flatTreeContains(ancestor: Node, node: Node): boolean {
  for (let current: Node | null = node; current !== null; current = flatTreeParent(current)) {
    if (current === ancestor) return true;
  }
  return false;
}

abstract class ParentNode extends Node {
  get children(): HTMLCollection<Element> {
    let list = elementLists.get(this);
    if (list === undefined) {
      list = new HTMLCollection(() => childrenOf(this).filter((child) => implementsNode(child, Element)));
      elementLists.set(this, list);
    }
    return list;
  }

  get childElementCount(): number { return this.children.length; }
  get firstElementChild(): Element | null { return this.children.item(0); }
  get lastElementChild(): Element | null { return this.children.item(this.children.length - 1); }

  append(...nodes: (Node | string)[]): void { mutate(this, convertNodes(this, nodes), null); }
  prepend(...nodes: (Node | string)[]): void { mutate(this, convertNodes(this, nodes), this.firstChild); }
  replaceChildren(...nodes: (Node | string)[]): void {
    mutate(this, convertNodes(this, nodes), null, [...this.childNodes]);
  }
}

const collections = new WeakMap<Node, Map<string, HTMLCollection<Element>>>();

function collection(node: Node, key: string, filter: (element: Element) => boolean): HTMLCollection<Element> {
  let cache = collections.get(node);
  if (cache === undefined) collections.set(node, cache = new Map());
  let list = cache.get(key);
  if (list === undefined) {
    list = new HTMLCollection(() => [...descendants(node)].filter(
      (child): child is Element => implementsNode(child, Element) && filter(child),
    ));
    cache.set(key, list);
  }
  return list;
}

function byTag(node: Node, name: string): HTMLCollection<Element> {
  return collection(node, "tag:" + name, child => {
    const qualified = child.prefix === null ? child.localName : child.prefix + ":" + child.localName;
    return name === "*" || qualified === (documents.get(ownerOf(node))!.html &&
      child.namespaceURI === HTML_NAMESPACE ? lowerAscii(name) : name);
  });
}

function byTagNS(node: Node, namespace: string | null, name: string): HTMLCollection<Element> {
  const ns = namespace == null || namespace === "" ? null : String(namespace);
  return collection(node, "ns:" + JSON.stringify([ns, name]), child =>
    (ns === "*" || child.namespaceURI === ns) && (name === "*" || child.localName === name));
}

function byClass(node: Node, names: string): HTMLCollection<Element> {
  const split = (value: string) => value.split(/[\t\n\f\r ]+/).filter(Boolean);
  const classes = split(names);
  return collection(node, "class:" + names, child => {
    const quirks = documents.get(ownerOf(node))!.quirks === 2;
    const normal = (value: string) => quirks ? lowerAscii(value) : value;
    const available = new Set(split(child.className).map(normal));
    return classes.length !== 0 && classes.every(name => available.has(normal(name)));
  });
}

function convertNodes(context: Node, values: (Node | string)[]): Node[] {
  const document = ownerOf(context);
  return values.map((value) => nodes.has(value as Node) ? value as Node : document.createTextNode(String(value)));
}

function neighborElement(node: Node, direction: number): Element | null {
  for (let candidate = sibling(node, direction); candidate !== null; candidate = sibling(candidate, direction)) {
    if (implementsNode(candidate, Element)) return candidate;
  }
  return null;
}

function relativeInsert(node: Node, values: (Node | string)[], position: "before" | "after" | "replace"): void {
  const parent = node.parentNode;
  if (parent === null) return;
  const incoming = convertNodes(node, values);
  mutate(parent, incoming, position === "after" ? node.nextSibling : node, position === "replace" ? [node] : []);
}

export abstract class CharacterData extends Node {
  get data(): string { return this.nodeValue!; }
  set data(value: string) { this.nodeValue = value === null ? "" : String(value); }
  get length(): number { return this.data.length; }
  get nextElementSibling(): Element | null { return neighborElement(this, 1); }
  get previousElementSibling(): Element | null { return neighborElement(this, -1); }
  before(...nodes: (Node | string)[]): void { relativeInsert(this, nodes, "before"); }
  after(...nodes: (Node | string)[]): void { relativeInsert(this, nodes, "after"); }
  replaceWith(...nodes: (Node | string)[]): void { relativeInsert(this, nodes, "replace"); }
  remove(): void { this.parentNode?.removeChild(this); }

  appendData(data: string): void {
    if (arguments.length < 1) throw new TypeError("appendData requires data");
    replaceCharacterData(this, this.length, 0, String(data));
  }

  substringData(offset: number, count: number): string {
    if (arguments.length < 2) throw new TypeError("substringData requires offset and count");
    offset >>>= 0;
    count >>>= 0;
    if (offset > this.length) fail("IndexSizeError", "Offset exceeds the data length");
    return this.data.slice(offset, offset + count);
  }

  insertData(offset: number, data: string): void {
    if (arguments.length < 2) throw new TypeError("insertData requires offset and data");
    this.replaceData(offset, 0, data);
  }

  deleteData(offset: number, count: number): void {
    if (arguments.length < 2) throw new TypeError("deleteData requires offset and count");
    this.replaceData(offset, count, "");
  }

  replaceData(offset: number, count: number, data: string): void {
    if (arguments.length < 3) throw new TypeError("replaceData requires offset, count and data");
    offset >>>= 0;
    count >>>= 0;
    data = String(data);
    if (offset > this.length) fail("IndexSizeError", "Offset exceeds the data length");
    replaceCharacterData(this, offset, Math.min(count, this.length - offset), data);
  }
}

function replaceCharacterData(node: Node, offset: number, count: number, data: string): void {
  const state = nodeState(node);
  const oldValue = state.value!;
  state.value = oldValue.slice(0, offset) + data + oldValue.slice(offset + count);
  journalFor(node)?.record(Opcode.SetText, nodeId(node), state.value, 0);
  if (implementsNode(node, Text) && implementsNode(node.parentNode, HTMLStyleElement)) syncStyleText(node.parentNode, true);
  queueMutation(node, { type: "characterData", oldValue });
  rangesReplaceData(node, offset, count, data.length);
}

export class Text extends CharacterData {
  constructor(data = "", owner = defaultDocument(), id?: number) {
    const value = String(data);
    const slot = id ?? allocate(owner);
    super(slot, TEXT, owner, value);
    if (id === undefined) documents.get(owner)!.journal?.record(Opcode.CreateText, slot, value, 0);
  }

  splitText(offset: number): Text {
    if (arguments.length === 0) throw new TypeError("splitText requires offset");
    offset >>>= 0;
    const length = this.length;
    if (offset > length) fail("IndexSizeError", "Offset exceeds the data length");
    const split = ownerOf(this).createTextNode(this.data.slice(offset));
    const parent = this.parentNode;
    if (parent !== null) {
      parent.insertBefore(split, this.nextSibling);
      rangesSplitText(this, split, offset, parent, childrenOf(parent).indexOf(this));
    }
    replaceCharacterData(this, offset, length - offset, "");
    return split;
  }

  get assignedSlot(): HTMLSlotElement | null { return findSlot(this, true); }

  get wholeText(): string {
    let first: Text = this;
    while (implementsNode(first.previousSibling, Text)) first = first.previousSibling;
    let value = "";
    for (let node: Node | null = first; implementsNode(node, Text); node = node.nextSibling) value += node.data;
    return value;
  }
}

export class Comment extends CharacterData {
  constructor(data = "", owner = defaultDocument(), id?: number) {
    const value = String(data);
    const slot = id ?? allocate(owner);
    super(slot, NodeType.Comment, owner, value);
    if (id === undefined) documents.get(owner)!.journal?.record(Opcode.CreateNode, slot, NodeType.Comment, value);
  }
}

export class DocumentType extends Node {
  readonly name: string;
  readonly publicId: string;
  readonly systemId: string;

  constructor(id: number, owner: Document, name: string, publicId = "", systemId = "") {
    super(id, NodeType.DocumentType, owner);
    this.name = name;
    this.publicId = publicId;
    this.systemId = systemId;
  }

  override get nodeName(): string { return this.name; }
  remove(): void { this.parentNode?.removeChild(this); }
}

function byId(parent: Node, id: string): Element | null {
  if (id === "") return null;
  for (const node of descendants(parent)) if (implementsNode(node, Element) && node.getAttributeNS(null, "id") === id) return node;
  return null;
}

export class DocumentFragment extends ParentNode {
  constructor(owner = defaultDocument(), id?: number, templateId = NO_STRING) {
    const slot = id ?? allocate(owner);
    super(slot, NodeType.DocumentFragment, owner);
    if (id === undefined) journalFor(this)?.record(Opcode.CreateNode, slot, NodeType.DocumentFragment, templateId);
  }

  getElementById(id: string): Element | null { return byId(this, String(id)); }
}

type ShadowRootMode = "open" | "closed";
type SlotAssignmentMode = "named" | "manual";
type ShadowRootInit = {
  mode: ShadowRootMode; delegatesFocus: boolean; slotAssignment: SlotAssignmentMode; clonable: boolean; serializable: boolean;
};
type ShadowRootState = ShadowRootInit & {
  host: Element;
  declarative: boolean;
  /** The shadow tree's slots in tree order, until a slot is inserted or removed. */
  slots?: HTMLSlotElement[];
  adopted: AdoptedSheets;
  styleSheets?: StyleSheetList;
};
const shadowStates = shared("document.shadowStates", () => new WeakMap<ShadowRoot, ShadowRootState>());
const shadowToken = Symbol("ShadowRoot constructor");

function shadowState(root: ShadowRoot): ShadowRootState { return shadowStates.get(root)!; }

/** A shadow tree's root: a document fragment that its host renders. */
export class ShadowRoot extends DocumentFragment {
  constructor(token: symbol, host: Element, init: ShadowRootInit) {
    if (token !== shadowToken) throw new TypeError("Illegal constructor");
    const owner = host.ownerDocument;
    const id = allocate(owner);
    super(owner, id);
    const state = nodeState(this);
    state.host = host;
    nodeState(host).shadow = this;
    // The engine creates the root and links it to its host in one record.
    journalFor(this)?.record(Opcode.AttachShadow, id, nodeId(host), 0);
    // A shadow root and its host are released together.
    if (state.tracked !== undefined) state.tracked.parent = nodeState(host).id;
    shadowStates.set(this, { ...init, host, declarative: false, adopted: adoptedSheets(this) });
  }

  get host(): Element { return shadowState(this).host; }
  get mode(): ShadowRootMode { return shadowState(this).mode; }
  get delegatesFocus(): boolean { return shadowState(this).delegatesFocus; }
  get slotAssignment(): SlotAssignmentMode { return shadowState(this).slotAssignment; }
  get clonable(): boolean { return shadowState(this).clonable; }
  get serializable(): boolean { return shadowState(this).serializable; }

  override [eventParent](event: Event, origin: EventTarget): EventTarget | null {
    // A non-composed event stops at the root of the tree it started in.
    if (!event.composed && implementsNode(origin, Node) && rootOf(origin) === this) return null;
    return shadowState(this).host;
  }

  get innerHTML(): string {
    const html = documents.get(ownerOf(this))!.html;
    return [...this.childNodes].map(html ? serializeHTML : serializeXML).join("");
  }
  set innerHTML(value: string) {
    const html = value == null ? "" : String(value);
    if (html === "") this.replaceChildren();
    else replaceParsedChildren(this, parseMarkup(this.host, html));
  }

  getHTML(options?: GetHTMLOptions | null): string { return htmlWithShadowRoots(this, options); }

  get activeElement(): Element | null {
    const active = documents.get(ownerOf(this))!.active;
    if (active === null) return null;
    const candidate = retarget(active, this) as Element;
    return rootOf(candidate) === this ? candidate : null;
  }

  get styleSheets(): StyleSheetList {
    const state = shadowState(this);
    return state.styleSheets ??= styleSheetList(() => {
      const list: CSSStyleSheet[] = [];
      for (const node of descendants(this)) if (isSheetOwner(node) && node.sheet !== null) list.push(node.sheet);
      return list;
    });
  }

  get adoptedStyleSheets(): CSSStyleSheet[] { return shadowState(this).adopted.array; }
  set adoptedStyleSheets(value: Iterable<CSSStyleSheet>) { shadowState(this).adopted.replace(value); }

  getSelection(): Selection | null {
    const document = ownerOf(this);
    return documents.get(document)!.view === null ? null : documentSelection(document);
  }
}
Object.defineProperty(ShadowRoot.prototype, Symbol.toStringTag, { value: "ShadowRoot", configurable: true });

const validShadowHosts = new Set("article aside blockquote body div footer h1 h2 h3 h4 h5 h6 header main nav p section span".split(" "));

function enumValue<T extends string>(value: unknown, allowed: readonly T[], name: string): T {
  const text = String(value);
  if (!(allowed as readonly string[]).includes(text)) {
    throw new TypeError(`The provided value '${text}' is not a valid enum value of type ${name}.`);
  }
  return text as T;
}

/** DOM's "attach a shadow root". */
function attachShadowRoot(element: Element, init: ShadowRootInit): ShadowRoot {
  if (element.namespaceURI !== HTML_NAMESPACE) fail("NotSupportedError", "This element does not support attachShadow");
  const name = element.localName;
  const custom = isValidCustomElementName(name);
  if (!custom && !validShadowHosts.has(name)) fail("NotSupportedError", "This element does not support attachShadow");
  if (custom && lookupDefinition(element.ownerDocument, HTML_NAMESPACE, name)?.disableShadow) {
    fail("NotSupportedError", "This custom element disables shadow roots");
  }
  const existing = nodeState(element).shadow;
  if (existing !== undefined) {
    const state = shadowState(existing);
    if (!state.declarative || state.mode !== init.mode) fail("NotSupportedError", "This element already hosts a shadow root");
    existing.replaceChildren();
    state.declarative = false;
    return existing;
  }
  return new ShadowRoot(shadowToken, element, init);
}

type GetHTMLOptions = { serializableShadowRoots?: boolean; shadowRoots?: readonly ShadowRoot[] };

/** HTML's fragment serialization with shadow roots, as getHTML() gives it. */
function htmlWithShadowRoots(node: Element | ShadowRoot, options?: GetHTMLOptions | null): string {
  const serializable = Boolean(options?.serializableShadowRoots);
  const roots = options?.shadowRoots === undefined ? [] : [...options.shadowRoots];
  const include = (root: ShadowRoot) => serializable && root.serializable || roots.includes(root);
  const children = (parent: Node): string => {
    let html = "";
    const shadow = nodeState(parent).shadow;
    if (shadow !== undefined && include(shadow)) {
      html += `<template shadowrootmode="${shadow.mode}"` + (shadow.delegatesFocus ? ` shadowrootdelegatesfocus=""` : "") +
        (shadow.serializable ? ` shadowrootserializable=""` : "") + (shadow.clonable ? ` shadowrootclonable=""` : "") +
        ">" + children(shadow) + "</template>";
    }
    const content = implementsNode(parent, TemplateElement) ? parent.content ?? parent : parent;
    for (const child of childrenOf(content)) {
      if (!implementsNode(child, Element)) {
        html += serializeHTML(child);
        continue;
      }
      const name = child.prefix === null ? child.localName : child.prefix + ":" + child.localName;
      html += htmlStartTag(child);
      if (child.namespaceURI === HTML_NAMESPACE && voidElements.has(child.localName)) continue;
      html += children(child) + "</" + name + ">";
    }
    return html;
  };
  return children(node);
}

function validateLocalName(name: string, element: boolean): string {
  if (name === "" || (element ? /[\0\t\n\f\r <>/]/ : /[\0\t\n\f\r />=]/).test(name)) {
    fail("InvalidCharacterError", "Invalid DOM name");
  }
  return name;
}

function qualifiedName(namespace: string | null, qualified: string): { prefix: string | null; localName: string } {
  const qname = /^[\p{L}_][\p{L}\p{N}\p{M}_\-.\u00b7]*(?::[\p{L}_][\p{L}\p{N}\p{M}_\-.\u00b7]*)?$/u;
  if (!qname.test(qualified)) fail("InvalidCharacterError", "Invalid qualified name");
  const split = qualified.indexOf(":");
  const prefix = split === -1 ? null : qualified.slice(0, split);
  const localName = qualified.slice(split + 1);
  if ((prefix !== null && namespace === null) || (prefix === "xml" && namespace !== XML_NAMESPACE) ||
      ((qualified === "xmlns" || prefix === "xmlns") !== (namespace === XMLNS_NAMESPACE))) {
    fail("NamespaceError", "The qualified name does not match the namespace");
  }
  return { prefix, localName };
}

const classLists = new WeakMap<Element, DOMTokenList>();
const styles = new WeakMap<Element, CSSStyleDeclaration>();
const datasets = new WeakMap<Element, Record<string, string>>();
const attributeLists = new WeakMap<Element, NamedNodeMap>();

export class Element extends ParentNode {
  readonly localName: string;
  readonly namespaceURI: string | null;
  readonly prefix: string | null;

  constructor(localName: string, namespace: string | null, id: number, owner: Document, prefix: string | null = null,
              named?: NamedProperty) {
    super(id, ELEMENT, owner, null, named);
    if (!documents.has(owner)) throw new TypeError("Illegal Element constructor");
    this.localName = localName;
    this.namespaceURI = namespace;
    this.prefix = prefix;
  }

  override get ownerDocument(): Document { return nodeState(this).owner!; }

  #html(): boolean { return this.namespaceURI === HTML_NAMESPACE && documents.get(this.ownerDocument)!.html; }
  #normalName(name: string): string { return this.#html() ? lowerAscii(String(name)) : String(name); }

  override get nodeName(): string { return this.tagName; }
  get tagName(): string {
    const qualified = this.prefix === null ? this.localName : this.prefix + ":" + this.localName;
    return this.#html() ? upperAscii(qualified) : qualified;
  }

  get nextElementSibling(): Element | null { return neighborElement(this, 1); }
  get previousElementSibling(): Element | null { return neighborElement(this, -1); }
  before(...nodes: (Node | string)[]): void { relativeInsert(this, nodes, "before"); }
  after(...nodes: (Node | string)[]): void { relativeInsert(this, nodes, "after"); }
  replaceWith(...nodes: (Node | string)[]): void { relativeInsert(this, nodes, "replace"); }
  remove(): void { this.parentNode?.removeChild(this); }
  getElementsByTagName(name: string): HTMLCollection<Element> { return byTag(this, String(name)); }
  getElementsByTagNameNS(namespace: string | null, name: string): HTMLCollection<Element> { return byTagNS(this, namespace, String(name)); }
  getElementsByClassName(names: string): HTMLCollection<Element> { return byClass(this, String(names)); }

  get innerHTML(): string { return documents.get(this.ownerDocument)!.html ? htmlChildren(this) : xmlChildren(this); }
  set innerHTML(value: string) {
    const target = implementsNode(this, TemplateElement) ? this.content ?? this : this;
    const html = value == null ? "" : String(value);
    if (html === "") {
      target.replaceChildren();
      return;
    }
    replaceParsedChildren(target, parseMarkup(this, html));
  }

  insertAdjacentElement(position: string, element: Element): Element | null {
    if (!implementsNode(element, Element)) throw new TypeError("Expected an Element");
    const target = adjacentPosition(this, position);
    if (target === null) return null;
    target.parent.insertBefore(element, target.before);
    return element;
  }

  insertAdjacentText(position: string, data: string): void {
    const target = adjacentPosition(this, position);
    if (target !== null) target.parent.insertBefore(this.ownerDocument.createTextNode(String(data)), target.before);
  }

  insertAdjacentHTML(position: string, html: string): void {
    const target = adjacentPosition(this, position);
    if (target === null || implementsNode(target.parent, Document)) {
      fail("NoModificationAllowedError", "The position has no element or fragment parent");
    }
    const document = this.ownerDocument;
    const parent = target.parent;
    const context = implementsNode(parent, Element) && parent !== document.documentElement ?
      parent : document.body ?? document.createElement("body");
    mutate(parent, parseMarkup(context, String(html)), target.before);
  }

  get outerHTML(): string { return documents.get(this.ownerDocument)!.html ? serializeHTML(this) : serializeXML(this); }

  get id(): string { return this.getAttributeNS(null, "id") ?? ""; }
  set id(value: string) { this.setAttributeNS(null, "id", value); }
  get className(): string { return this.getAttributeNS(null, "class") ?? ""; }
  set className(value: string) { this.setAttributeNS(null, "class", value); }

  get classList(): DOMTokenList {
    let list = classLists.get(this);
    if (list === undefined) {
      list = new DOMTokenList({ read: () => this.getAttributeNS(null, "class"), write: (value) => { this.className = value; } });
      classLists.set(this, list);
    }
    return list;
  }

  // [PutForwards=value]
  set classList(value: string) { this.classList.value = value; }

  get dataset(): Record<string, string> {
    let data = datasets.get(this);
    if (data === undefined) {
      data = dataset({
        entries: () => [...this.attributes].filter(({ name, namespaceURI }) =>
          namespaceURI === null && name.startsWith("data-") && !/[A-Z]/.test(name)).map(({ name, value }) => [name, value]),
        write: (name, value) => this.setAttribute(name, value),
        remove: (name) => this.removeAttribute(name),
      });
      datasets.set(this, data);
    }
    return data;
  }

  get style(): CSSStyleDeclaration {
    let style = styles.get(this);
    if (style === undefined) {
      // The CSSOM reads and writes the attribute without synchronizing it.
      const current = () => nodeState(this).attributes?.get(STYLE_KEY)?.value ?? null;
      style = new CSSStyleDeclaration({
        read: current,
        specified: (name, value) => {
          const host = documents.get(this.ownerDocument)?.cssom;
          return host?.cssSpecifiedValue ? host.cssSpecifiedValue(name, value) : value;
        },
        commit: (text, changes) => {
          const oldValue = current();
          storeAttribute(this, { name: "style", localName: "style", prefix: null, namespaceURI: null, value: text });
          if (oldValue === null) unsyncedStyles.add(this);
          const journal = journalFor(this);
          if (journal !== null) {
            for (const [name, declaration] of changes) {
              const property = journal.intern(AtomKind.CssProperty, name);
              journal.record(Opcode.SetStyle, nodeId(this), property, declaration.value, declaration.important ? STYLE_IMPORTANT : 0);
            }
          }
          queueMutation(this, { type: "attributes", name: "style", namespace: null, oldValue });
          customElementAttributeChanged(this, "style", oldValue, text, null);
        },
      });
      styles.set(this, style);
    }
    return style;
  }

  // [PutForwards=cssText]
  set style(value: string) { this.style.cssText = value; }

  get attributes(): NamedNodeMap {
    unsyncedStyles.delete(this);
    let map = attributeLists.get(this);
    if (map === undefined) attributeLists.set(this, map = new NamedNodeMap(namedNodeMapToken, this));
    return map;
  }

  getAttributeNames(): string[] { return [...this.attributes].map(({ name }) => name); }
  hasAttributes(): boolean {
    unsyncedStyles.delete(this);
    return (nodeState(this).attributes?.size ?? 0) > 0;
  }
  hasAttribute(name: string): boolean { return this.getAttribute(name) !== null; }
  hasAttributeNS(namespace: string | null, localName: string): boolean { return this.getAttributeNS(namespace, localName) !== null; }

  #namedAttribute(name: string): Attribute | undefined {
    name = this.#normalName(name);
    if (name === "style") unsyncedStyles.delete(this);
    for (const attribute of nodeState(this).attributes?.values() ?? []) if (attribute.name === name) return attribute;
  }

  getAttribute(qualifiedName: string): string | null { return this.#namedAttribute(qualifiedName)?.value ?? null; }
  getAttributeNS(namespace: string | null, localName: string): string | null {
    const key = attributeKey(namespace, localName);
    return attributesFor(this, key)?.get(key)?.value ?? null;
  }

  setAttribute(name: string, value: string): void {
    if (arguments.length < 2) throw new TypeError("setAttribute requires name and value");
    name = validateLocalName(this.#normalName(name), false);
    const attribute = this.#namedAttribute(name) ?? { name, localName: name, namespaceURI: null, prefix: null };
    writeAttribute(this, { ...attribute, value: String(value) });
  }

  setAttributeNS(namespace: string | null, name: string, value: string): void {
    if (arguments.length < 3) throw new TypeError("setAttributeNS requires namespace, name and value");
    namespace = namespace == null || namespace === "" ? null : String(namespace);
    name = String(name);
    value = String(value);
    const { localName, prefix } = qualifiedName(namespace, name);
    const key = attributeKey(namespace, localName);
    const previous = attributesFor(this, key)?.get(key);
    writeAttribute(this, previous === undefined ? { name, localName, prefix, namespaceURI: namespace, value } : { ...previous, value });
  }

  removeAttribute(name: string): void {
    const attribute = this.#namedAttribute(name);
    if (attribute !== undefined) eraseAttribute(this, attribute);
  }

  removeAttributeNS(namespace: string | null, localName: string): void {
    const key = attributeKey(namespace, localName);
    const attribute = attributesFor(this, key)?.get(key);
    if (attribute !== undefined) eraseAttribute(this, attribute);
  }

  getAttributeNode(qualifiedName: string): Attr | null {
    const attribute = this.#namedAttribute(qualifiedName);
    return attribute === undefined ? null : attrNode(this, attribute);
  }

  getAttributeNodeNS(namespace: string | null, localName: string): Attr | null {
    namespace = namespace == null || namespace === "" ? null : String(namespace);
    const key = attributeKey(namespace, String(localName));
    const attribute = attributesFor(this, key)?.get(key);
    return attribute === undefined ? null : attrNode(this, attribute);
  }

  setAttributeNode(attr: Attr): Attr | null {
    if (!implementsNode(attr, Attr)) throw new TypeError("Expected an Attr");
    const state = attrStates.get(attr)!;
    if (state.element === this) return attr;
    if (state.element !== null) fail("InUseAttributeError", "The attribute is in use by another element");
    const attribute = { ...state.detached };
    const key = attributeKey(attribute.namespaceURI, attribute.localName);
    const previous = nodeState(this).attributes?.get(key);
    const replaced = previous === undefined ? null : attrNode(this, previous);
    if (previous !== undefined) {
      detachAttr(this, key, previous);
      const journal = journalFor(this);
      if (journal !== null && previous.name !== attribute.name) {
        journal.record(Opcode.RemoveAttr, nodeId(this), attributeAtomFor(journal, previous), 0);
      }
    }
    writeAttribute(this, attribute);
    state.element = this;
    nodeState(attr).owner = this.ownerDocument;
    attrCache(this).set(key, attr);
    return replaced;
  }

  setAttributeNodeNS(attr: Attr): Attr | null { return this.setAttributeNode(attr); }

  removeAttributeNode(attr: Attr): Attr {
    if (!implementsNode(attr, Attr)) throw new TypeError("Expected an Attr");
    const state = attrStates.get(attr)!;
    const attribute = state.element === this ? nodeState(this).attributes?.get(state.key) : undefined;
    if (attribute === undefined) fail("NotFoundError", "The attribute is not on this element");
    eraseAttribute(this, attribute);
    return attr;
  }

  toggleAttribute(name: string, force?: boolean): boolean {
    if (arguments.length === 0) throw new TypeError("toggleAttribute requires a name");
    name = validateLocalName(this.#normalName(name), false);
    const present = this.hasAttribute(name);
    const enabled = arguments.length === 1 ? !present : Boolean(force);
    if (present !== enabled) {
      if (enabled) this.setAttribute(name, "");
      else this.removeAttribute(name);
    }
    return enabled;
  }

  attachShadow(init: { mode?: unknown; delegatesFocus?: unknown; slotAssignment?: unknown; clonable?: unknown;
    serializable?: unknown }): ShadowRoot {
    if (arguments.length === 0) throw new TypeError("attachShadow requires a ShadowRootInit");
    if (init === null || typeof init !== "object" && typeof init !== "function") {
      throw new TypeError("The provided value is not of type 'ShadowRootInit'.");
    }
    // WebIDL reads dictionary members once, in lexicographic order.
    const clonable = Boolean(init.clonable);
    const delegatesFocus = Boolean(init.delegatesFocus);
    const modeValue = init.mode;
    if (modeValue === undefined) {
      throw new TypeError("Failed to read the 'mode' property from 'ShadowRootInit': Required member is undefined.");
    }
    const mode = enumValue(modeValue, ["open", "closed"] as const, "ShadowRootMode");
    const serializable = Boolean(init.serializable);
    const slotValue = init.slotAssignment;
    const slotAssignment = slotValue === undefined ? "named" :
      enumValue(slotValue, ["named", "manual"] as const, "SlotAssignmentMode");
    return attachShadowRoot(this, { mode, delegatesFocus, slotAssignment, clonable, serializable });
  }

  get shadowRoot(): ShadowRoot | null {
    const shadow = nodeState(this).shadow;
    return shadow !== undefined && shadowState(shadow).mode === "open" ? shadow : null;
  }

  get assignedSlot(): HTMLSlotElement | null { return findSlot(this, true); }

  getHTML(options?: GetHTMLOptions | null): string { return htmlWithShadowRoots(this, options); }
}
reflect(Element.prototype, { slot: "slot" });

// Attr nodes are created on demand and stay the same object while their
// attribute is on the element. A removed attribute's node keeps its last value.
type AttrState = { element: Element | null; key: string; detached: Attribute };
const attrStates = shared("document.attrStates", () => new WeakMap<Attr, AttrState>());
const attrNodes = shared("document.attrNodes", () => new WeakMap<Element, Map<string, Attr>>());
const attrToken = Symbol("Attr constructor");

function attrCache(element: Element): Map<string, Attr> {
  let cache = attrNodes.get(element);
  if (cache === undefined) attrNodes.set(element, cache = new Map());
  return cache;
}

function attrNode(element: Element, attribute: Attribute): Attr {
  const key = attributeKey(attribute.namespaceURI, attribute.localName);
  const cache = attrCache(element);
  let attr = cache.get(key);
  if (attr === undefined) cache.set(key, attr = new Attr(attrToken, element.ownerDocument, attribute, element));
  return attr;
}

function detachAttr(element: Element, key: string, attribute: Attribute): void {
  const cache = attrNodes.get(element);
  const attr = cache?.get(key);
  if (attr === undefined) return;
  cache!.delete(key);
  const state = attrStates.get(attr)!;
  state.element = null;
  state.detached = { ...attribute };
  nodeState(attr).owner = element.ownerDocument;
}

export class Attr extends Node {
  constructor(token: symbol, owner: Document, attribute: Attribute, element: Element | null) {
    if (token !== attrToken) throw new TypeError("Illegal constructor");
    // Attr nodes stay out of the journal, so the node starts without an owner.
    super(0, ATTRIBUTE, null);
    nodeState(this).owner = owner;
    attrStates.set(this, { element, key: attributeKey(attribute.namespaceURI, attribute.localName), detached: { ...attribute } });
  }

  #attribute(): Attribute {
    const { element, key, detached } = attrStates.get(this)!;
    return element === null ? detached : nodeState(element).attributes?.get(key) ?? detached;
  }

  override [listenerFlagsChanged](): void {}
  override get ownerDocument(): Document {
    const element = attrStates.get(this)!.element;
    return element === null ? nodeState(this).owner! : element.ownerDocument;
  }
  override get nodeName(): string { return this.name; }
  override get nodeValue(): string { return this.value; }
  override set nodeValue(value: string | null) { this.value = value === null ? "" : value; }
  get namespaceURI(): string | null { return this.#attribute().namespaceURI; }
  get prefix(): string | null { return this.#attribute().prefix; }
  get localName(): string { return this.#attribute().localName; }
  get name(): string { return this.#attribute().name; }
  get ownerElement(): Element | null { return attrStates.get(this)!.element; }
  get specified(): boolean { return true; }

  get value(): string { return this.#attribute().value; }
  set value(value: string) {
    const state = attrStates.get(this)!;
    value = String(value);
    if (state.element === null) state.detached = { ...state.detached, value };
    else writeAttribute(state.element, { ...this.#attribute(), value });
  }
}

function createAttr(document: Document, attribute: Attribute): Attr {
  return new Attr(attrToken, document, attribute, null);
}

const namedNodeMapToken = Symbol("NamedNodeMap constructor");
const namedNodeMapOwners = new WeakMap<NamedNodeMap, Element>();

function attributeRecords(element: Element): Attribute[] {
  unsyncedStyles.delete(element);
  return [...(nodeState(element).attributes?.values() ?? [])];
}

/** NamedNodeMap's supported property names leave out uppercase names of HTML elements in HTML documents. */
function namedAttributeNames(element: Element): string[] {
  const html = element.namespaceURI === HTML_NAMESPACE && documents.get(element.ownerDocument)!.html;
  return [...new Set(attributeRecords(element).map(({ name }) => name).filter(name => !html || !/[A-Z]/.test(name)))];
}

function indexKey(key: PropertyKey): number {
  if (typeof key !== "string") return -1;
  const index = Number(key);
  return Number.isInteger(index) && index >= 0 && String(index) === key ? index : -1;
}

export class NamedNodeMap implements Iterable<Attr> {
  readonly [index: number]: Attr;

  constructor(token: symbol, element: Element) {
    if (token !== namedNodeMapToken) throw new TypeError("Illegal constructor");
    const named = (key: PropertyKey): Attr | null =>
      typeof key === "string" && namedAttributeNames(element).includes(key) ? proxy.getNamedItem(key) : null;
    const proxy: NamedNodeMap = new Proxy(this, {
      get(target, key, receiver) {
        const index = indexKey(key);
        if (index >= 0) return target.item.call(receiver, index) ?? undefined;
        return Reflect.has(target, key) ? Reflect.get(target, key, receiver) : named(key) ?? undefined;
      },
      has(target, key) {
        const index = indexKey(key);
        return index >= 0 ? index < attributeRecords(element).length : Reflect.has(target, key) || named(key) !== null;
      },
      ownKeys(target) {
        return [...attributeRecords(element).map((_, index) => String(index)), ...namedAttributeNames(element), ...Reflect.ownKeys(target)];
      },
      getOwnPropertyDescriptor(target, key) {
        const index = indexKey(key);
        const value = index >= 0 ? proxy.item(index) : Reflect.has(target, key) ? null : named(key);
        if (value !== null) return { value, configurable: true, enumerable: index >= 0, writable: false };
        return Reflect.getOwnPropertyDescriptor(target, key);
      },
      set(target, key, value, receiver) {
        return indexKey(key) < 0 && named(key) === null && Reflect.set(target, key, value, receiver);
      },
      defineProperty(target, key, descriptor) {
        return indexKey(key) < 0 && named(key) === null && Reflect.defineProperty(target, key, descriptor);
      },
    });
    namedNodeMapOwners.set(proxy, element);
    return proxy;
  }

  get length(): number { return attributeRecords(namedNodeMapOwners.get(this)!).length; }

  item(index: number): Attr | null {
    const element = namedNodeMapOwners.get(this)!;
    const attribute = attributeRecords(element)[Number(index) >>> 0];
    return attribute === undefined ? null : attrNode(element, attribute);
  }

  getNamedItem(qualifiedName: string): Attr | null {
    if (arguments.length === 0) throw new TypeError("getNamedItem requires a name");
    return namedNodeMapOwners.get(this)!.getAttributeNode(String(qualifiedName));
  }

  getNamedItemNS(namespace: string | null, localName: string): Attr | null {
    if (arguments.length < 2) throw new TypeError("getNamedItemNS requires a namespace and a local name");
    return namedNodeMapOwners.get(this)!.getAttributeNodeNS(namespace, localName);
  }

  setNamedItem(attr: Attr): Attr | null { return namedNodeMapOwners.get(this)!.setAttributeNode(attr); }
  setNamedItemNS(attr: Attr): Attr | null { return namedNodeMapOwners.get(this)!.setAttributeNode(attr); }

  removeNamedItem(qualifiedName: string): Attr {
    const element = namedNodeMapOwners.get(this)!;
    const attr = element.getAttributeNode(String(qualifiedName));
    if (attr === null) fail("NotFoundError", "No attribute has this name");
    return element.removeAttributeNode(attr);
  }

  removeNamedItemNS(namespace: string | null, localName: string): Attr {
    const element = namedNodeMapOwners.get(this)!;
    const attr = element.getAttributeNodeNS(namespace, localName);
    if (attr === null) fail("NotFoundError", "No attribute has this namespace and local name");
    return element.removeAttributeNode(attr);
  }

  *[Symbol.iterator](): IterableIterator<Attr> {
    for (let index = 0; index < this.length; index++) yield this.item(index)!;
  }
}
Object.defineProperty(NamedNodeMap.prototype, Symbol.toStringTag, { value: "NamedNodeMap", configurable: true });

const attributeChanged: unique symbol = sharedSymbol("document.attributeChanged") as typeof attributeChanged;

/**
 * Where document.ts calls the Popover API, which popover.ts installs after
 * this module has loaded. Until then nothing is a popover.
 */
export const popoverHooks = {
  /** A node was removed: popovers inside it stop showing. */
  removed(_document: Document, _node: Node): void {},
  /** The activation behavior of a button or input that names a popover. */
  invoker(_element: HTMLElement): ((canceled: boolean) => void) | undefined { return undefined; },
  /** Escape on a page: closes the topmost popover. */
  closeRequest(_document: Document): void {},
  /** A trusted primary pointer press or release was dispatched. */
  pointer(_document: Document, _type: "pointerdown" | "pointerup", _target: Node): void {},
  /** The `popover` or `popovertarget` attribute of an element changed. */
  attributeChanged(_element: HTMLElement, _name: string): void {},
  /** A dialog is about to open: a showing popover dialog cannot open as a modal, and the popovers it is not inside close. */
  dialogOpening(_dialog: HTMLDialogElement, _modal: boolean): void {},
};

/** Whether the element is a dialog that is open as a modal, on top of the document's other content. */
export function isModalDialog(element: Element): boolean {
  return documents.get(element.ownerDocument)?.modalDialogs?.includes(element as HTMLDialogElement) ?? false;
}

export function stateOn(element: Element, mask: number, enabled: boolean): void {
  journalFor(element)?.record(Opcode.SetState, nodeId(element), enabled ? mask : 0, mask);
}

function writeValue(element: Element, value: string): void {
  journalFor(element)?.record(Opcode.SetValue, nodeId(element), value, 0);
}

type Handler = ((event: Event) => unknown) | null;
export { reflectedEvent };

const clicking = new WeakSet<HTMLElement>();
type TextControl = HTMLInputElement | HTMLTextAreaElement;
const editableInputTypes = new Set(["text", "search", "url", "tel", "password", "email", "number"]);

function textControl(element: EventTarget | null): element is TextControl {
  return implementsNode(element, HTMLTextAreaElement) || implementsNode(element, HTMLInputElement) && editableInputTypes.has(element.type);
}

function formControl(element: Element): element is HTMLInputElement | HTMLTextAreaElement | HTMLButtonElement | HTMLSelectElement {
  return implementsNode(element, HTMLInputElement) || implementsNode(element, HTMLTextAreaElement) ||
    implementsNode(element, HTMLButtonElement) || implementsNode(element, HTMLSelectElement);
}

export function disabledControl(element: Element): boolean {
  if (!formControl(element)) return false;
  if (element.disabled) return true;
  for (let parent = element.parentElement; parent !== null; parent = parent.parentElement) {
    if (parent.localName !== "fieldset" || parent.namespaceURI !== HTML_NAMESPACE || !parent.hasAttribute("disabled")) continue;
    const legend = [...parent.children].find(child => child.localName === "legend" && child.namespaceURI === HTML_NAMESPACE);
    if (!legend?.contains(element)) return true;
  }
  return false;
}

/** Propagate a changed inherited bit through light DOM. An explicit boundary
 * with unchanged effective state also leaves its entire subtree unchanged. */
function updateEditability(root: Node, inherited: boolean): void {
  if (!implementsNode(root, Element) || root.namespaceURI !== HTML_NAMESPACE) return;
  const pending: [Element, boolean][] = [[root, inherited]];
  while (pending.length) {
    const [element, parentEditable] = pending.pop()!;
    const state = nodeState(element);
    const declaration = editingState(element);
    const editable = declaration === "inherit" ? parentEditable : declaration !== "false";
    if (editable === (state.editable ?? false)) continue;
    state.editable = editable;
    stateOn(element, ElementState.Editable, editable);
    for (const child of state.children ?? noChildren) {
      if (implementsNode(child, Element) && child.namespaceURI === HTML_NAMESPACE) pending.push([child, editable]);
    }
  }
}

function naturalTabIndex(element: HTMLElement): number {
  return formControl(element) || implementsNode(element, HTMLIFrameElement) || detailsForSummary(element) !== null ||
    (element.localName === "a" || element.localName === "area") && element.hasAttribute("href") ? 0 : -1;
}

function renderedStyle(element: Element, property: "display" | "visibility" | "white-space"): string {
  if (documents.get(element.ownerDocument)!.bindings !== undefined) {
    return nativeRead(element, 4, { property, pseudo: null }) as string;
  }
  if (property === "display") return element.style.getPropertyValue("display");
  for (let node: Element | null = element; node !== null; node = node.parentElement) {
    const value = node.style.getPropertyValue("visibility");
    if (value !== "" && value !== "inherit" && value !== "unset") return value;
  }
  return "visible";
}

/** The nearest element among the flat tree ancestors. */
function flatParentElement(node: Node): Element | null {
  for (let parent = flatTreeParent(node); parent !== null; parent = flatTreeParent(parent)) {
    if (implementsNode(parent, Element)) return parent;
  }
  return null;
}

function displayed(element: Element, known: Map<Element, boolean>): boolean {
  const cached = known.get(element);
  if (cached !== undefined) return cached;
  const parent = flatParentElement(element);
  // A host renders its shadow tree, and only its assigned children.
  const unslotted = element.parentNode !== null && nodeState(element.parentNode).shadow !== undefined &&
    !nodeState(element).assignedSlot;
  const visible = !unslotted && !element.hasAttribute("hidden") && !element.hasAttribute("inert") &&
    renderedStyle(element, "display") !== "none" && (parent === null || displayed(parent, known));
  known.set(element, visible);
  return visible;
}

export function focusable(element: HTMLElement, known = new Map<Element, boolean>()): boolean {
  if (!element.isConnected || disabledControl(element) || implementsNode(element, HTMLInputElement) && element.type === "hidden") return false;
  const modal = documents.get(element.ownerDocument)?.modalDialogs?.at(-1);
  if (modal && !flatTreeContains(modal, element)) return false;
  if (!(implementsNode(element, HTMLDialogElement) && element.open) && !/^[+-]?\d/.test(element.getAttribute("tabindex")?.trim() ?? "") && naturalTabIndex(element) < 0 && !isEditingHost(element)) return false;
  return displayed(element, known) && !["hidden", "collapse"].includes(renderedStyle(element, "visibility"));
}

/** The nearest explicit ARIA state governs focusable descendants. */
export function accessibilityDisabled(element: Element): boolean {
  if (disabledControl(element)) return true;
  for (let current: Element | null = element; current; current = flatParentElement(current)) {
    const state = current.getAttribute("aria-disabled")?.toLowerCase();
    if (state === "false") return false;
    if (state === "true") return current === element || implementsNode(element, HTMLElement) && focusable(element);
  }
  return false;
}

/** The element and its flat tree ancestors, which hover, active and focus-within state follow. */
export function elementChain(target: Node | null): Element[] {
  const chain: Element[] = [];
  for (let node = target; node !== null; node = flatTreeParent(node)) {
    if (implementsNode(node, Element)) chain.push(node);
  }
  return chain;
}

/** The shadow hosts whose shadow trees contain the element: they match :focus with it. */
function focusHosts(element: Element): Element[] {
  const hosts: Element[] = [];
  for (let host = nodeState(rootOf(element)).host; host !== undefined; host = nodeState(rootOf(host)).host) hosts.push(host);
  return hosts;
}

function delegatesFocus(element: Element): boolean {
  const shadow = nodeState(element).shadow;
  return shadow !== undefined && shadowState(shadow).delegatesFocus;
}

/** HTML's focus delegate of a shadow host that delegates focus. */
function focusDelegate(host: Element, known = new Map<Element, boolean>()): HTMLElement | null {
  const shadow = nodeState(host).shadow;
  if (shadow === undefined || !shadowState(shadow).delegatesFocus) return null;
  for (const node of descendants(shadow)) {
    if (node instanceof HTMLElement && node.hasAttribute("autofocus") && focusable(node, known)) return node;
  }
  for (const node of descendants(shadow)) {
    if (node instanceof HTMLElement && focusable(node, known) && !delegatesFocus(node)) return node;
    if (implementsNode(node, Element) && delegatesFocus(node)) {
      const inner = focusDelegate(node, known);
      if (inner !== null) return inner;
    }
  }
  return null;
}

/** The focused element, without retargeting: document.activeElement shows its host instead. */
export function focusedElement(document: Document, fallback = true): Element | null {
  return documents.get(document)!.active ?? (fallback ? document.body ?? document.documentElement : null);
}

export function changeStateChain(previous: readonly Element[], next: readonly Element[], mask: number): void {
  const retained = new Set(next);
  const existing = new Set(previous);
  for (const element of previous) if (!retained.has(element)) stateOn(element, mask, false);
  for (const element of next) if (!existing.has(element)) stateOn(element, mask, true);
}

function childDocument(owner: Element | null): Document | undefined {
  if (!implementsNode(owner, HTMLIFrameElement)) return;
  return documents.get(owner.ownerDocument)?.frames?.children.get(owner);
}

export function ancestorsOfDocument(document: Document): Document[] {
  const path = [document];
  for (let owner = documents.get(document)?.frameOwner; owner; owner = documents.get(owner.ownerDocument)?.frameOwner) {
    path.push(owner.ownerDocument);
  }
  return path.reverse();
}

export function embeddingFrame(document: Document): HTMLIFrameElement | undefined {
  return documents.get(document)?.frameOwner;
}

export function focusedFrameDocument(document: Document): Document {
  let child: Document | undefined;
  while ((child = childDocument(documents.get(document)!.active))) document = child;
  return document;
}

export function focus(document: Document, next: HTMLElement | null, preventScroll: boolean, time?: number): void {
  if (next !== null && !focusable(next)) return;
  const state = documents.get(document)!;
  if (!state.frames) {
    setLocalFocus(document, next, preventScroll, time);
    return;
  }
  if (!state.view) return;
  const path = ancestorsOfDocument(document);
  const root = documents.get(path[0])!;
  const old = focusedFrameDocument(path[0]);
  const revision = root.browsingFocusRevision = (root.browsingFocusRevision ?? 0) + 1;
  if (old !== document) {
    if (path.slice(1).some(doc => {
      const owner = documents.get(doc)!.frameOwner!;
      return childDocument(owner) !== doc || !focusable(owner);
    })) return;
    if (!moveFrameFocus(path, old, revision, preventScroll, time) || !documents.get(document)!.view) return;
  }
  const child = childDocument(next);
  const previous = state.active;
  if (!child || next === previous) {
    setLocalFocus(document, next, preventScroll, time);
    return;
  }
  // Focusing a frame element focuses its window too. As in Chromium, the
  // window events come between the old element's blur and the frame's focus.
  setLocalFocus(document, next, preventScroll, time, false, true);
  const current = () => revision === root.browsingFocusRevision && state.active === next;
  if (!current()) return;
  state.frames.windowEvent("blur", time);
  if (!current()) return;
  documents.get(child)!.frames?.windowEvent("focus", time);
  if (!current()) return;
  dispatchTrustedEvent(next!, new FocusEvent("focus", { relatedTarget: previous, composed: true }), time);
  if (current()) {
    dispatchTrustedEvent(next!, new FocusEvent("focusin", { bubbles: true, relatedTarget: previous, composed: true }), time);
  }
}

/**
 * Moves the browsing context focus from `old` to the last document of `path`.
 * Returns false when a listener moved focus elsewhere or removed a frame.
 */
function moveFrameFocus(path: Document[], old: Document, revision: number, preventScroll: boolean, time?: number): boolean {
  const document = path[path.length - 1];
  const root = documents.get(path[0])!;
  // A focused subdocument is represented by its iframe in every ancestor.
  // Only the actual old and new focus targets receive element focus events.
  const oldPath = ancestorsOfDocument(old);
  for (const doc of oldPath.reverse()) {
    const state = documents.get(doc)!;
    const index = path.indexOf(doc);
    const owner = index >= 0 && index + 1 < path.length ? documents.get(path[index + 1])!.frameOwner! : null;
    if (owner !== null && owner === state.active) break;
    state.frames?.setFocus(null, true, time, childDocument(state.active) !== undefined, false);
    if (revision !== root.browsingFocusRevision) return false;
  }
  // The ancestors name their iframes before either window hears of the move.
  for (const doc of path.slice(1)) {
    const owner = documents.get(doc)!.frameOwner;
    if (!owner || childDocument(owner) !== doc) return false;
    documents.get(owner.ownerDocument)!.frames!.setFocus(owner, preventScroll, time, false, true, true);
    if (revision !== root.browsingFocusRevision || childDocument(owner) !== doc) return false;
  }
  documents.get(old)!.frames?.windowEvent("blur", time);
  if (revision !== root.browsingFocusRevision) return false;
  documents.get(document)!.frames?.windowEvent("focus", time);
  return revision === root.browsingFocusRevision;
}

/**
 * `window.focus()`: the window's document takes the keyboard, keeping its own
 * focused element. Unlike focusing the iframe element, it works on a frame
 * that is hidden or inert and fires nothing on the element, as in Chromium.
 */
function focusWindow(document: Document): void {
  const state = documents.get(document)!;
  if (!state.view || !state.frames) return;
  const path = ancestorsOfDocument(document);
  if (path.slice(1).some(doc => childDocument(documents.get(doc)!.frameOwner!) !== doc)) return;
  const old = focusedFrameDocument(path[0]);
  if (old === document) return;
  const root = documents.get(path[0])!;
  const revision = root.browsingFocusRevision = (root.browsingFocusRevision ?? 0) + 1;
  moveFrameFocus(path, old, revision, true);
}

function setLocalFocus(document: Document, next: HTMLElement | null, preventScroll: boolean, time?: number,
                       silentBlur = false, silentFocus = false, anyElement = false): void {
  const state = documents.get(document)!;
  const previous = state.active;
  const allowed = (element: HTMLElement) => anyElement || focusable(element);
  if (previous === next || next !== null && !allowed(next)) return;
  const revision = ++state.focusRevision;
  if (previous !== null) {
    finishComposition(document, time);
    if (revision !== state.focusRevision) return;
    state.active = null;
    stateOn(previous, ElementState.Focus | ElementState.FocusVisible, false);
    for (const host of focusHosts(previous)) stateOn(host, ElementState.Focus, false);
    journalFor(previous)?.record(Opcode.Focus, nodeId(previous), FocusFlags.Blur, 0);
    publishSelection(document);
    if (!silentBlur) dispatchTrustedEvent(previous, new FocusEvent("blur", { relatedTarget: next, composed: true }), time);
    const relatedTarget = revision === state.focusRevision ? next : null;
    if (!silentBlur) dispatchTrustedEvent(previous, new FocusEvent("focusout", { bubbles: true, relatedTarget, composed: true }), time);
    if (revision !== state.focusRevision) return;
  }
  if (next !== null && allowed(next)) {
    state.active = next;
    state.focusVisible = state.keyboardModality || textControl(next) || isEditingHost(next);
    stateOn(next, ElementState.Focus | (state.focusVisible ? ElementState.FocusVisible : 0), true);
    for (const host of focusHosts(next)) stateOn(host, ElementState.Focus, true);
    journalFor(next)?.record(Opcode.Focus, nodeId(next), preventScroll ? FocusFlags.PreventScroll : 0, 0);
    if (textControl(next)) textControlFocused(next, selectionFor(next));
    else if (isEditingHost(next)) editingHostFocused(next, renderedStyle);
    publishSelection(document);
  }
  const chain = elementChain(state.active);
  changeStateChain(state.focusChain, chain, ElementState.FocusWithin);
  state.focusChain = chain;
  if (state.active !== null && !silentFocus) {
    dispatchTrustedEvent(state.active, new FocusEvent("focus", { relatedTarget: previous, composed: true }), time);
    if (revision === state.focusRevision) {
      dispatchTrustedEvent(state.active, new FocusEvent("focusin", { bubbles: true, relatedTarget: previous, composed: true }), time);
    }
  }
}

/**
 * HTML's focus fixup rule, which each rendering update runs after layout and
 * resize observers: when the focused element is no longer focusable (it was
 * disabled, hidden, made inert or lost its tabindex), the viewport takes
 * focus. As in Chromium, the element gets trusted blur and focusout with no
 * related target, and nothing gets focus or focusin. Returns whether focus
 * moved, so the frame can lay out what the handlers changed.
 */
export function runFocusFixup(document: Document): boolean {
  const active = documents.get(document)?.active ?? null;
  // A frame holding the focus keeps it however its iframe is styled.
  if (active === null || childDocument(active) || focusable(active)) return false;
  focus(document, null, true);
  return true;
}

/**
 * Applies a host task: the window gained or lost focus, or was hidden or shown.
 * As in Chromium, losing focus blurs the focused element (blur, focusout) and
 * then the window; regaining it focuses the window and then the element again;
 * `document.activeElement` does not change. Visibility changes fire
 * visibilitychange on the document.
 */
export function dispatchWindowState(document: Document, focused: boolean, visible: boolean, time?: number): void {
  const leaf = focusedFrameDocument(document);
  const pending = [document];
  while (pending.length) {
    const doc = pending.pop()!;
    const frames = documents.get(doc)!.frames;
    if (frames) {
      pending.push(...frames.children.values());
      frames.windowState(focused, visible, doc === leaf, time);
    } else applyWindowState(doc, focused, visible, doc === leaf, time);
  }
}

function applyWindowState(document: Document, focused: boolean, visible: boolean, notifyFocus: boolean, time?: number): void {
  const state = documents.get(document)!;
  const view = state.view;
  const wasFocused = state.windowFocused !== false;
  const wasVisible = state.windowVisible !== false;
  state.windowFocused = focused;
  state.windowVisible = visible;
  if (wasFocused && !focused) state.inputWindowBlur?.();
  if (wasVisible !== visible) {
    dispatchTrustedEvent(document, new Event("visibilitychange", { bubbles: true }), time);
  }
  if (wasFocused === focused || view === null || !notifyFocus) return;
  const active = state.active;
  if (!focused) {
    if (active !== null) {
      dispatchTrustedEvent(active, new FocusEvent("blur", { composed: true }), time);
      dispatchTrustedEvent(active, new FocusEvent("focusout", { bubbles: true, composed: true }), time);
    }
    dispatchTrustedEvent(view as EventTarget, new FocusEvent("blur"), time);
  } else {
    dispatchTrustedEvent(view as EventTarget, new FocusEvent("focus"), time);
    if (state.active !== null && state.active === active) {
      dispatchTrustedEvent(active, new FocusEvent("focus", { composed: true }), time);
      dispatchTrustedEvent(active, new FocusEvent("focusin", { bubbles: true, composed: true }), time);
    }
  }
}

export function notePointerModality(document: Document): void {
  documents.get(document)!.keyboardModality = false;
}

/**
 * Focus the editing host a script selected in, without scrolling to it. As in
 * Chromium, only the document that has the page's focus moves it.
 */
export function focusSelectedHost(document: Document, host: HTMLElement): void {
  const state = documents.get(document)!;
  if (state.view === null || state.active === host) return;
  if (state.frames && focusedFrameDocument(ancestorsOfDocument(document)[0]) !== document) return;
  focus(document, host, true);
}

export function focusFromPointer(document: Document, target: Element | null, time: number): void {
  const path = elementChain(target);
  if (path.some(disabledControl)) return;
  let next: HTMLElement | null = null;
  for (const node of path) {
    if (!(node instanceof HTMLElement)) continue;
    if (delegatesFocus(node)) {
      // A click in a host that delegates focus keeps focus inside it, or
      // moves focus to its focus delegate.
      const active = documents.get(document)!.active;
      if (active !== null && shadowIncludingContains(node, active)) return;
      next = focusDelegate(node);
      if (next !== null) break;
    } else if (focusable(node)) {
      next = node;
      break;
    }
  }
  if (next !== null && textControl(next) && !selections.has(next)) moveCaret(next, next.value);
  focus(document, next, false, time);
}

export type PointerSelection = { control: TextControl; anchor: number };

function pointerTextOffset(control: TextControl, x: number, y: number): number | null {
  if (!control.isConnected || focusedElement(control.ownerDocument) !== control || disabledControl(control)) return null;
  try {
    const offset = nativeRead(control, 12, { x, y });
    return typeof offset === "number" ? offset : null;
  } catch {
    // Controls that lack laid-out text have no offset to select.
    return null;
  }
}

export function beginPointerSelection(document: Document, target: Element, x: number, y: number, extend: boolean): PointerSelection | null {
  const control = focusedElement(document);
  if (!textControl(control) || !control.contains(target) || isComposing(document)) return null;
  const offset = pointerTextOffset(control, x, y);
  if (offset === null) return null;
  const selection = selectionFor(control);
  const anchor = extend ? (selection.direction === "backward" ? selection.end : selection.start) : offset;
  setTextSelection(control, Math.min(anchor, offset), Math.max(anchor, offset), offset < anchor ? "backward" : "forward", extend);
  return { control, anchor };
}

export function updatePointerSelection({ control, anchor }: PointerSelection, x: number, y: number): void {
  const offset = pointerTextOffset(control, x, y);
  if (offset !== null) setTextSelection(control, Math.min(anchor, offset), Math.max(anchor, offset), offset < anchor ? "backward" : "forward");
}

export function noteKeyboardModality(document: Document): void {
  const state = documents.get(document)!;
  state.keyboardModality = true;
  if (state.active !== null && !state.focusVisible) {
    state.focusVisible = true;
    stateOn(state.active, ElementState.FocusVisible, true);
  }
}

/** A focus navigation scope owner: a shadow host, or a slot in a shadow tree. */
function scopeOwner(element: Element): boolean {
  return nodeState(element).shadow !== undefined ||
    implementsNode(element, HTMLSlotElement) && nodeState(rootOf(element)).host !== undefined;
}

/** Children in the flat tree, which is also how focus navigation scopes nest. */
function flatChildren(node: Node): readonly Node[] {
  const shadow = nodeState(node).shadow;
  if (shadow !== undefined) return childrenOf(shadow);
  if (implementsNode(node, HTMLSlotElement) && nodeState(rootOf(node)).host !== undefined) {
    const assigned = slotState(node).assigned;
    if (assigned.length !== 0) return assigned;
  }
  return childrenOf(node);
}

function flatTreeOrder(root: Node): Node[] {
  const order: Node[] = [];
  const pending = [...flatChildren(root)].reverse();
  while (pending.length !== 0) {
    const node = pending.pop()!;
    order.push(node);
    const child = implementsNode(node, Element) ? childDocument(node) : undefined;
    const children = flatChildren(child ?? node);
    for (let index = children.length - 1; index >= 0; index--) pending.push(children[index]);
  }
  return order;
}

function tabindexAttribute(element: Element): number | null {
  const attribute = element.getAttribute("tabindex")?.trim();
  return attribute && /^[+-]?\d/.test(attribute) ? Number.parseInt(attribute, 10) | 0 : null;
}

/**
 * HTML's flattened tabindex-ordered focus navigation scope: each scope is
 * ordered by tabindex on its own, and a scope owner's scope follows it.
 */
function navigationOrder(owner: Node, known: Map<Element, boolean>): HTMLElement[] {
  const candidates: { element: HTMLElement; index: number; stop: boolean; owns: boolean }[] = [];
  const pending = [...flatChildren(owner)].reverse();
  while (pending.length !== 0) {
    const node = pending.pop()!;
    if (!implementsNode(node, Element)) continue;
    const owns = scopeOwner(node);
    if (implementsNode(node, HTMLElement)) {
      const attribute = tabindexAttribute(node);
      const stop = (!implementsNode(node, HTMLDialogElement) || attribute !== null) && (attribute === null || attribute >= 0) && !delegatesFocus(node) && focusable(node, known);
      if ((stop || owns) && (attribute === null || attribute >= 0)) {
        candidates.push({ element: node, index: attribute ?? 0, stop, owns });
      }
    }
    if (owns) continue;
    const children = childrenOf(node);
    for (let index = children.length - 1; index >= 0; index--) pending.push(children[index]);
  }
  candidates.sort((a, b) => (a.index || Infinity) - (b.index || Infinity));
  const order: HTMLElement[] = [];
  for (const { element, stop, owns } of candidates) {
    if (stop) {
      const child = childDocument(element);
      const nested = child && navigationOrder(child, known);
      if (nested?.length) order.push(...nested);
      else order.push(element);
    }
    if (owns) order.push(...navigationOrder(element, known));
  }
  return order;
}

export function moveTabFocus(document: Document, backwards: boolean, time: number): void {
  const known = new Map<Element, boolean>();
  const root = ancestorsOfDocument(document)[0];
  const order = navigationOrder(root, known);
  const owner = documents.get(document)!.frameOwner;
  const previous = documents.get(document)!.active ?? owner ?? null;
  const radioGroups = new Map<string, Map<HTMLFormElement | Document, HTMLInputElement>>();
  for (const node of order) {
    if (!implementsNode(node, HTMLInputElement) || node.type !== "radio" || node.name === "") continue;
    let groups = radioGroups.get(node.name);
    if (groups === undefined) radioGroups.set(node.name, groups = new Map());
    const form = node.form ?? node.ownerDocument;
    const picked = groups.get(form);
    if (picked === undefined || node === previous || picked !== previous && (node.checked || backwards && !picked.checked)) {
      groups.set(form, node);
    }
  }
  const stops = order.filter(node => !implementsNode(node, HTMLInputElement) || node.type !== "radio" ||
    node.name === "" || radioGroups.get(node.name)!.get(node.form ?? node.ownerDocument) === node);
  const step = backwards ? -1 : 1;
  const index = previous === null ? -1 : stops.indexOf(previous);
  let next: HTMLElement | null;
  if (index < 0 && previous !== null) {
    const traversal = flatTreeOrder(root);
    const position = traversal.indexOf(previous);
    const natural = stops.filter(node => (tabindexAttribute(node) ?? 0) === 0);
    if (backwards) natural.reverse();
    next = natural.find(node => (traversal.indexOf(node) - position) * step > 0) ?? null;
    if (next === null && backwards) next = stops.filter(node => node.tabIndex > 0).at(-1) ?? null;
  } else {
    next = stops[index < 0 && backwards ? stops.length - 1 : index + step] ?? null;
  }
  const destination = next?.ownerDocument ?? root;
  const enter = documents.get(destination)!.frames?.tabFocus ?? tabFocus;
  enter(destination, next, time);
}

function tabFocus(document: Document, next: HTMLElement | null, time: number): void {
  if (next !== null && textControl(next)) setTextSelection(next, 0, next.value.length);
  noteKeyboardModality(document);
  focus(document, next, false, time);
}

export function reflect(prototype: object, fields: Record<string, string>, boolean = false): void {
  for (const [property, attribute] of Object.entries(fields)) {
    Object.defineProperty(prototype, property, {
      configurable: true, enumerable: true,
      get(this: Element) { return boolean ? this.hasAttribute(attribute) : this.getAttribute(attribute) ?? ""; },
      set: ceWrap(function (this: Element, value: unknown) {
        reflectAttribute(this, attribute, boolean ? Boolean(value) : String(value));
      }),
    });
  }
}

function reflectAttribute(element: Element, name: string, value: string | boolean): void {
  const previous = nodeState(element).attributes?.get(attributeKey(null, name));
  if (value === false) {
    if (previous !== undefined) eraseAttribute(element, previous);
  } else if (value !== true || previous === undefined) {
    writeAttribute(element, { name, localName: name, namespaceURI: null, prefix: null, value: value === true ? "" : value });
  }
}

// Set while oxreact-dom itself constructs an element, so the HTML element
// constructor steps apply only to script-defined custom element classes.
let internalElement = false;
let builtinInterfaces: Set<Function> | undefined;

function isBuiltinInterface(constructor: Function): boolean {
  builtinInterfaces ??= new Set<Function>([HTMLElement, HTMLUnknownElement, TemplateElement, ...htmlElementTypes.values()]);
  return builtinInterfaces.has(constructor);
}

export class HTMLElement extends Element {
  declare onclick: Handler;
  declare oninput: Handler;
  declare title: string;
  declare hidden: boolean;
  declare lang: string;
  declare dir: string;

  constructor(...args: ConstructorParameters<typeof Element>) {
    if (internalElement) {
      internalElement = false;
      super(...args);
      return;
    }
    const target = htmlElementConstructor(new.target, isBuiltinInterface, HTMLElement);
    if (nodes.has(target as HTMLElement)) return target as HTMLElement;
    const definition = target as CustomElementDefinition;
    const document = definition.document;
    const id = allocate(document);
    recordElement(document, id, definition.localName, HTML_NAMESPACE);
    super(definition.localName, HTML_NAMESPACE, id, document, null);
    // A NewTarget whose prototype is not an object leaves the ordinary-object fallback.
    if (Object.getPrototypeOf(this) === Object.prototype) Object.setPrototypeOf(this, HTMLElement.prototype);
    markCustom(this, definition);
  }

  get contentEditable(): string { return editingState(this); }
  set contentEditable(value: string) { setEditingState(this, value); }
  get isContentEditable(): boolean { return isEditable(this); }
  get inputMode(): string { return inputMode(this); }
  set inputMode(value: string) { this.setAttribute("inputmode", String(value)); }

  get innerText(): string {
    const bindings = documents.get(this.ownerDocument)!.bindings;
    return renderedInnerText(this, bindings === undefined ?
      (element, property) => element.style.getPropertyValue(property) :
      (element, property) => nativeRead(element, 4, { property, pseudo: null }) as string);
  }

  set innerText(value: string) {
    const lines = (value === null ? "" : String(value)).split(/\r\n?|\n/);
    const children: Node[] = [];
    for (const [index, line] of lines.entries()) {
      if (index !== 0) children.push(this.ownerDocument.createElement("br"));
      if (line !== "") children.push(this.ownerDocument.createTextNode(line));
    }
    this.replaceChildren(...children);
  }

  get tabIndex(): number {
    const attribute = this.getAttribute("tabindex")?.trim();
    if (attribute && /^[+-]?\d/.test(attribute)) return Number.parseInt(attribute, 10) | 0;
    return naturalTabIndex(this);
  }

  set tabIndex(value: number) { this.setAttribute("tabindex", String(value | 0)); }

  focus(options?: { preventScroll?: boolean }): void {
    let target: HTMLElement | null = this;
    if (delegatesFocus(this)) {
      const active = documents.get(this.ownerDocument)!.active;
      if (active !== null && shadowIncludingContains(this, active)) return;
      target = focusDelegate(this);
      if (target === null) return;
    }
    focus(this.ownerDocument, target, Boolean(options?.preventScroll));
  }

  blur(): void {
    const active = documents.get(this.ownerDocument)!.active;
    if (active !== null && retarget(active, this) === this) focus(this.ownerDocument, null, false);
  }

  click(): void {
    if (disabledControl(this) || clicking.has(this)) return;
    clicking.add(this);
    try {
      this.dispatchEvent(new PointerEvent("click", { bubbles: true, cancelable: true, composed: true, pointerId: -1 }));
    } finally {
      clicking.delete(this);
    }
  }

  override [eventActivation](event: MouseEvent): ((canceled: boolean) => void) | undefined {
    return activation(this, event);
  }

  [attributeChanged](name: string, _oldValue?: string | null): void {
    if (name === "popover" || name === "popovertarget") popoverHooks.attributeChanged(this, name);
    if (name === "contenteditable") {
      const parent = this.parentElement;
      updateEditability(this, parent !== null && !!nodeState(parent).editable);
      publishSelection(this.ownerDocument);
    }
    if (name === "href" && this.localName === "base") documents.get(this.ownerDocument)!.baseElements = true;
    if (name === "disabled" && (implementsNode(this, HTMLInputElement) || implementsNode(this, HTMLTextAreaElement) ||
      implementsNode(this, HTMLSelectElement) || implementsNode(this, HTMLOptionElement) || implementsNode(this, HTMLButtonElement) ||
      this.localName === "fieldset" || this.localName === "optgroup")) {
      stateOn(this, ElementState.Disabled, this.hasAttribute(name));
    }
    if (name === "readonly" && (implementsNode(this, HTMLInputElement) || implementsNode(this, HTMLTextAreaElement))) {
      stateOn(this, ElementState.ReadOnly, this.hasAttribute(name));
    }
  }
}
reflect(HTMLElement.prototype, { title: "title", lang: "lang", dir: "dir", accessKey: "accesskey" });
reflect(HTMLElement.prototype, { hidden: "hidden", draggable: "draggable" }, true);
// GlobalEventHandlers: HTML and SVG elements, documents and windows share them.
const globalEventHandlers = ["click", "dblclick", "input", "change", "toggle", "beforetoggle", "focus", "blur", "error", "load", "reset", "submit", "beforeinput",
  "focusin", "focusout", "select", "selectstart", "selectionchange", "search", "cancel", "copy", "cut", "paste", "compositionstart", "compositionupdate", "compositionend", "keydown", "keyup", "keypress", "wheel", "touchmove", "mousedown", "mouseup", "mousemove",
  "mouseover", "mouseout", "mouseenter", "mouseleave", "pointerdown", "pointerup", "pointermove", "pointercancel",
  "pointerover", "pointerout", "pointerenter", "pointerleave", "gotpointercapture", "lostpointercapture",
  "dragstart", "drag", "dragenter", "dragleave", "dragover", "drop", "dragend",
  "transitionrun", "transitionstart", "transitionend", "transitioncancel",
  "animationstart", "animationiteration", "animationend", "animationcancel"];
for (const name of [...globalEventHandlers, "slotchange"]) {
  reflectedEvent(HTMLElement.prototype, name);
}

export function formFor(element: HTMLElement): HTMLFormElement | null {
  const explicit = element.getAttribute("form");
  if (explicit !== null) {
    const form = element.isConnected && element.ownerDocument.getElementById(explicit);
    return implementsNode(form, HTMLFormElement) ? form : null;
  }
  for (let parent = element.parentElement; parent !== null; parent = parent.parentElement) {
    if (implementsNode(parent, HTMLFormElement)) return parent;
  }
  return null;
}

const selectionTypes = new Set(["text", "search", "url", "tel", "password"]);
type ControlSelection = { start: number; end: number; direction: "forward" | "backward" };
const selections = new WeakMap<TextControl, ControlSelection>();

function selectionFor(element: TextControl): ControlSelection {
  const { start, end, direction } = selections.get(element) ?? { start: 0, end: 0, direction: "forward" };
  return { start: Math.min(start, element.value.length), end: Math.min(end, element.value.length), direction };
}

function writeSelection(element: TextControl, selection: ControlSelection): void {
  journalFor(element)?.record(Opcode.SetSelection, nodeId(element), selection.start, selection.end,
    selection.direction === "backward" ? SELECTION_BACKWARD : 0);
}

function setTextSelection(element: TextControl, start: number, end: number, direction?: string, notify = true, preview = false): void {
  end = Math.min(end, element.value.length);
  start = Math.min(start, end);
  const next: ControlSelection = { start, end, direction: direction === "backward" ? "backward" : "forward" };
  const previous = selectionFor(element);
  selections.set(element, next);
  if (start === previous.start && end === previous.end && next.direction === previous.direction) return;
  const composition = compositions.get(element.ownerDocument);
  if (!preview && textControl(element) && !(composition?.control === element && composition.preview)) writeSelection(element, next);
  if (textControl(element)) textControlSelectionChanged(element, next);
  if (!notify) return;
  endHistoryGroup(element);
  queueDocumentTask(element.ownerDocument, () => dispatchTrustedEvent(element, new Event("select", { bubbles: true })));
}

/** Queues a task on the document's event loop, or a timer or microtask outside the engine. */
export function queueDocumentTask(document: Document, task: () => void): void {
  const host = documents.get(document)!.bindings;
  if (host !== undefined) host.postTask(task);
  else {
    type Timers = { setTimeout?: (callback: () => void, delay: number) => void };
    const view = document.defaultView as Timers | null;
    const timers = view?.setTimeout ? view : globalThis as Timers;
    if (timers.setTimeout) timers.setTimeout(task, 0);
    else Promise.resolve().then(task);
  }
}

function selectRange(element: TextControl, start: number, end: number, direction?: string): void {
  if (implementsNode(element, HTMLInputElement) && !selectionTypes.has(element.type)) {
    fail("InvalidStateError", "The input type does not support selection");
  }
  setTextSelection(element, start >>> 0, end >>> 0, direction);
}

function selectAll(element: TextControl): void {
  if (!textControl(element)) return;
  element.focus();
  setTextSelection(element, 0, element.value.length);
}

function moveCaret(element: TextControl, value: string): void {
  setTextSelection(element, value.length, value.length, undefined, false);
}

const inputTypes = new Set("button checkbox color date datetime-local email file hidden image month number password radio range reset search submit tel text time url week".split(" "));
const attrValueTypes = new Set(["button", "hidden", "image", "reset", "submit", "checkbox", "radio"]);

const userValue: unique symbol = sharedSymbol("document.userValue") as typeof userValue;
const userChecked: unique symbol = sharedSymbol("document.userChecked") as typeof userChecked;
const cloneInput: unique symbol = sharedSymbol("document.cloneInput") as typeof cloneInput;
const copiedInputState: unique symbol = sharedSymbol("document.copiedInputState") as typeof copiedInputState;
const resetControl: unique symbol = sharedSymbol("document.resetControl") as typeof resetControl;
const openFile: unique symbol = sharedSymbol("document.openFile") as typeof openFile;

export class HTMLInputElement extends HTMLElement {
  #value: string | null = null;
  #checked: boolean | null = null;
  #indeterminate = false;
  #files: FileList | null = null;
  #fileDialogPending = false;

  declare name: string;
  declare disabled: boolean;
  declare readOnly: boolean;
  declare accept: string;
  declare multiple: boolean;

  get form(): HTMLFormElement | null { return formFor(this); }

  get type(): string {
    const type = lowerAscii(this.getAttribute("type") ?? "text");
    return inputTypes.has(type) ? type : "text";
  }
  set type(value: string) { reflectAttribute(this, "type", String(value)); }

  get value(): string {
    const type = this.type;
    if (attrValueTypes.has(type)) return this.getAttribute("value") ?? (type === "radio" || type === "checkbox" ? "on" : "");
    if (type === "file") {
      const file = this.files?.item(0);
      return file == null ? "" : "C:\\fakepath\\" + file.name;
    }
    return this.#sanitize(this.#value ?? this.defaultValue);
  }

  set value(value: string) {
    value = value === null ? "" : String(value);
    const type = this.type;
    if (attrValueTypes.has(type)) { reflectAttribute(this, "value", value); return; }
    if (type === "file") {
      if (value !== "") fail("InvalidStateError", "File value can only be cleared");
      this.#files = null;
      return;
    }
    if (this[userValue](value)) editingHistory.delete(this);
  }

  get files(): FileList | null { return this.type === "file" ? this.#files ??= fileList() : null; }
  set files(files: FileList | null) {
    if (files !== null && !(files instanceof FileList)) throw new TypeError("Expected a FileList");
    if (this.type === "file" && files !== null) this.#files = files;
  }

  async [openFile](open: NonNullable<PlatformActions["open"]>): Promise<void> {
    if (this.#fileDialogPending) return;
    this.#fileDialogPending = true;
    try {
      const accept = this.accept.split(",").map(type => type.trim()).filter(Boolean);
      const multiple = this.multiple;
      const result = await open(accept, multiple);
      if (this.type !== "file") return;
      if (result === null || result.length === 0) {
        dispatchTrustedEvent(this, new Event("cancel", { bubbles: true }));
        return;
      }
      this.#files = fileList(multiple ? result : result.slice(0, 1));
      dispatchTrustedEvent(this, new Event("input", { bubbles: true, composed: true }));
      dispatchTrustedEvent(this, new Event("change", { bubbles: true }));
    } finally {
      this.#fileDialogPending = false;
    }
  }

  [userValue](value: string, preview = false): boolean {
    const previous = this.value;
    this.#value = this.#sanitize(value);
    if (previous === this.value) return false;
    if (!preview) {
      writeControlValue(this);
      moveCaret(this, this.value);
    }
    return true;
  }

  #sanitize(value: string): string {
    switch (this.type) {
      case "number":
        return /^-?(?:\d+(?:\.\d+)?|\.\d+)(?:[eE][+-]?\d+)?$/.test(value) && Number.isFinite(Number(value)) ? value : "";
      case "range": {
        const min = numericAttribute(this, "min") ?? 0;
        const max = Math.max(min, numericAttribute(this, "max") ?? 100);
        const number = htmlNumber(value) ?? (min / 2 + max / 2);
        return String(alignedInputNumber(this, number, 0));
      }
      case "color": return /^#[0-9a-f]{6}$/i.test(value) ? lowerAscii(value) : "#000000";
      case "email":
      case "url": return value.replace(/[\r\n]/g, "").trim();
      default: return value.replace(/[\r\n]/g, "");
    }
  }

  get defaultValue(): string { return this.getAttribute("value") ?? ""; }
  set defaultValue(value: string) { reflectAttribute(this, "value", String(value)); }

  get checked(): boolean { return this.#checked ?? this.defaultChecked; }
  set checked(value: boolean) { this[userChecked](Boolean(value)); }

  [userChecked](value: boolean): void {
    const previous = this.checked;
    this.#checked = value;
    if (previous !== this.checked) stateOn(this, ElementState.Checked, this.checked);
    this.syncRadioGroup();
  }

  get defaultChecked(): boolean { return this.hasAttribute("checked"); }
  set defaultChecked(value: boolean) { reflectAttribute(this, "checked", Boolean(value)); }

  get indeterminate(): boolean { return this.#indeterminate; }
  set indeterminate(value: boolean) {
    this.#indeterminate = Boolean(value);
    stateOn(this, ElementState.Indeterminate, this.#indeterminate);
  }

  [cloneInput](copy: HTMLInputElement): void {
    // The copy can belong to a different realm's HTMLInputElement class.
    copy[copiedInputState](this.#value, this.#checked);
  }

  [copiedInputState](value: string | null, checked: boolean | null): void {
    this.#value = value;
    this.#checked = checked;
    if (value !== null) writeValue(this, this.value);
    if (checked !== null) stateOn(this, ElementState.Checked, this.checked);
  }

  [resetControl](): void {
    this.#value = null;
    this.#checked = null;
    this.#files = null;
    writeValue(this, this.value);
    stateOn(this, ElementState.Checked, this.checked);
    this.syncRadioGroup();
  }

  *radioGroup(): IterableIterator<HTMLInputElement> {
    if (this.type !== "radio" || this.name === "") return;
    const form = this.form;
    for (const sibling of descendants(this.getRootNode())) {
      if (sibling !== this && implementsNode(sibling, HTMLInputElement) && sibling.type === "radio" &&
          sibling.name === this.name && sibling.form === form) yield sibling;
    }
  }

  syncRadioGroup(): void {
    if (!this.checked) return;
    for (const sibling of this.radioGroup()) {
      if (sibling.checked) {
        sibling.#checked = false;
        stateOn(sibling, ElementState.Checked, false);
      }
    }
  }

  override [attributeChanged](name: string, oldValue: string | null = null): void {
    super[attributeChanged](name);
    if (name === "type" && this.type !== "file") this.#files = null;
    if (name === "checked" && this.#checked === null) {
      stateOn(this, ElementState.Checked, this.checked);
      this.syncRadioGroup();
    } else if (name === "value" && this.#value === null || name === "type") {
      if (name === "type" && oldValue !== null && attrValueTypes.has(oldValue) && !attrValueTypes.has(this.type)) this.#value = null;
      writeValue(this, this.value);
      this.syncRadioGroup();
    } else if (name === "name" || name === "form") {
      this.syncRadioGroup();
    }
  }

  get selectionStart(): number | null { return selectionTypes.has(this.type) ? selectionFor(this).start : null; }
  set selectionStart(value: number | null) {
    const start = (value ?? 0) >>> 0;
    this.setSelectionRange(start, Math.max(start, this.selectionEnd ?? 0), this.selectionDirection ?? undefined);
  }
  get selectionEnd(): number | null { return selectionTypes.has(this.type) ? selectionFor(this).end : null; }
  set selectionEnd(value: number | null) { this.setSelectionRange(this.selectionStart ?? 0, value ?? 0, this.selectionDirection ?? undefined); }
  get selectionDirection(): string | null { return selectionTypes.has(this.type) ? selectionFor(this).direction : null; }
  set selectionDirection(value: string | null) { this.setSelectionRange(this.selectionStart ?? 0, this.selectionEnd ?? 0, value ?? ""); }
  setSelectionRange(start: number, end: number, direction?: string): void {
    if (arguments.length < 2) throw new TypeError("setSelectionRange requires start and end");
    selectRange(this, start, end, direction);
  }
  select(): void { selectAll(this); }
}
reflect(HTMLInputElement.prototype, { name: "name", placeholder: "placeholder", min: "min", max: "max", step: "step", accept: "accept", autoComplete: "autocomplete" });
reflect(HTMLInputElement.prototype, { disabled: "disabled", readOnly: "readonly", required: "required", multiple: "multiple", autofocus: "autofocus" }, true);

export class HTMLTextAreaElement extends HTMLElement {
  #value: string | null = null;
  declare name: string;
  declare disabled: boolean;
  declare readOnly: boolean;
  get form(): HTMLFormElement | null { return formFor(this); }
  get type(): string { return "textarea"; }
  get value(): string { return this.#value ?? this.defaultValue.replace(/\r\n?/g, "\n"); }
  set value(value: string) { if (this[userValue](String(value ?? ""))) editingHistory.delete(this); }

  [userValue](value: string, preview = false): boolean {
    const previous = this.value;
    this.#value = value.replace(/\r\n?/g, "\n");
    if (previous === this.value) return false;
    if (!preview) {
      writeControlValue(this);
      moveCaret(this, this.value);
    }
    return true;
  }

  get defaultValue(): string { return this.textContent ?? ""; }
  set defaultValue(value: string) { this.textContent = String(value); }
  get selectionStart(): number { return selectionFor(this).start; }
  set selectionStart(value: number) {
    const start = value >>> 0;
    this.setSelectionRange(start, Math.max(start, this.selectionEnd), this.selectionDirection);
  }
  get selectionEnd(): number { return selectionFor(this).end; }
  set selectionEnd(value: number) { this.setSelectionRange(this.selectionStart, value, this.selectionDirection); }
  get selectionDirection(): string { return selectionFor(this).direction; }
  set selectionDirection(value: string) { this.setSelectionRange(this.selectionStart, this.selectionEnd, value); }
  setSelectionRange(start: number, end: number, direction?: string): void {
    if (arguments.length < 2) throw new TypeError("setSelectionRange requires start and end");
    selectRange(this, start, end, direction);
  }
  select(): void { selectAll(this); }
  [resetControl](): void { this.#value = null; writeValue(this, this.value); }
}
reflect(HTMLTextAreaElement.prototype, { name: "name", placeholder: "placeholder", wrap: "wrap", autoComplete: "autocomplete" });
reflect(HTMLTextAreaElement.prototype, { disabled: "disabled", readOnly: "readonly", required: "required", autofocus: "autofocus" }, true);

function selectFor(option: HTMLOptionElement): HTMLSelectElement | null {
  const parent = option.parentElement;
  return implementsNode(parent, HTMLSelectElement) ? parent :
    parent?.localName === "optgroup" && implementsNode(parent.parentElement, HTMLSelectElement) ? parent.parentElement : null;
}

const selectionState: unique symbol = sharedSymbol("document.selectionState") as typeof selectionState;
const resetOption: unique symbol = sharedSymbol("document.resetOption") as typeof resetOption;

export class HTMLOptionElement extends HTMLElement {
  #selected: boolean | null = null;
  declare disabled: boolean;

  get form(): HTMLFormElement | null { return selectFor(this)?.form ?? null; }
  get value(): string { return this.getAttribute("value") ?? this.text; }
  set value(value: string) { this.setAttribute("value", value); }
  get text(): string { return (this.textContent ?? "").replace(/[\t\n\f\r ]+/g, " ").trim(); }
  set text(value: string) { this.textContent = String(value); }
  get label(): string { return this.getAttribute("label") ?? this.text; }
  set label(value: string) { this.setAttribute("label", value); }
  get defaultSelected(): boolean { return this.hasAttribute("selected"); }
  set defaultSelected(value: boolean) { this.toggleAttribute("selected", Boolean(value)); }
  get selected(): boolean { return this.#selected ?? this.defaultSelected; }
  set selected(value: boolean) {
    this[selectionState](Boolean(value));
    selectFor(this)?.updateSelection(this.selected ? this : undefined);
  }

  [selectionState](selected: boolean): void {
    const previous = this.selected;
    this.#selected = selected;
    if (previous !== selected) stateOn(this, ElementState.Selected, selected);
  }

  [resetOption](): void {
    this.#selected = null;
    stateOn(this, ElementState.Selected, this.selected);
  }

  override [attributeChanged](name: string, _oldValue?: string | null): void {
    super[attributeChanged](name);
    if (name === "selected" && this.#selected === null) {
      stateOn(this, ElementState.Selected, this.selected);
      selectFor(this)?.updateSelection(this.selected ? this : undefined);
    }
  }
}
reflect(HTMLOptionElement.prototype, { disabled: "disabled" }, true);

export class HTMLSelectElement extends HTMLElement {
  #options = new NodeList(() => [...descendants(this)].filter(
    (option): option is HTMLOptionElement => implementsNode(option, HTMLOptionElement) && selectFor(option) === this,
  ));
  declare name: string;
  declare disabled: boolean;
  declare multiple: boolean;

  get form(): HTMLFormElement | null { return formFor(this); }
  get options(): NodeList<HTMLOptionElement> { return this.#options; }
  get length(): number { return this.#options.length; }
  get type(): string { return this.multiple ? "select-multiple" : "select-one"; }
  get size(): number { return Math.max(0, Number.parseInt(this.getAttribute("size") ?? "", 10) | 0); }
  set size(value: number) { this.setAttribute("size", String(value >>> 0)); }

  get selectedIndex(): number { return [...this.options].findIndex(option => option.selected); }
  set selectedIndex(value: number) {
    const target = this.options.item(value | 0);
    for (const option of this.options) option[selectionState](option === target);
    writeValue(this, target?.value ?? "");
  }

  get value(): string { return this.options.item(this.selectedIndex)?.value ?? ""; }
  set value(value: string) {
    value = String(value);
    this.selectedIndex = [...this.options].findIndex(option => option.value === value);
  }

  updateSelection(preferred?: HTMLOptionElement): void {
    if (this.multiple) return;
    const options = [...this.options];
    const selected = preferred ?? options.findLast(option => option.selected);
    const target = selected ?? (this.size <= 1 ? options.find(option => !option.disabled && !option.parentElement?.hasAttribute("disabled")) : undefined);
    for (const option of options) if (option.selected !== (option === target)) option[selectionState](option === target);
  }

  override [attributeChanged](name: string, _oldValue?: string | null): void {
    super[attributeChanged](name);
    if (name === "size" || name === "multiple") this.updateSelection();
  }

  [resetControl](): void {
    for (const option of this.options) option[resetOption]();
    this.updateSelection();
    writeValue(this, this.value);
  }
}
reflect(HTMLSelectElement.prototype, { name: "name", autoComplete: "autocomplete" });
reflect(HTMLSelectElement.prototype, { disabled: "disabled", multiple: "multiple", required: "required", autofocus: "autofocus" }, true);

function leaveModal(dialog: HTMLDialogElement): void {
  const stack = documents.get(dialog.ownerDocument)?.modalDialogs;
  if (!stack) return;
  const index = stack.indexOf(dialog);
  if (index < 0) return;
  stack.splice(index, 1);
  stateOn(dialog, ElementState.Modal | ElementState.TopmostModal, false);
  const top = stack.at(-1);
  if (index === stack.length && top) stateOn(top, ElementState.TopmostModal, true);
}

export function dismissModal(document: Document, time: number): boolean {
  const top = documents.get(document)?.modalDialogs?.at(-1);
  if (!top?.open || top.getAttribute("closedby") === "none") return false;
  if (dispatchTrustedEvent(top, new Event("cancel", { cancelable: true }), time)) top.close();
  return true;
}

export class HTMLDialogElement extends HTMLElement {
  declare open: boolean;
  returnValue = "";
  #previous: Element | null = null;

  #show(modal: boolean): void {
    const state = documents.get(this.ownerDocument)!;
    if (this.open) {
      if (!!state.modalDialogs?.includes(this) !== modal) fail("InvalidStateError", "The dialog is already open");
      return;
    }
    if (modal && !this.isConnected) fail("InvalidStateError", "A modal dialog must be connected");
    popoverHooks.dialogOpening(this, modal);
    this.#previous = focusedElement(this.ownerDocument);
    this.open = true;
    if (modal) {
      const stack = state.modalDialogs ??= [];
      leaveModal(this);
      const previous = stack.at(-1);
      if (previous) stateOn(previous, ElementState.TopmostModal, false);
      stack.push(this);
      stateOn(this, ElementState.Modal | ElementState.TopmostModal, true);
    }
    const candidates = flatTreeOrder(this).filter((node): node is HTMLElement =>
      implementsNode(node, HTMLElement) && focusable(node));
    (this.hasAttribute("autofocus") ? this : candidates.find(n => n.hasAttribute("autofocus")) ?? candidates[0] ?? this).focus();
  }

  show(): void { this.#show(false); }
  showModal(): void { this.#show(true); }
  close(value?: string): void {
    if (!this.open) return;
    const active = focusedElement(this.ownerDocument);
    const restore = active && flatTreeContains(this, active);
    leaveModal(this);
    this.open = false;
    if (value !== undefined) this.returnValue = String(value);
    if (restore && implementsNode(this.#previous, HTMLElement)) this.#previous.focus();
    this.#previous = null;
    queueDocumentTask(this.ownerDocument, () => dispatchTrustedEvent(this, new Event("close")));
  }

}
reflect(HTMLDialogElement.prototype, { open: "open" }, true);

export class HTMLButtonElement extends HTMLElement {
  declare disabled: boolean;
  get form(): HTMLFormElement | null { return formFor(this); }
  get type(): string {
    const type = lowerAscii(this.getAttribute("type") ?? "");
    return type === "button" || type === "reset" ? type : "submit";
  }
  set type(value: string) { this.setAttribute("type", value); }
}
reflect(HTMLButtonElement.prototype, { name: "name", value: "value" });
reflect(HTMLButtonElement.prototype, { disabled: "disabled", autofocus: "autofocus" }, true);

type FormControl = HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement | HTMLButtonElement;

function associatedControls(form: HTMLFormElement): FormControl[] {
  return [...descendants(form.getRootNode())].filter((node): node is FormControl =>
    implementsNode(node, Element) && formControl(node) && node.form === form);
}

export class RadioNodeList extends NodeList<FormControl> {
  get value(): string {
    for (const item of this) if (implementsNode(item, HTMLInputElement) && item.type === "radio" && item.checked) return item.value;
    return "";
  }
  set value(value: string) {
    value = String(value);
    for (const item of this) if (implementsNode(item, HTMLInputElement) && item.type === "radio" && item.value === value) {
      item.checked = true;
      return;
    }
  }
}

export class HTMLFormControlsCollection extends HTMLCollection<FormControl, FormControl | RadioNodeList> {
  constructor(token: symbol, form: HTMLFormElement) {
    if (token !== formControlsToken) throw new TypeError("Illegal constructor");
    const controls = () => associatedControls(form).filter(
      control => !(implementsNode(control, HTMLInputElement) && control.type === "image"));
    super(controls, name => {
      const matches = () => controls().filter(control => control.id === name || getFormName(control) === name);
      const entries = name ? matches() : [];
      return entries.length > 1 ? new RadioNodeList(matches) : entries[0];
    });
  }
}

const formControlsToken = Symbol("HTMLFormControlsCollection constructor");
const formCollections = new WeakMap<HTMLFormElement, HTMLFormControlsCollection>();
function formElements(form: HTMLFormElement): HTMLFormControlsCollection {
  let list = formCollections.get(form);
  if (list === undefined) {
    list = new HTMLFormControlsCollection(formControlsToken, form);
    formCollections.set(form, list);
  }
  return list;
}

function getFormName(control: FormControl): string { return control.getAttribute("name") ?? ""; }

export function formDataEntries(form: HTMLFormElement, submitter: HTMLInputElement | HTMLButtonElement | null,
                                emptyFile: () => DOMFile): [string, string | DOMFile][] {
  if (submitter !== null) {
    if (!isSubmitter(submitter)) throw new TypeError("Expected a submit button");
    if (submitter.form !== form) fail("NotFoundError", "The submitter belongs to a different form");
  }
  const entries: [string, string | DOMFile][] = [];
  for (const control of associatedControls(form)) {
    if (disabledControl(control)) continue;
    const name = getFormName(control);
    if (implementsNode(control, HTMLInputElement) && control.type === "image") {
      if (control === submitter) entries.push([name ? name + ".x" : "x", "0"], [name ? name + ".y" : "y", "0"]);
      continue;
    }
    if (name === "") continue;
    if (control.localName === "button") {
      if (control === submitter) entries.push([name, control.getAttribute("value") ?? ""]);
    } else if (implementsNode(control, HTMLInputElement)) {
      if (["button", "reset", "submit"].includes(control.type) && control !== submitter) continue;
      if (["checkbox", "radio"].includes(control.type) && !control.checked) continue;
      if (control.type === "file") {
        const files = control.files!;
        if (files.length === 0) entries.push([name, emptyFile()]);
        else for (const file of files) entries.push([name, file]);
      } else entries.push([name, control.value]);
    } else if (implementsNode(control, HTMLSelectElement)) {
      for (const option of control.options) {
        if (option.selected && !option.disabled &&
            !(option.parentElement?.localName === "optgroup" && option.parentElement.hasAttribute("disabled"))) {
          entries.push([name, option.value]);
        }
      }
    } else if (implementsNode(control, HTMLTextAreaElement)) entries.push([name, control.value]);
  }
  return entries;
}

export class HTMLFormElement extends HTMLElement {
  constructor(localName: string, namespace: string | null, id: number, owner: Document, prefix?: string | null) {
    super(localName, namespace, id, owner, prefix, (node, name) => formElements(node as HTMLFormElement).namedItem(name));
  }
  get elements(): HTMLFormControlsCollection { return formElements(this); }
  get length(): number { return formElements(this).length; }

  requestSubmit(submitter?: HTMLButtonElement | HTMLInputElement): void {
    if (submitter !== undefined) {
      if (!isSubmitter(submitter)) throw new TypeError("Expected a submit button");
      if (submitter.form !== this) fail("NotFoundError", "The submitter belongs to a different form");
    }
    submitForm(this, submitter ?? null);
  }

  reset(): void {
    if (!dispatchTrustedEvent(this, new Event("reset", { bubbles: true, cancelable: true }))) return;
    for (const node of descendants(this.getRootNode())) {
      if ((implementsNode(node, HTMLInputElement) || implementsNode(node, HTMLTextAreaElement) ||
          implementsNode(node, HTMLSelectElement)) && node.form === this) node[resetControl]();
    }
  }

  get method(): string {
    const method = lowerAscii(this.getAttribute("method") ?? "");
    return method === "post" || method === "dialog" ? method : "get";
  }
  set method(value: string) { this.setAttribute("method", value); }
}
reflect(HTMLFormElement.prototype, { name: "name", target: "target", action: "action" });

export class HTMLLabelElement extends HTMLElement {
  declare htmlFor: string;

  get control(): HTMLElement | null {
    const explicit = this.getAttribute("for");
    const root = this.getRootNode();
    if (explicit !== null) {
      const control = byId(root, explicit);
      return control !== null && labelable(control) ? control : null;
    }
    for (const descendant of descendants(this)) {
      if (implementsNode(descendant, Element) && labelable(descendant)) return descendant;
    }
    return null;
  }

  get form(): HTMLFormElement | null {
    const control = this.control;
    return control === null ? null : formFor(control);
  }
}
reflect(HTMLLabelElement.prototype, { htmlFor: "for" });

function labelable(element: Element): element is HTMLElement {
  return formControl(element) ? !(implementsNode(element, HTMLInputElement) && element.type === "hidden") :
    element instanceof HTMLElement && ["meter", "output", "progress"].includes(element.localName);
}

function isSubmitter(element: unknown): element is HTMLButtonElement | HTMLInputElement {
  return implementsNode(element, HTMLButtonElement) && element.type === "submit" ||
    implementsNode(element, HTMLInputElement) && (element.type === "submit" || element.type === "image");
}

function submitForm(form: HTMLFormElement, submitter: HTMLElement | null, time?: number): void {
  dispatchTrustedEvent(form, new SubmitEvent("submit", { bubbles: true, cancelable: true, submitter }), time);
}

function toggling(input: HTMLInputElement, event: MouseEvent): (canceled: boolean) => void {
  const radio = input.type === "radio";
  const checked = input.checked;
  const indeterminate = input.indeterminate;
  const previous = radio ? [...input.radioGroup()].find(node => node.checked) : undefined;
  if (!radio || !checked) input[userChecked](radio || !checked);
  if (!radio && indeterminate) input.indeterminate = false;
  return canceled => {
    if (canceled) {
      if (!radio || !checked) input[userChecked](checked);
      if (previous !== undefined && [...input.radioGroup()].includes(previous)) previous[userChecked](true);
      if (!radio && input.indeterminate !== indeterminate) input.indeterminate = indeterminate;
    } else if ((!radio || !checked) && input.isConnected) {
      dispatchTrustedEvent(input, new Event("input", { bubbles: true, composed: true }), event.timeStamp);
      dispatchTrustedEvent(input, new Event("change", { bubbles: true }), event.timeStamp);
    }
  };
}

export function detailsForSummary(element: Element): Element | null {
  const parent = element.parentElement;
  return element.namespaceURI === HTML_NAMESPACE && element.localName === "summary" && parent?.localName === "details" &&
    [...parent.children].find(child => child.namespaceURI === HTML_NAMESPACE && child.localName === "summary") === element ? parent : null;
}

function activation(element: HTMLElement, event: MouseEvent): ((canceled: boolean) => void) | undefined {
  if (disabledControl(element)) return () => {};
  const invoker = popoverHooks.invoker(element);
  if (invoker !== undefined) return invoker;
  if (implementsNode(element, HTMLInputElement) && (element.type === "checkbox" || element.type === "radio")) {
    return toggling(element, event);
  }
  const details = detailsForSummary(element);
  if (details) return canceled => {
    if (!canceled && detailsForSummary(element) === details) details.toggleAttribute("open");
  };
  const platform = documents.get(element.ownerDocument)?.platform;
  if (implementsNode(element, HTMLInputElement) && element.type === "file" && platform?.open !== undefined) {
    const open = platform.open;
    return canceled => { if (!canceled) void element[openFile](open).catch(platform.report); };
  }
  if (implementsNode(element, HTMLAnchorElement) && element.hasAttribute("href")) {
    return canceled => {
      if (canceled || !element.hasAttribute("href")) return;
      const url = element.href;
      const name = element.getAttribute("download");
      if (name !== null && url.startsWith("blob:")) platform?.save?.(url, name);
      else documents.get(element.ownerDocument)!.navigateLink?.(url, element.getAttribute("target") ?? "", element.getAttribute("rel") ?? "");
    };
  }
  if (isSubmitter(element)) {
    return canceled => { if (!canceled && element.form !== null) submitForm(element.form, element, event.timeStamp); };
  }
  if ((implementsNode(element, HTMLButtonElement) || implementsNode(element, HTMLInputElement)) && element.type === "reset") {
    return canceled => { if (!canceled) element.form?.reset(); };
  }
  if (implementsNode(element, HTMLLabelElement)) {
    const target = event.target;
    for (let child = implementsNode(target, Node) ? target : null; child !== null && child !== element; child = child.parentNode) {
      if (implementsNode(child, Element) && (labelable(child) || implementsNode(child, HTMLAnchorElement) ||
          child.hasAttribute("contenteditable"))) return undefined;
    }
    return canceled => {
      const control = element.control;
      if (canceled || control === null || disabledControl(control)) return;
      const document = element.ownerDocument;
      if (event.isTrusted && focusable(control)) focusFromPointer(document, control, event.timeStamp);
      const click = new PointerEvent("click", {
        bubbles: true, cancelable: true, composed: true, view: document.defaultView, pointerId: -1,
        detail: event.detail, clientX: event.clientX, clientY: event.clientY, button: event.button,
        ctrlKey: event.ctrlKey, shiftKey: event.shiftKey, altKey: event.altKey, metaKey: event.metaKey,
      });
      // A label click forwards activation to its control. For wrapped controls,
      // the interactive-descendant check above excludes a second forward.
      if (event.isTrusted) dispatchTrustedEvent(control, click, event.timeStamp);
      else control.dispatchEvent(click);
    };
  }
  return undefined;
}

function keyClick(element: HTMLElement, time: number): void {
  dispatchTrustedEvent(element, new PointerEvent("click", {
    bubbles: true, cancelable: true, composed: true, pointerId: -1, view: element.ownerDocument.defaultView,
  }), time);
}

function implicitSubmit(element: HTMLInputElement, time: number): void {
  const form = element.form;
  if (form === null) return;
  const controls = [...descendants(form.getRootNode())];
  const submitter = controls.find((node): node is HTMLButtonElement | HTMLInputElement =>
    isSubmitter(node) && node.form === form);
  if (submitter !== undefined) {
    if (!disabledControl(submitter)) keyClick(submitter, time);
  } else if (!controls.some(node => implementsNode(node, HTMLInputElement) && node !== element &&
      node.form === form && editableInputTypes.has(node.type))) {
    submitForm(form, null, time);
  }
}

function previousCharacter(value: string, index: number): number {
  const before = value.charCodeAt(index - 1);
  const preceding = value.charCodeAt(index - 2);
  return Math.max(0, index - (before >= 0xdc00 && before <= 0xdfff && preceding >= 0xd800 && preceding <= 0xdbff ? 2 : 1));
}

function nextCharacter(value: string, index: number): number {
  return Math.min(value.length, index + ((value.codePointAt(index) ?? 0) > 0xffff ? 2 : 1));
}

type Composition = {
  control: TextControl; start: number; end: number; value: string; committed: string;
  text: string; updated: boolean; preview: boolean;
};
const compositions = new WeakMap<Document, Composition>();

function writePreedit(control: TextControl, text: string, cursor: number): void {
  journalFor(control)?.record(Opcode.SetPreedit, nodeId(control), text, cursor);
}

function writeControlValue(control: TextControl): void {
  const composition = compositions.get(control.ownerDocument);
  if (composition?.control === control && textControl(control)) {
    if (composition.preview) writePreedit(control, "", 0);
    composition.preview = false;
    composition.committed = control.value;
  }
  writeValue(control, control.value);
}

function fireComposition(control: TextControl, type: string, data: string, time?: number): void {
  dispatchTrustedEvent(control, new CompositionEvent(type, {
    data, bubbles: true, cancelable: true, composed: true, view: control.ownerDocument.defaultView,
  }), time);
}

function finishComposition(document: Document, time?: number): void {
  const current = compositions.get(document);
  if (current === undefined) return;
  compositions.delete(document);
  const { control } = current;
  if (current.updated && textControl(control)) {
    if (current.preview) writePreedit(control, "", 0);
    if (control.value !== current.committed) writeValue(control, control.value);
    writeSelection(control, selectionFor(control));
  }
  if (control.isConnected) fireComposition(control, "compositionend", current.text, time);
}

export function isComposing(document: Document): boolean {
  return compositions.has(document);
}

function editable(control: TextControl): boolean {
  return control.isConnected && focusedElement(control.ownerDocument) === control && !control.readOnly && !disabledControl(control);
}

function beginComposition(control: TextControl, time: number): Composition {
  const { start, end } = selectionFor(control);
  const value = control.value;
  const session = { control, start, end, value, committed: value, text: "", updated: false, preview: false };
  compositions.set(control.ownerDocument, session);
  fireComposition(control, "compositionstart", session.value.slice(start, end), time);
  return session;
}

function textBeforeInput(control: TextControl, type: string, data: string | null, composing: boolean, time: number): boolean {
  return dispatchTrustedEvent(control, new InputEvent("beforeinput", {
    inputType: type, data, isComposing: composing, bubbles: true, composed: true, cancelable: !composing,
  }), time);
}

function textInput(control: TextControl, type: string, data: string | null, composing: boolean, time: number): void {
  dispatchTrustedEvent(control, new InputEvent("input", {
    inputType: type, data, isComposing: composing, bubbles: true, composed: true,
  }), time);
}

function replaceText(control: TextControl, from: number, to: number, replacement: string, preview = false): boolean {
  const value = control.value;
  return control[userValue](value.slice(0, from) + replacement + value.slice(to), preview);
}

function updateComposition(session: Composition, text: string, selection: readonly [number, number] | null, time: number): void {
  const { control, start, end } = session;
  const document = control.ownerDocument;
  if (compositions.get(document) !== session || !editable(control)) return;
  if (control.value !== session.value) {
    // A controlled component can replace the value during input. Its new
    // text takes ownership of the range, so there is no stale span to edit.
    finishComposition(document, time);
    return;
  }
  if (session.updated) setTextSelection(control, start, end, undefined, false, true);
  fireComposition(control, "compositionupdate", text, time);
  if (compositions.get(document) !== session || !editable(control)) return;
  textBeforeInput(control, "insertCompositionText", text, true, time);
  if (compositions.get(document) !== session || !editable(control)) return;
  if (control.value !== session.value) {
    finishComposition(document, time);
    return;
  }
  replaceText(control, start, end, text, true);
  const length = Math.max(0, control.value.length - (session.value.length - (end - start)));
  const [anchor, caret] = selection ?? [length, length];
  setTextSelection(control, start + Math.min(anchor, caret, length),
    start + Math.min(Math.max(anchor, caret), length), anchor > caret ? "backward" : "forward", false, true);
  if (!session.updated) writeSelection(control, { start, end, direction: "forward" });
  writePreedit(control, control.value.slice(start, start + length), Math.min(caret, length));
  session.preview = length !== 0;
  session.end = start + length;
  session.value = control.value;
  session.text = text;
  session.updated = true;
  textInput(control, "insertCompositionText", text === "" ? null : text, true, time);
}

export type ImeKind = "start" | "update" | "commit" | "end";

export function inputComposition(document: Document, target: number, kind: ImeKind,
  text: string, selection: readonly [number, number] | null, time: number): boolean {
  const control = focusedElement(document);
  if (target !== 0 && (control === null || nodeId(control) !== target)) return false;
  let session = compositions.get(document);
  if (session !== undefined && session.control !== control) return false;
  if (!textControl(control) || !editable(control)) {
    finishComposition(document, time);
    return false;
  }
  if (kind === "end") {
    if (session?.updated && session.text !== "") updateComposition(session, "", null, time);
    finishComposition(document, time);
    return false;
  }
  if (kind === "start") {
    if (session === undefined) beginComposition(control, time);
    return false;
  }
  if (kind === "update") {
    if (text === "" && session === undefined) return false;
    session ??= beginComposition(control, time);
    updateComposition(session, text, selection, time);
    return false;
  }
  if (session !== undefined) {
    updateComposition(session, text, null, time);
    finishComposition(document, time);
    return false;
  }
  // An IME can commit without establishing preedit, for example when a
  // single candidate was accepted immediately.
  if (text === "") return false;
  return editText(control, selectionFor(control), text, "insertText", time);
}

type EditState = { value: string; selection: ControlSelection };
type HistoryEntry = { before: EditState; after: EditState; type: string; time: number };
type EditHistory = { undo: HistoryEntry[]; redo: HistoryEntry[]; grouping: boolean };
const editingHistory = new WeakMap<TextControl, EditHistory>();

function editState(control: TextControl): EditState {
  return { value: control.value, selection: selectionFor(control) };
}

function endHistoryGroup(control: TextControl): void {
  const history = editingHistory.get(control);
  if (history !== undefined) history.grouping = false;
}

function rememberEdit(control: TextControl, before: EditState, type: string, time: number): void {
  let history = editingHistory.get(control);
  if (history === undefined) {
    history = { undo: [], redo: [], grouping: false };
    editingHistory.set(control, history);
  }
  const after = editState(control);
  const prior = history.undo.at(-1);
  const groupable = ["insertText", "deleteContentBackward", "deleteContentForward"].includes(type) &&
    before.selection.start === before.selection.end;
  if (history.grouping && groupable && prior?.type === type && prior.after.value === before.value &&
      prior.after.selection.end === before.selection.end && time - prior.time <= 1000) {
    prior.after = after;
    prior.time = time;
  } else {
    history.undo.push({ before, after, type, time });
    if (history.undo.length > 100) history.undo.shift();
  }
  history.grouping = groupable;
  history.redo.length = 0;
}

function applyEditHistory(control: TextControl, redo: boolean, time: number): boolean {
  if (!editable(control)) return false;
  const history = editingHistory.get(control);
  if (history === undefined) return false;
  const from = redo ? history.redo : history.undo;
  const to = redo ? history.undo : history.redo;
  const entry = from.at(-1);
  if (entry === undefined) return false;
  const type = redo ? "historyRedo" : "historyUndo";
  const value = control.value;
  if (!textBeforeInput(control, type, null, false, time)) return true;
  if (!editable(control) || control.value !== value) return false;
  const state = redo ? entry.after : entry.before;
  from.pop();
  to.push(entry);
  history.grouping = false;
  control[userValue](state.value);
  const { start, end, direction } = state.selection;
  setTextSelection(control, start, end, direction, false);
  textInput(control, type, null, false, time);
  return false;
}

/**
 * Pasted text as a field takes it: a textarea ends its lines with a line
 * feed, and an input turns them into spaces, dropping those at the end.
 */
function pastedText(control: TextControl, text: string): string {
  return implementsNode(control, HTMLTextAreaElement) ? text.replace(/\r\n?/g, "\n") :
    text.replace(/[\r\n]+$/, "").replace(/\r\n?|\n/g, " ");
}

function editText(control: TextControl, range: { start: number; end: number }, data: string | null, inputType: string, time: number): boolean {
  const before = editState(control);
  const value = before.value;
  const { start, end } = range;
  const length = control.getAttribute("maxlength")?.trim().match(/^\d+/)?.[0];
  // beforeinput reports a paste as the clipboard has it, input as it entered.
  const inserted = data !== null && inputType === "insertFromPaste" ? pastedText(control, data) : data;
  if (inserted !== null && length !== undefined && value.length - (end - start) + inserted.length > Number(length)) return false;
  const inputData = inputType === "insertText" || inputType === "insertFromPaste" ? data : null;
  if (!textBeforeInput(control, inputType, inputData, false, time)) return true;
  if (!editable(control) || control.value !== value) return false;
  const replacement = inserted ?? "";
  if (replaceText(control, start, end, replacement)) {
    const caret = Math.min(start + replacement.length, control.value.length);
    setTextSelection(control, caret, caret, undefined, false);
    rememberEdit(control, before, inputType, time);
    textInput(control, inputType, inputData === null ? null : inserted, false, time);
  }
  return false;
}

function htmlNumber(value: string | null): number | undefined {
  if (value === null || !/^-?(?:\d+(?:\.\d+)?|\.\d+)(?:[eE][+-]?\d+)?$/.test(value)) return undefined;
  const number = Number(value);
  return Number.isFinite(number) ? number : undefined;
}

function numericAttribute(input: HTMLInputElement, name: string): number | undefined {
  return htmlNumber(input.getAttribute(name));
}

/** Align to the input's step grid. Off-grid values step to the next legal stop. */
function alignedInputNumber(input: HTMLInputElement, value: number, direction: -1 | 0 | 1): number {
  const range = input.type === "range";
  const min = numericAttribute(input, "min") ?? (range ? 0 : -Infinity);
  const max = Math.max(min, numericAttribute(input, "max") ?? (range ? 100 : Infinity));
  const clamp = (n: number) => Math.max(min, Math.min(max, n));
  const any = input.getAttribute("step")?.toLowerCase() === "any";
  if (any) return direction === 0 ? clamp(value) : clamp(value + direction * (range ? max / 100 - min / 100 : 1));
  const attr = numericAttribute(input, "step");
  const step = attr !== undefined && attr > 0 ? attr : 1;
  const base = numericAttribute(input, "min") ?? numericAttribute(input, "value") ?? 0;
  // Decimal steps such as 0.1 must land on the same grid across repeated actions.
  const index = (n: number) => Number(((n - base) / step).toPrecision(15));
  const at = index(value);
  const next = direction > 0 ? Math.floor(at) + 1 : direction < 0 ? Math.ceil(at) - 1 : Math.round(at);
  const bounded = Math.max(Math.ceil(index(min)), Math.min(Math.floor(index(max)), next));
  return clamp(Number((base + bounded * step).toPrecision(15)));
}

export function stepAccessibleValue(input: HTMLInputElement, direction: -1 | 1, time: number): void {
  const next = alignedInputNumber(input, Number(input.value), direction);
  if (Number.isFinite(next)) setAccessibleValue(input, String(next), time);
}

/** Native setters bypass an application-installed value setter, as user input does. */
export function setAccessibleValue(target: Element, value: string | number, time: number): void {
  if (target.getAttribute("aria-readonly") === "true") return;
  if (target instanceof HTMLElement && isEditingHost(target) && typeof value === "string") {
    target.innerText = value;
    return;
  }
  const numeric = target instanceof HTMLInputElement && (target.type === "range" || target.type === "number");
  if (!textControl(target) && !numeric || typeof value === "number" && (!numeric || !Number.isFinite(value))) return;
  if (typeof value === "number" && target instanceof HTMLInputElement) value = alignedInputNumber(target, value, 0);
  if (target.readOnly || disabledControl(target) || !target[userValue](String(value))) return;
  editingHistory.delete(target);
  dispatchTrustedEvent(target, new Event("input", { bubbles: true, composed: true }), time);
  dispatchTrustedEvent(target, new Event("change", { bubbles: true }), time);
}

export function setAccessibleSelection(target: Element, offsets: unknown, time: number): boolean {
  if (!textControl(target) || !Array.isArray(offsets) || offsets.length !== 2) return false;
  const [anchor, extent] = offsets;
  const valid = (offset: unknown): offset is number =>
    typeof offset === "number" && Number.isInteger(offset) && offset >= 0 && offset <= target.value.length;
  if (!valid(anchor) || !valid(extent)) return false;
  const document = target.ownerDocument;
  // Chromium exposes the new selection to synchronous focus listeners.
  setTextSelection(target, Math.min(anchor, extent), Math.max(anchor, extent), anchor > extent ? "backward" : "forward");
  focus(document, target, false, time);
  return target.isConnected && focusedElement(document, false) === target;
}

export function replaceAccessibleText(target: Element, value: string, time: number): void {
  if (!textControl(target) || target.readOnly || disabledControl(target) || target.getAttribute("aria-readonly") === "true") return;
  const document = target.ownerDocument;
  focus(document, target, false, time);
  if (target.ownerDocument === document && editable(target)) editText(target, selectionFor(target), value, "insertText", time);
}

/** Whether copy and cut at `target` act on its own text rather than the document selection. */
export function clipboardControl(document: Document, target: Element): boolean {
  return target === focusedElement(document) && textControl(target);
}

export function clipboardSelection(document: Document, target: Element): string {
  if (!clipboardControl(document, target) || !textControl(target) ||
      implementsNode(target, HTMLInputElement) && target.type === "password") return "";
  const { start, end } = selectionFor(target);
  return target.value.slice(start, end);
}

/** Whether an execCommand name is Select All, in a document that has a window. */
function selectAllCommand(document: Document, commandId: string): boolean {
  return lowerAscii(String(commandId)) === "selectall" && documents.get(document)!.view !== null;
}

/** The platform's copy or cut for an execCommand name, when the document has a clipboard. */
function clipboardCommand(document: Document, commandId: string): ((target: Element, time: number) => void) | null {
  const command = lowerAscii(String(commandId));
  const clipboard = documents.get(document)?.platform?.clipboard;
  if (clipboard === undefined || command !== "copy" && command !== "cut") return null;
  return (target, time) => clipboard(target, command === "copy" ? "c" : "x", time);
}

export function editClipboardSelection(document: Document, target: Element, type: "deleteByCut" | "insertFromPaste",
                                       text: string | null, time: number): void {
  if (target !== focusedElement(document) || !target.isConnected || !textControl(target) || !editable(target)) return;
  const range = selectionFor(target);
  if (type === "deleteByCut" && range.start === range.end) return;
  editText(target, range, text, type, time);
}

function editControl(control: TextControl, key: string, time: number, text: string | null): boolean {
  const value = control.value;
  const { start, end } = selectionFor(control);
  let from = Math.min(start, value.length);
  let to = Math.min(end, value.length);
  let data: string | null;
  let inputType: string;
  switch (key) {
    case "Backspace":
      if (from === to) from = previousCharacter(value, from);
      data = null;
      inputType = "deleteContentBackward";
      break;
    case "Delete":
      if (from === to) to = nextCharacter(value, to);
      data = null;
      inputType = "deleteContentForward";
      break;
    case "Enter":
      if (!implementsNode(control, HTMLTextAreaElement)) return false;
      data = "\n";
      inputType = "insertLineBreak";
      break;
    default:
      if (text === null) return false;
      data = text;
      inputType = "insertText";
  }
  if (data === null && from === to) return false;
  return editText(control, { start: from, end: to }, data, inputType, time);
}

function lineStart(value: string, position: number): number {
  return position === 0 ? 0 : value.lastIndexOf("\n", position - 1) + 1;
}

function lineEnd(value: string, position: number): number {
  const next = value.indexOf("\n", position);
  return next === -1 ? value.length : next;
}

const movementKeys = new Set(["ArrowLeft", "ArrowRight", "ArrowUp", "ArrowDown", "Home", "End"]);

let wordSegmenter: Intl.Segmenter | undefined;

function moveWord(value: string, offset: number, forward: boolean, windows: boolean): number {
  // V8 embeddings without ICU still group marks with their base character.
  const parts = typeof Intl !== "undefined" && typeof Intl.Segmenter === "function"
    ? (wordSegmenter ??= new Intl.Segmenter(undefined, { granularity: "word" })).segment(value)
    : Array.from(value.matchAll(/[\p{L}\p{M}\p{N}_]+|\s+|[^\s\p{L}\p{M}\p{N}_]+/gu),
        m => ({ segment: m[0], index: m.index, isWordLike: /^[\p{L}\p{M}\p{N}_]/u.test(m[0]) }));
  let previousStart = 0;
  let punctuation = false;
  let nextEnd: number | undefined;
  for (const { segment, index, isWordLike } of parts) {
    const space = /^\s+$/u.test(segment);
    const punct = !space && !isWordLike;
    if (!forward && index >= offset) break;
    if (!space && !(punct && punctuation)) previousStart = index;
    if (forward && nextEnd !== undefined) {
      if (!(punct && punctuation) && !(windows && space)) break;
      nextEnd = index + segment.length;
    } else if (forward && !space && index + segment.length > offset) {
      nextEnd = index + segment.length;
    }
    punctuation = punct;
  }
  return forward ? nextEnd ?? value.length : previousStart;
}

function moveTextCaret(control: TextControl, event: KeyboardEvent, word: boolean): void {
  const value = control.value;
  const { start, end, direction } = selectionFor(control);
  const focus = direction === "backward" ? start : end;
  const anchor = direction === "backward" ? end : start;
  const multiline = implementsNode(control, HTMLTextAreaElement);
  const root = event.ctrlKey || event.metaKey;
  let next: number;
  switch (event.key) {
    case "ArrowLeft":
      next = word ? moveWord(value, focus, false, false) : !event.shiftKey && start !== end ? start : previousCharacter(value, focus);
      break;
    case "ArrowRight":
      next = word ? moveWord(value, focus, true, !!documents.get(control.ownerDocument)!.platform?.windows) : !event.shiftKey && start !== end ? end : nextCharacter(value, focus);
      break;
    case "ArrowUp": {
      const line = lineStart(value, focus);
      next = multiline && line > 0 ? Math.min(lineStart(value, line - 1) + focus - line, line - 1) : 0;
      break;
    }
    case "ArrowDown": {
      const line = lineEnd(value, focus);
      next = multiline && line < value.length ?
        Math.min(line + 1 + focus - lineStart(value, focus), lineEnd(value, line + 1)) : value.length;
      break;
    }
    case "Home":
      next = root || !multiline ? 0 : lineStart(value, focus);
      break;
    default:
      next = root || !multiline ? value.length : lineEnd(value, focus);
  }
  endHistoryGroup(control);
  if (event.shiftKey) setTextSelection(control, Math.min(anchor, next), Math.max(anchor, next), next < anchor ? "backward" : "forward");
  else setTextSelection(control, next, next);
}

/** macOS's Control+A and Control+E in a field, as moveToParagraphEdge in a host. */
function moveToLineEdge(control: TextControl, forward: boolean, extend: boolean): void {
  const value = control.value;
  const { start, end, direction } = selectionFor(control);
  const to = forward ? lineEnd(value, end) : lineStart(value, start);
  endHistoryGroup(control);
  if (!extend) setTextSelection(control, to, to);
  else if (start !== end) setTextSelection(control, forward ? start : to, forward ? to : end, direction);
  else if (to !== start) setTextSelection(control, Math.min(start, to), Math.max(start, to), forward ? "forward" : "backward");
}

export function spaceActivates(target: Element | null): target is HTMLElement {
  return implementsNode(target, HTMLButtonElement) || implementsNode(target, HTMLInputElement) &&
    ["button", "submit", "reset", "radio", "checkbox"].includes(target.type);
}

export function editFocusedDocument(root: Document, command: string, time: number): void {
  const document = focusedFrameDocument(root);
  (documents.get(document)!.frames?.menuEdit ?? menuEdit)(document, command, time);
}

/** Run a desktop menu's editing default on the current focus. */
export function menuEdit(document: Document, command: string, time: number, target = focusedElement(document)): boolean {
  if (command === "selectAll" && (target === null || !textControl(target))) {
    if (target === focusedElement(document)) selectAllContents(document, target, time);
    return false;
  }
  if (target === null) return false;
  if (command === "cut" || command === "copy" || command === "paste") {
    documents.get(document)!.platform?.clipboard?.(target, command === "cut" ? "x" : command === "copy" ? "c" : "v", time);
    return false;
  }
  if (target !== focusedElement(document) || !target.isConnected || disabledControl(target) || !textControl(target)) return false;
  if (command === "selectAll" &&
      dispatchTrustedEvent(target, new Event("selectstart", { bubbles: true, cancelable: true, composed: true }), time)) {
    setTextSelection(target, 0, target.value.length);
  }
  if (command === "undo" || command === "redo") return applyEditHistory(target, command === "redo", time);
  return false;
}

export function keyboardDefault(document: Document, target: Element, key: KeyboardEvent, time: number, text: string | null): boolean {
  if (key.type === "keydown" && key.key === "Escape" && !key.ctrlKey && !key.altKey && !key.metaKey) {
    if (!key.isComposing) popoverHooks.closeRequest(document);
    const session = compositions.get(document);
    if (session !== undefined) inputComposition(document, nodeId(session.control), "end", "", null, time);
    else if (!key.isComposing && implementsNode(target, HTMLInputElement) && target.type === "search" && editable(target) &&
        target.value !== "" && target[userValue]("")) {
      dispatchTrustedEvent(target, new Event("input", { bubbles: true, composed: true }), time);
      dispatchTrustedEvent(target, new Event("search", { bubbles: true }), time);
    }
    return false;
  }
  if (!key.isComposing && key.type === "keydown" && (key.ctrlKey || key.metaKey) && !key.altKey && !key.shiftKey) {
    const letter = key.key.toLowerCase();
    if (letter === "c" || letter === "x" || letter === "v") {
      return menuEdit(document, letter === "c" ? "copy" : letter === "x" ? "cut" : "paste", time, target);
    }
  }
  if (!key.isComposing && key.type === "keydown" && key.key.toLowerCase() === "a" &&
      (documents.get(document)!.platform?.mac ? key.metaKey && !key.ctrlKey : key.ctrlKey || key.metaKey) &&
      !key.altKey && !key.shiftKey) {
    return menuEdit(document, "selectAll", time, target);
  }
  const word = (key.key === "ArrowLeft" || key.key === "ArrowRight") && !key.metaKey &&
    (documents.get(document)!.platform?.mac ? key.altKey && !key.ctrlKey : key.ctrlKey && !key.altKey);
  if (!key.isComposing && key.type === "keydown" && (!key.altKey || word) && target === focusedElement(document) &&
      target.isConnected && !disabledControl(target) && textControl(target)) {
    const letter = key.key.toLowerCase();
    if ((key.ctrlKey || key.metaKey) && (letter === "z" || letter === "y" && !key.shiftKey)) {
      return menuEdit(document, key.shiftKey || letter === "y" ? "redo" : "undo", time, target);
    }
    if (documents.get(document)!.platform?.mac && key.ctrlKey && !key.metaKey && (letter === "a" || letter === "e")) {
      moveToLineEdge(target, letter === "e", key.shiftKey);
      return false;
    }
    if (movementKeys.has(key.key)) {
      moveTextCaret(target, key, word);
      return false;
    }
  }
  const modifiers = key.ctrlKey || key.altKey || key.metaKey;
  if (key.isComposing || modifiers && text === null) return false;
  if (!modifiers && key.type === "keydown" && key.key === "Tab") {
    moveTabFocus(document, key.shiftKey, time);
    return false;
  }
  if (target !== focusedElement(document) || !target.isConnected || disabledControl(target)) return false;
  if (!modifiers && key.type === "keydown" && key.key === "Enter" && implementsNode(target, HTMLInputElement) &&
      editableInputTypes.has(target.type)) {
    implicitSubmit(target, time);
  } else if (!modifiers && spaceActivates(target) &&
      (key.type === "keydown" && key.key === "Enter" && !(implementsNode(target, HTMLInputElement) && ["radio", "checkbox"].includes(target.type)) ||
       key.type === "keyup" && key.key === " ")) {
    keyClick(target, time);
  } else if (key.type === "keydown" && textControl(target) && !target.readOnly) {
    return editControl(target, key.key, time, text);
  }
  return false;
}

export class HTMLStyleElement extends HTMLElement {
  declare media: string;
  declare type: string;

  get sheet(): CSSStyleSheet | null { return attachedSheet(this); }
  get disabled(): boolean { return this.sheet?.disabled ?? false; }
  set disabled(value: boolean) { if (this.sheet !== null) this.sheet.disabled = value; }

  override [attributeChanged](name: string): void {
    super[attributeChanged](name);
    if (name === "type" && !isCSS(this)) removeSheet(this);
    else if (name === "type" && this.isConnected) syncStyleText(this);
  }
}
reflect(HTMLStyleElement.prototype, { media: "media", type: "type" });

export class HTMLLinkElement extends HTMLElement {
  declare rel: string;
  declare media: string;

  get href(): string { return resolvedURL(this, "href"); }
  set href(value: string) { this.setAttribute("href", value); }
  get sheet(): CSSStyleSheet | null { return attachedSheet(this); }

  override [attributeChanged](name: string): void {
    super[attributeChanged](name);
    if (name === "rel" || name === "href") {
      removeSheet(this);
      syncLinkSheet(this);
    }
  }
}
reflect(HTMLLinkElement.prototype, { media: "media", rel: "rel" });
reflect(HTMLLinkElement.prototype, { disabled: "disabled" }, true);

type SheetOwner = HTMLStyleElement | HTMLLinkElement;
type SheetHost = {
  query(kind: number, id: number): unknown;
  cssParseRule(rule: string): string | null;
  cssSpecifiedValue?(name: string, value: string): string | null;
};
type SheetBacking = {
  count: number;
  text?: string;
  href?: string;
  packedLink?: string;
  raw: boolean;
  rules?: readonly string[];
  sheet?: CSSStyleSheet;
  /** Bumped for each fetch of a link's stylesheet, so stale load events are dropped. */
  loads?: number;
};
const sheetBackings = shared("document.sheetBackings", () => new WeakMap<SheetOwner, SheetBacking>());

function styleText(owner: HTMLStyleElement): string {
  return [...owner.childNodes].filter(child => implementsNode(child, Text)).map(child => child.data).join("");
}

function isCSS(owner: HTMLStyleElement): boolean {
  return owner.type === "" || lowerAscii(owner.type) === "text/css";
}

function isSheetOwner(node: Node): node is SheetOwner {
  return implementsNode(node, HTMLStyleElement) || implementsNode(node, HTMLLinkElement);
}

function backing(owner: SheetOwner): SheetBacking {
  let state = sheetBackings.get(owner);
  if (state === undefined) sheetBackings.set(owner, state = { count: 0, raw: false });
  return state;
}

function insertSheetRule(owner: SheetOwner, state: SheetBacking, index: number, rule: string): void {
  journalFor(owner)?.record(Opcode.SheetInsert, nodeId(owner), index, rule);
  state.count++;
}

function removeSheetRule(owner: SheetOwner, state: SheetBacking, index: number): void {
  journalFor(owner)?.record(Opcode.SheetDelete, nodeId(owner), index, 0);
  state.count--;
}

function replaceSheetRecords(owner: SheetOwner, state: SheetBacking, rules: readonly string[]): void {
  while (state.count !== 0) removeSheetRule(owner, state, state.count - 1);
  for (const [index, rule] of rules.entries()) insertSheetRule(owner, state, index, rule);
}

function normalizeSheet(owner: SheetOwner, state: SheetBacking): readonly string[] {
  if (!state.raw) return state.rules ?? [];
  const document = owner.ownerDocument;
  const host = documents.get(document)!.cssom;
  if (host === undefined) fail("NotSupportedError", "Stylesheet rules require the document engine");
  flushDocument(document);
  const serialized = host.query(10, nodeId(owner)) as string[];
  replaceSheetRecords(owner, state, serialized);
  state.raw = false;
  return state.rules = serialized;
}

function removeSheet(owner: SheetOwner): void {
  const state = sheetBackings.get(owner);
  if (state === undefined) return;
  if (state.sheet !== undefined) detachSheet(state.sheet);
  state.sheet = undefined;
  state.rules = undefined;
  state.text = undefined;
  state.raw = false;
  replaceSheetRecords(owner, state, []);
}

function syncStyleText(owner: HTMLStyleElement, changed = false): void {
  if (!owner.isConnected || !isCSS(owner)) return;
  const state = backing(owner);
  const text = styleText(owner);
  if (!changed && state.text === text) return;
  if (state.sheet !== undefined) detachSheet(state.sheet);
  state.sheet = undefined;
  state.rules = undefined;
  state.text = text;
  state.raw = text !== "";
  replaceSheetRecords(owner, state, text === "" ? [] : [text]);
}

function isStylesheetLink(link: HTMLLinkElement): boolean {
  const rel = lowerAscii(link.rel).split(/[\t\n\f\r ]+/);
  return rel.includes("stylesheet") && !rel.includes("alternate");
}

// A stylesheet link connected after load: the engine reads same-origin hrefs
// from the pack. Like a browser, fire `load` once the sheet applies and `error`
// when it cannot, from a task, so listeners added right after insertion run.
function syncLinkSheet(link: HTMLLinkElement): void {
  if (!link.isConnected || !isStylesheetLink(link)) return;
  const href = link.getAttribute("href");
  if (href === null || href === "") return;
  const state = backing(link);
  if (state.packedLink !== href || state.href === undefined) {
    if (state.sheet !== undefined) detachSheet(state.sheet);
    state.sheet = undefined;
    state.rules = undefined;
    state.href = link.href;
    state.packedLink = href;
    state.raw = true;
  }
  const document = link.ownerDocument;
  const record = documents.get(document)!;
  const host = record.bindings;
  const generation = state.loads = (state.loads ?? 0) + 1;
  const finish = () => {
    if (state.loads !== generation || !link.isConnected || link.getAttribute("href") !== href) return;
    let loaded = false;
    if (host !== undefined) {
      flushDocument(document);
      loaded = host.query(13, nodeId(link)) === true;
    }
    dispatchTrustedEvent(link, new Event(loaded ? "load" : "error"));
  };
  if (host !== undefined) host.postTask(finish);
  else Promise.resolve().then(finish);
}

function attachedSheet(owner: SheetOwner): CSSStyleSheet | null {
  if (!owner.isConnected) return null;
  const state = backing(owner);
  if (implementsNode(owner, HTMLStyleElement)) {
    if (!isCSS(owner)) return null;
  } else {
    const rel = lowerAscii(owner.rel).split(/[\t\n\f\r ]+/);
    if (state.href === undefined || owner.getAttribute("href") !== state.packedLink ||
        !rel.includes("stylesheet") || rel.includes("alternate")) return null;
    if (state.sheet === undefined) state.raw = true;
  }
  return state.sheet ??= createSheet(owner, state.href ?? null, {
    read: () => normalizeSheet(owner, state),
    parse: rule => {
      const host = documents.get(owner.ownerDocument)!.cssom;
      if (host === undefined) fail("NotSupportedError", "Stylesheet rules require the document engine");
      return host.cssParseRule(rule);
    },
    insert: (index, rule) => insertSheetRule(owner, state, index, rule),
    remove: index => removeSheetRule(owner, state, index),
  });
}

export function installCSSOM(document: Document, host: SheetHost, packedLinks: readonly [number, string][] = []): void {
  documents.get(document)!.cssom = host;
  for (const [id, href] of packedLinks) {
    const node = connectedInputTarget(document, id);
    if (!implementsNode(node, HTMLLinkElement)) continue;
    const state = backing(node);
    state.href = href;
    state.packedLink = node.getAttribute("href") ?? "";
    state.raw = true;
  }
}

type FrameWindow = Window & { document: Document };
type FrameNetwork = {
  fetch: import("./fetch.js").Fetch;
  post: (callback: () => void) => void;
  script: (element: HTMLScriptElement) => Promise<void>;
};
export function installFrameNetwork(document: Document, services: FrameNetwork): void {
  documents.get(document)!.frameNetwork = services;
}

type FrameContent = {
  window: FrameWindow;
  write?: (parsed: ParsedHtmlDocument, active: () => boolean) => Promise<void>;
};
type FrameList = {
  global: Record<PropertyKey, unknown>;
  attach: (id: number, element: HTMLIFrameElement, base: string, url: string, quirks: QuirksMode, opaque: boolean, reuse: boolean) => FrameContent;
  children: Map<HTMLIFrameElement, Document>;
  setFocus(next: HTMLElement | null, preventScroll: boolean, time?: number, silentBlur?: boolean, silentFocus?: boolean,
    anyElement?: boolean): void;
  tabFocus: typeof tabFocus;
  menuEdit: typeof menuEdit;
  windowState(focused: boolean, visible: boolean, notify: boolean, time?: number): void;
  windowEvent(type: string, time?: number): void;
  loads: Map<HTMLIFrameElement, AbortController>;
  opaque: Set<HTMLIFrameElement>;
  initial: Set<HTMLIFrameElement>;
  detach: (id: number) => void;
  windows: Map<HTMLIFrameElement, FrameWindow>;
  names: Map<HTMLIFrameElement, { value: string }>;
  properties: Map<string, () => FrameWindow>;
  namedWindows: Map<string, FrameWindow>;
};

const windowNameTags = new Set(["embed", "form", "img", "object"]);

function windowElements(document: Document): Map<string, Element[]> {
  const state = documents.get(document)!;
  if (state.windowElements) return state.windowElements;
  const elements = new Map<string, Element[]>();
  function add(key: string | null, element: Element): void {
    if (!key) return;
    const matches = elements.get(key);
    if (matches) matches.push(element);
    else elements.set(key, [element]);
  }
  for (const node of descendants(document)) {
    if (!implementsNode(node, Element)) continue;
    const id = node.getAttributeNS(null, "id");
    add(id, node);
    if (node.namespaceURI === HTML_NAMESPACE && windowNameTags.has(node.localName)) {
      const name = node.getAttributeNS(null, "name");
      if (name !== id) add(name, node);
    }
  }
  return state.windowElements = elements;
}

function windowNamedProperties(document: Document): object {
  const target = Object.create(EventTarget.prototype);
  Object.defineProperty(target, Symbol.toStringTag, { value: "WindowProperties", configurable: true });
  const lists = new Map<string, WeakRef<HTMLCollection<Element>>>();
  const lookup = (key: PropertyKey) => {
    if (typeof key !== "string" || !key || Reflect.has(target, key)) return undefined;
    const frame = documents.get(document)?.frames?.namedWindows.get(key);
    if (frame) return frame;
    const matches = windowElements(document).get(key);
    if (!matches || matches.length === 1) return matches?.[0];
    const cached = lists.get(key)?.deref();
    if (cached) return cached;
    const list = new HTMLCollection(() => windowElements(document).get(key) ?? []);
    lists.set(key, new WeakRef(list));
    return list;
  };
  return new Proxy(target, {
    get(target, key, receiver) {
      return lookup(key) ?? Reflect.get(target, key, receiver);
    },
    has(target, key) { return Reflect.has(target, key) || lookup(key) !== undefined; },
    getOwnPropertyDescriptor(target, key) {
      const value = lookup(key);
      return value === undefined ? Reflect.getOwnPropertyDescriptor(target, key) :
        { value, writable: true, enumerable: false, configurable: true };
    },
    // An assignment on Window or Window.prototype may shadow a name. The
    // named properties object itself does not store expandos for DOM names.
    defineProperty(target, key, descriptor) {
      return Reflect.has(target, key) && Reflect.defineProperty(target, key, descriptor);
    },
    deleteProperty(target, key) { return Reflect.has(target, key) && Reflect.deleteProperty(target, key); },
    setPrototypeOf(target, proto) { return Reflect.getPrototypeOf(target) === proto; },
    preventExtensions() { return false; },
  });
}

function updateFrameProperties(list: FrameList, document: Document): void {
  // Indexed children are own properties. Their browsing-context names live below Window.prototype.
  const properties = new Map<string, FrameWindow>();
  list.namedWindows.clear();
  for (const [node, window] of list.windows) {
    if (rootOf(node) !== document) continue;
    properties.set(String(properties.size), window);
    const name = list.names.get(node)?.value;
    if (name && !list.namedWindows.has(name)) list.namedWindows.set(name, window);
  }
  for (const [key, get] of list.properties) {
    if (Object.getOwnPropertyDescriptor(list.global, key)?.get === get) delete list.global[key];
  }
  list.properties.clear();
  for (const [key, window] of properties) {
    if (Object.hasOwn(list.global, key)) continue;
    const get = () => window;
    Object.defineProperty(list.global, key, { get, configurable: true, enumerable: true });
    list.properties.set(key, get);
  }
}

function frameURL(value: string, base: string): { href: string; origin: string; username: string; password: string } | null {
  const URL = (globalThis as { URL?: new (value: string, base: string) =>
    { href: string; origin: string; username: string; password: string } }).URL;
  try { return URL ? new URL(value, base) : null; } catch { return null; }
}

function navigateFrame(frame: HTMLIFrameElement, connected: boolean): void {
  const document = frame.ownerDocument;
  const state = documents.get(document)!;
  const list = state.frames;
  if (!list || !frame.isConnected) return;
  if (connected ? list.windows.has(frame) : !list.windows.has(frame)) return;
  if (connected) list.names.set(frame, { value: frame.getAttribute("name") ?? "" });
  list.loads.get(frame)?.abort();
  const controller = new AbortController();
  list.loads.set(frame, controller);
  const active = () => list.loads.get(frame) === controller;
  const base = document.baseURI;
  const inline = frame.getAttribute("srcdoc");
  const src = frame.getAttribute("src")?.trim() || "about:blank";
  const target = inline !== null ? "about:srcdoc" : src === "about:blank" ? src : frameURL(src, base)?.href;
  const serviceBase = documentServiceBase(document);
  const origin = frameURL(serviceBase, base)?.origin;
  const allowed = (url: string) => {
    const parsed = frameURL(url, base);
    return parsed && parsed.origin === origin && /^https?:/.test(parsed.href) && !parsed.username && !parsed.password;
  };
  const opaque = frame.hasAttribute("sandbox") ||
    (target !== undefined && inline === null && target !== "about:blank" && !allowed(target));
  const install = (url: string, quirks: QuirksMode, denied: boolean, reuse = false) => {
    const engineBase = /^https?:/.test(url) ? url : /^https?:/.test(base) ? base : serviceBase;
    const content = list.attach(nodeId(frame), frame, engineBase, url, quirks, denied, reuse);
    list.windows.set(frame, content.window);
    list.children.delete(frame);
    if (!denied) {
      const child = content.window.document;
      const state = documents.get(child);
      if (state) {
        state.frameOwner = frame;
        state.windowFocused = documents.get(document)!.windowFocused;
        state.windowVisible = documents.get(document)!.windowVisible;
        list.children.set(frame, child);
      }
    }
    if (!denied && !reuse) {
      const name = list.names.get(frame)!;
      Object.defineProperty(content.window, "name", {
        configurable: true, enumerable: true,
        get: () => name.value,
        set: value => {
          name.value = String(value);
          if (list.names.get(frame) === name) updateFrameProperties(list, document);
        },
      });
    }
    if (denied) { list.initial.delete(frame); list.opaque.add(frame); } else list.opaque.delete(frame);
    updateFrameProperties(list, document);
    return content;
  };
  const finish = () => {
    if (!active()) return;
    try { dispatchTrustedEvent(frame, new Event("load")); }
    finally {
      if (active()) list.loads.delete(frame);
      completeDocument(document);
    }
  };
  if (connected || opaque) install("about:blank", 2, opaque);
  if (connected && !opaque && target === "about:blank") { finish(); return; }
  if (connected && !opaque) list.initial.add(frame);
  state.frameNetwork!.post(() => {
    if (!active()) return;
    void (async () => {
      try {
        if (opaque) return;
        const reuse = list.initial.has(frame);
        if (target === "about:blank") { install(target, 2, false); return; }
        if (target === undefined) {
          list.initial.delete(frame);
          install("about:blank#blocked", 2, false, reuse);
          return;
        }
        let url = target;
        let html = inline;
        if (html === null) {
          const response = await state.frameNetwork!.fetch(url, { signal: controller.signal });
          if (!active()) return;
          if (!response.ok || !allowed(response.url) ||
              response.headers.get("content-type")?.split(";")[0].trim().toLowerCase() !== "text/html") {
            controller.abort();
            install("about:blank", 2, true);
            return;
          }
          url = response.url;
          html = await response.text();
        }
        if (!active()) return;
        const parsed = state.bindings!.parseHtml!(html);
        list.initial.delete(frame);
        const content = install(url, parsed.quirksMode, false, reuse);
        await content.write!(parsed, active);
      } catch (error) {
        if (active()) {
          install("about:blank", 2, true);
          if (error instanceof Error && error.name !== "TypeError") (list.global.reportError as Function)?.(error);
        }
      } finally { finish(); }
    })();
  });
}

function connectFrame(frame: HTMLIFrameElement): void { navigateFrame(frame, true); }

function disconnectFrame(frame: HTMLIFrameElement): void {
  const document = frame.ownerDocument;
  const list = documents.get(document)?.frames;
  if (!list?.windows.delete(frame)) return;
  list.children.delete(frame);
  list.loads.get(frame)?.abort();
  list.loads.delete(frame);
  list.names.delete(frame);
  list.opaque.delete(frame);
  list.initial.delete(frame);
  list.detach(nodeId(frame));
  updateFrameProperties(list, document);
  completeDocument(document);
}

/** Connect the replayed tree before running entry scripts. */
export function installFrames(global: Record<PropertyKey, unknown>, document: Document,
  attach: FrameList["attach"], detach: FrameList["detach"], dimension?: (width: boolean) => number): void {
  if (dimension) {
    for (const key of ["innerWidth", "innerHeight"]) Object.defineProperty(global, key, {
      get: () => dimension(key === "innerWidth"), configurable: true, enumerable: true,
      set: value => Object.defineProperty(global, key, { value, writable: true, configurable: true, enumerable: true }),
    });
  }
  const list: FrameList = {
    global, attach, detach, tabFocus, menuEdit, children: new Map(),
    windowState: (focused, visible, notify, time) => applyWindowState(document, focused, visible, notify, time),
    setFocus: (next, preventScroll, time, silentBlur, silentFocus, anyElement) =>
      setLocalFocus(document, next, preventScroll, time, silentBlur, silentFocus, anyElement),
    windowEvent: (type, time) => {
      const view = documents.get(document)!.view;
      if (view) dispatchTrustedEvent(view, new FocusEvent(type), time);
    },
    windows: new Map(), names: new Map(), properties: new Map(), namedWindows: new Map(), loads: new Map(), opaque: new Set(), initial: new Set(),
  };
  documents.get(document)!.frames = list;
  // A native window already has a focus() that raises it.
  const raise = global.focus as (() => void) | undefined;
  const methods = {
    focus() { raise?.(); focusWindow(document); },
    // Chromium's window.blur() does nothing.
    blur() {},
  };
  Object.defineProperties(global, {
    focus: { value: methods.focus, writable: true, configurable: true, enumerable: true },
    blur: { value: methods.blur, writable: true, configurable: true, enumerable: true },
    frames: { get: () => global, configurable: true, enumerable: true },
    length: { get: () => list.properties.size, configurable: true, enumerable: true },
  });
  for (const node of shadowIncludingDescendants(document)) {
    if (implementsNode(node, HTMLIFrameElement)) connectFrame(node);
  }
}

export class HTMLIFrameElement extends HTMLElement {
  get contentWindow(): FrameWindow | null { return documents.get(this.ownerDocument)?.frames?.windows.get(this) ?? null; }
  get contentDocument(): Document | null { return documents.get(this.ownerDocument)?.frames?.opaque.has(this) ? null : this.contentWindow?.document ?? null; }
  override [attributeChanged](name: string, oldValue?: string | null): void {
    super[attributeChanged](name, oldValue);
    if (name === "srcdoc" || name === "sandbox" || (name === "src" && !this.hasAttribute("srcdoc"))) navigateFrame(this, false);
  }
}
reflect(HTMLIFrameElement.prototype, { src: "src", srcdoc: "srcdoc", name: "name", width: "width", height: "height", allow: "allow" });
reflect(HTMLIFrameElement.prototype, { allowFullscreen: "allowfullscreen" }, true);

export class HTMLUnknownElement extends HTMLElement {}

export class HTMLBRElement extends HTMLElement { declare clear: string; }
reflect(HTMLBRElement.prototype, { clear: "clear" });

export function resolvedURL(element: Element, attribute: string): string {
  const raw = element.getAttribute(attribute);
  if (raw === null) return "";
  const URL = (globalThis as { URL?: new (url: string, base: string) => { href: string } }).URL;
  try { return URL === undefined ? raw : new URL(raw, element.ownerDocument.baseURI).href; }
  catch { return raw; }
}

export class HTMLCanvasElement extends HTMLElement {
  #dimension(name: string, fallback: number): number {
    const raw = this.getAttribute(name);
    const parsed = raw?.match(/^[\t\n\f\r ]*\+?(\d+)/)?.[1];
    const value = parsed === undefined ? NaN : Number(parsed);
    return value <= 0x7fff_ffff ? value : fallback;
  }
  #setDimension(name: string, value: number, fallback: number): void {
    const width = Number(value) >>> 0;
    this.setAttribute(name, String(width <= 0x7fff_ffff ? width : fallback));
  }

  get width(): number { return this.#dimension("width", 300); }
  set width(value: number) { this.#setDimension("width", value, 300); }
  get height(): number { return this.#dimension("height", 150); }
  set height(value: number) { this.#setDimension("height", value, 150); }

  override [attributeChanged](name: string, oldValue?: string | null): void {
    super[attributeChanged](name, oldValue);
    if (name === "width" || name === "height") resizeCanvas(this);
  }

  getContext(kind: string, _attributes?: object | null): CanvasRenderingContext2D | null { return canvasContext(this, kind); }
  toDataURL(type?: string, quality?: number): string { return canvasDataURL(this, type, quality); }
  toBlob(callback: (blob: object | null) => void, type?: string, quality?: number): void {
    canvasToBlob(this, callback, type, quality);
  }
}
Object.defineProperty(HTMLCanvasElement.prototype, Symbol.toStringTag, { value: "HTMLCanvasElement", configurable: true });

export function documentJournal(node: Document): Journal { return journalFor(node)!; }

export function canvasJournal(node: HTMLCanvasElement | Document): Journal | null {
  return journalFor(node);
}

const imageSourceChanged: unique symbol = sharedSymbol("document.imageSourceChanged") as typeof imageSourceChanged;
const trackImageRequest: unique symbol = sharedSymbol("document.trackImageRequest") as typeof trackImageRequest;
const finishImage: unique symbol = sharedSymbol("document.finishImage") as typeof finishImage;

export class HTMLImageElement extends HTMLElement {
  #generation = 0;
  #status: "empty" | "pending" | "loaded" | "failed" = "empty";
  #width = 0;
  #height = 0;
  #decode?: ReturnType<typeof Promise.withResolvers<void>>;

  get src(): string { return resolvedURL(this, "src"); }
  set src(value: string) { this.setAttribute("src", value); }
  get currentSrc(): string { return this.#status === "loaded" || this.#status === "failed" ? this.src : ""; }
  get complete(): boolean { return this.#status !== "pending" || this.getAttribute("src") === ""; }
  get naturalWidth(): number { return this.#width; }
  get naturalHeight(): number { return this.#height; }
  get width(): number { return this.#dimension("width", this.naturalWidth); }
  set width(value: number) { this.setAttribute("width", String(Number(value) >>> 0)); }
  get height(): number { return this.#dimension("height", this.naturalHeight); }
  set height(value: number) { this.setAttribute("height", String(Number(value) >>> 0)); }

  #dimension(name: string, intrinsic: number): number {
    const parsed = this.getAttribute(name)?.match(/^[\t\n\f\r ]*\+?(\d+)/)?.[1];
    return parsed === undefined ? intrinsic : Number(parsed) >>> 0;
  }

  async decode(): Promise<void> {
    if (this.#status === "loaded") return;
    if (this.#status !== "pending" || this.getAttribute("src") === "") {
      fail("EncodingError", "The image could not be decoded");
    }
    this.#decode ??= Promise.withResolvers<void>();
    await this.#decode.promise;
  }

  #takeDecode() {
    const pending = this.#decode;
    this.#decode = undefined;
    return pending;
  }

  [trackImageRequest](adopted = false): void {
    // A fresh mirror receives just the current src attribute on adoption.
    if (adopted) this.#generation = this.hasAttribute("src") ? 1 : 0;
    const tracked = nodeState(this).tracked;
    if (tracked === undefined || journalFor(this) === null) return;
    const { tracker, id } = tracked;
    // The host posts results by weak node ID. A detached Image can be
    // observable through its load/error handlers even without decode().
    if (this.#status === "pending") (tracker.pendingImages ??= new Map()).set(id, this);
    else tracker.pendingImages?.delete(id);
  }

  [imageSourceChanged](): void {
    this.#generation = (this.#generation + 1) >>> 0;
    this.#status = this.hasAttribute("src") ? "pending" : "empty";
    this[trackImageRequest]();
    this.#width = 0;
    this.#height = 0;
    this.#takeDecode()?.reject(new DOMException("The image source changed", "EncodingError"));
  }

  [finishImage](generation: number, size: readonly [number, number] | null): boolean {
    if (generation !== this.#generation || this.#status !== "pending") return false;
    const pending = this.#takeDecode();
    if (size === null) {
      this.#status = "failed";
      pending?.reject(new DOMException("The image could not be decoded", "EncodingError"));
    } else {
      this.#status = "loaded";
      [this.#width, this.#height] = size;
      pending?.resolve();
    }
    this[trackImageRequest]();
    dispatchTrustedEvent(this, new Event(size === null ? "error" : "load"));
    return true;
  }

  override [attributeChanged](name: string, oldValue?: string | null): void {
    super[attributeChanged](name, oldValue);
    if (name === "src") this[imageSourceChanged]();
  }
}

export function dispatchCanvasLost(document: Document, id: number): void {
  const journal = journalFor(document);
  if (journal === null) return;
  const node = runtimeNodes.get(journal)?.index.get(id)?.ref.deref();
  if (implementsNode(node, HTMLCanvasElement) && node.ownerDocument === document) {
    dispatchTrustedEvent(node, new Event("contextlost", { cancelable: true }));
  }
}

export function dispatchImageResult(document: Document, id: number, generation: number,
                                    size: readonly [number, number] | null): boolean {
  const journal = journalFor(document);
  if (journal === null) return false;
  const node = runtimeNodes.get(journal)?.index.get(id)?.ref.deref();
  return implementsNode(node, HTMLImageElement) && node.ownerDocument === document && node[finishImage](generation, size);
}

Object.defineProperty(HTMLImageElement.prototype, Symbol.toStringTag, { value: "HTMLImageElement", configurable: true });
reflect(HTMLImageElement.prototype, { name: "name", alt: "alt", srcset: "srcset", sizes: "sizes", loading: "loading", crossOrigin: "crossorigin" });

export class HTMLAnchorElement extends HTMLElement {
  get href(): string { return resolvedURL(this, "href"); }
  set href(value: string) { this.setAttribute("href", value); }
}
reflect(HTMLAnchorElement.prototype, { target: "target", download: "download", rel: "rel", name: "name" });

const parserInsertedScripts = shared("document.parserInsertedScripts", () => new WeakSet<HTMLScriptElement>());

export class HTMLScriptElement extends HTMLElement {
  get src(): string { return resolvedURL(this, "src"); }
  set src(value: string) { this.setAttribute("src", value); }
  override [attributeChanged](name: string, oldValue?: string | null): void {
    super[attributeChanged](name, oldValue);
    if (name === "src" && this.isConnected && !parserInsertedScripts.has(this)) {
      documents.get(this.ownerDocument)?.loadScript?.(this);
    }
  }
}
reflect(HTMLScriptElement.prototype, { type: "type", integrity: "integrity", crossOrigin: "crossorigin" });
reflect(HTMLScriptElement.prototype, { async: "async", defer: "defer", noModule: "nomodule" }, true);

export function installScriptLoader(document: Document, load: (script: HTMLScriptElement) => void): void {
  documents.get(document)!.loadScript = load;
}

const ordinaryHtmlElements = new Set(`abbr address area article aside audio b base bdi bdo big blockquote
  body br canvas caption center cite code col colgroup data datalist dd del details dfn dialog div dl dt em embed
  fieldset figcaption figure font footer frame frameset h1 h2 h3 h4 h5 h6 head header hgroup hr html i ins kbd label
  legend li link main map mark menu meta meter nav nobr noembed noframes noscript object ol optgroup output p param
  picture plaintext pre progress q rb rp rt rtc ruby s samp script search section slot small source span strike strong
  style sub summary sup table tbody td th thead time tr track tt u ul var video wbr xmp`.split(/\s+/));
const htmlElementTypes = new Map<string, typeof HTMLElement>([
  ["input", HTMLInputElement], ["textarea", HTMLTextAreaElement], ["option", HTMLOptionElement],
  ["br", HTMLBRElement], ["dialog", HTMLDialogElement],
  ["select", HTMLSelectElement], ["button", HTMLButtonElement], ["form", HTMLFormElement], ["label", HTMLLabelElement], ["iframe", HTMLIFrameElement],
  ["a", HTMLAnchorElement], ["canvas", HTMLCanvasElement], ["img", HTMLImageElement], ["script", HTMLScriptElement], ["style", HTMLStyleElement], ["link", HTMLLinkElement],
]);
const elementInterfaces = new Set<typeof HTMLElement>();

/** Makes `type` the interface of HTML elements with these local names and exposes it on windows. */
export function defineElementInterface(type: typeof HTMLElement, ...localNames: string[]): void {
  for (const name of localNames) htmlElementTypes.set(name, type);
  elementInterfaces.add(type);
  Object.defineProperty(type.prototype, Symbol.toStringTag, { value: type.name, configurable: true });
  builtinInterfaces = undefined;
}

function treeChanged(parent: Node, child: Node, inserted: boolean): void {
  documents.get(ownerOf(parent))!.windowElements = undefined;
  if (nodeState(parent).editable) updateEditability(child, inserted);
  selectionTreeChanged(ownerOf(parent));
  for (let node: Node | null = parent; node !== null; node = node.parentNode) {
    if (implementsNode(node, HTMLSelectElement)) {
      node.updateSelection();
      break;
    }
  }
  if (inserted) {
    insertedIntoSlots(parent, child);
    const connected = customElementsActive.enabled && child.isConnected;
    if (implementsNode(child, HTMLInputElement)) child.syncRadioGroup();
    if (implementsNode(child, HTMLStyleElement)) syncStyleText(child);
    if (implementsNode(child, HTMLLinkElement)) syncLinkSheet(child);
    if (implementsNode(child, HTMLScriptElement) && child.isConnected && !parserInsertedScripts.has(child)) {
      documents.get(child.ownerDocument)?.loadScript?.(child);
    }
    if (implementsNode(child, HTMLIFrameElement)) connectFrame(child);
    customElementInserted(child, connected);
    for (const node of shadowIncludingDescendants(child)) {
      if (implementsNode(node, HTMLInputElement) && node.type === "radio") node.syncRadioGroup();
      if (implementsNode(node, HTMLStyleElement)) syncStyleText(node);
      if (implementsNode(node, HTMLLinkElement)) syncLinkSheet(node);
      if (implementsNode(node, HTMLScriptElement) && node.isConnected && !parserInsertedScripts.has(node)) {
        documents.get(node.ownerDocument)?.loadScript?.(node);
      }
      if (implementsNode(node, HTMLIFrameElement)) connectFrame(node);
      customElementInserted(node, connected);
    }
  } else {
    const modals = documents.get(ownerOf(parent))?.modalDialogs;
    if (modals?.length) {
      for (const dialog of [...modals]) if (shadowIncludingContains(child, dialog)) leaveModal(dialog);
    }
    removedFromSlots(parent, child);
    const parentConnected = customElementsActive.enabled && parent.isConnected;
    if (implementsNode(child, HTMLIFrameElement)) disconnectFrame(child);
    if (isSheetOwner(child)) removeSheet(child);
    customElementRemoved(child, parentConnected);
    for (const node of shadowIncludingDescendants(child)) {
      if (implementsNode(node, HTMLIFrameElement)) disconnectFrame(node);
      if (isSheetOwner(node)) removeSheet(node);
      customElementRemoved(node, parentConnected);
    }
    const document = ownerOf(parent);
    const state = documents.get(document)!;
    popoverHooks.removed(document, child);
    state.inputDetached?.(child);
    const active = state.active;
    if (active !== null && shadowIncludingContains(child, active)) {
      finishComposition(document);
      state.focusRevision++;
      state.active = null;
      stateOn(active, ElementState.Focus | ElementState.FocusVisible, false);
      for (const host of focusHosts(active)) stateOn(host, ElementState.Focus, false);
      changeStateChain(state.focusChain, [], ElementState.FocusWithin);
      state.focusChain = [];
      publishSelection(document);
    }
  }
}

// DOM's slot assignment. oxreact-dom computes it and sends each slot's
// assigned nodes to the engine whenever they change.

type SlotState = { assigned: Node[]; manual: Node[] };
const slotStates = shared("document.slotStates", () => new WeakMap<Element, SlotState>());
const noSlotState: SlotState = { assigned: [], manual: [] };

function slotState(slot: HTMLSlotElement): SlotState {
  let state = slotStates.get(slot);
  if (state === undefined) slotStates.set(slot, state = { assigned: [], manual: [] });
  return state;
}

function isSlottable(node: Node): node is Element | Text {
  return implementsNode(node, Element) || implementsNode(node, Text);
}

/** The slots of a tree in tree order. A shadow root keeps them until a slot moves. */
function slotsIn(root: Node): HTMLSlotElement[] {
  const collect = () => [root, ...descendants(root)].filter((node): node is HTMLSlotElement => implementsNode(node, HTMLSlotElement));
  return implementsNode(root, ShadowRoot) ? shadowState(root).slots ??= collect() : collect();
}

function slotName(slot: Element): string { return slot.getAttributeNS(null, "name") ?? ""; }

/** DOM's "find a slot". */
function findSlot(slottable: Node, open = false): HTMLSlotElement | null {
  const parent = nodeState(slottable).parent;
  const shadow = parent === null ? undefined : nodeState(parent).shadow;
  if (shadow === undefined) return null;
  const state = shadowState(shadow);
  if (open && state.mode !== "open") return null;
  if (state.slotAssignment === "manual") {
    return slotsIn(shadow).find(slot => (slotStates.get(slot) ?? noSlotState).manual.includes(slottable)) ?? null;
  }
  const name = implementsNode(slottable, Element) ? slottable.getAttributeNS(null, "slot") ?? "" : "";
  return slotsIn(shadow).find(slot => slotName(slot) === name) ?? null;
}

/** DOM's "find slottables". */
function findSlottables(slot: HTMLSlotElement): Node[] {
  const root = rootOf(slot);
  const host = nodeState(root).host;
  if (host === undefined) return [];
  if (shadowState(root as ShadowRoot).slotAssignment === "manual") {
    return slotState(slot).manual.filter(node => nodeState(node).parent === host);
  }
  return childrenOf(host).filter(child => isSlottable(child) && findSlot(child) === slot);
}

/** DOM's "find flattened slottables". */
function findFlattenedSlottables(slot: HTMLSlotElement): Node[] {
  if (nodeState(rootOf(slot)).host === undefined) return [];
  const slottables = findSlottables(slot);
  const nodes = slottables.length !== 0 ? slottables : childrenOf(slot).filter(isSlottable);
  return nodes.flatMap(node => implementsNode(node, HTMLSlotElement) && nodeState(rootOf(node)).host !== undefined ?
    findFlattenedSlottables(node) : [node]);
}

/** DOM's "assign slottables". */
function assignSlottables(slot: HTMLSlotElement): void {
  const slottables = findSlottables(slot);
  const state = slotState(slot);
  const previous = state.assigned;
  if (slottables.length === previous.length && slottables.every((node, index) => node === previous[index])) return;
  signalSlotChange(slot);
  state.assigned = slottables;
  for (const node of previous) {
    if (nodeState(node).assignedSlot === slot && !slottables.includes(node)) nodeState(node).assignedSlot = null;
  }
  for (const node of slottables) nodeState(node).assignedSlot = slot;
  const journal = journalFor(slot);
  if (journal !== null) {
    const id = nodeId(slot);
    journal.record(Opcode.AssignSlot, id, 0, 0);
    for (const node of slottables) journal.record(Opcode.AssignSlot, id, nodeId(node), 0);
  }
}

function assignSlottablesForTree(root: Node): void {
  for (const slot of slotsIn(root)) assignSlottables(slot);
}

function assignASlot(slottable: Node): void {
  const slot = findSlot(slottable);
  if (slot !== null) assignSlottables(slot);
}

function hasSlot(node: Node): boolean {
  return implementsNode(node, HTMLSlotElement) || [...descendants(node)].some(child => implementsNode(child, HTMLSlotElement));
}

/** DOM's insertion steps for slots: the node's own slot, an emptied slot's fallback, and moved slots. */
function insertedIntoSlots(parent: Node, child: Node): void {
  const shadow = nodeState(parent).shadow;
  if (shadow !== undefined && shadowState(shadow).slotAssignment === "named" && isSlottable(child)) assignASlot(child);
  const root = rootOf(parent);
  if (!implementsNode(root, ShadowRoot)) return;
  if (implementsNode(parent, HTMLSlotElement) && slotState(parent).assigned.length === 0) signalSlotChange(parent);
  if (hasSlot(child)) {
    shadowState(root).slots = undefined;
    assignSlottablesForTree(root);
  }
}

function removedFromSlots(parent: Node, child: Node): void {
  const assigned = nodeState(child).assignedSlot;
  if (assigned) assignSlottables(assigned);
  const root = rootOf(parent);
  if (!implementsNode(root, ShadowRoot)) return;
  if (implementsNode(parent, HTMLSlotElement) && slotState(parent).assigned.length === 0) signalSlotChange(parent);
  if (hasSlot(child)) {
    shadowState(root).slots = undefined;
    assignSlottablesForTree(root);
    assignSlottablesForTree(child);
  }
}

/** The attribute change steps of slottables' `slot` and of slots' `name`. */
function slotAttributeChanged(element: Element, name: string, oldValue: string | null, value: string | null): void {
  if ((oldValue ?? "") === (value ?? "")) return;
  if (name === "slot") {
    const assigned = nodeState(element).assignedSlot;
    if (assigned) assignSlottables(assigned);
    assignASlot(element);
  } else if (name === "name" && implementsNode(element, HTMLSlotElement)) {
    const root = rootOf(element);
    if (implementsNode(root, ShadowRoot)) assignSlottablesForTree(root);
  }
}

type AssignedNodesOptions = { flatten?: boolean } | null;

export class HTMLSlotElement extends HTMLElement {
  declare name: string;

  assignedNodes(options?: AssignedNodesOptions): Node[] {
    return options?.flatten ? findFlattenedSlottables(this) : [...(slotStates.get(this) ?? noSlotState).assigned];
  }

  assignedElements(options?: AssignedNodesOptions): Element[] {
    return this.assignedNodes(options).filter((node): node is Element => implementsNode(node, Element));
  }

  /** Manual slot assignment: the slot's assigned nodes are these, while they are its host's children. */
  assign(...nodes: (Element | Text)[]): void {
    for (const node of nodes) {
      if (!implementsNode(node, Element) && !implementsNode(node, Text)) {
        throw new TypeError("Failed to execute 'assign' on 'HTMLSlotElement': The provided value is not of type '(Element or Text)'.");
      }
    }
    const state = slotState(this);
    for (const node of state.manual) nodeState(node).manualSlot = null;
    const assigned = new Set<Node>();
    const losing = new Set<HTMLSlotElement>();
    for (const node of nodes) {
      const previous = nodeState(node).manualSlot;
      if (previous && previous !== this) {
        const list = slotState(previous).manual;
        list.splice(list.indexOf(node), 1);
        losing.add(previous);
      }
      nodeState(node).manualSlot = this;
      assigned.add(node);
    }
    const manual = [...assigned];
    // Like Chromium, a changed manual assignment signals the slot, and a slot
    // that loses nodes to it signals and reassigns its own tree too.
    if (manual.length !== state.manual.length || manual.some((node, index) => node !== state.manual[index])) {
      signalSlotChange(this);
    }
    state.manual = manual;
    const root = rootOf(this);
    assignSlottablesForTree(root);
    for (const slot of losing) {
      signalSlotChange(slot);
      if (rootOf(slot) !== root) assignSlottablesForTree(rootOf(slot));
    }
  }
}
reflect(HTMLSlotElement.prototype, { name: "name" });
Object.defineProperty(HTMLSlotElement.prototype, Symbol.toStringTag, { value: "HTMLSlotElement", configurable: true });
htmlElementTypes.set("slot", HTMLSlotElement);

const templateContents = shared("document.templateContents", () => new WeakMap<TemplateElement, DocumentFragment>());

export class HTMLTemplateElement extends HTMLElement {
  get content(): DocumentFragment | undefined { return templateContents.get(this); }
}
Object.defineProperty(HTMLTemplateElement.prototype, Symbol.toStringTag, { value: "HTMLTemplateElement", configurable: true });
type TemplateElement = HTMLTemplateElement;
const TemplateElement = HTMLTemplateElement;

export class SVGElement extends Element {}

export class SVGGraphicsElement extends SVGElement {
  getBBox(): DOMRect {
    return wrapRect(nativeRead(this, 7) as Rect);
  }
}

export class SVGSVGElement extends SVGGraphicsElement {}

export class SVGTextContentElement extends SVGGraphicsElement {
  getComputedTextLength(): number {
    return nativeRead(this, 8) as number;
  }
}

const svgGraphics = new Set("a circle defs ellipse foreignObject g image line path polygon polyline rect marker pattern switch symbol use".split(" "));
const svgText = new Set(["text", "textPath", "tspan"]);

function createElementObject(name: string, namespace: string | null, id: number, owner: Document, prefix: string | null = null,
                             override?: typeof HTMLElement): Element {
  if (namespace === SVG_NAMESPACE) {
    const type = name === "svg" ? SVGSVGElement : svgText.has(name) ? SVGTextContentElement :
      svgGraphics.has(name) ? SVGGraphicsElement : SVGElement;
    return new type(name, namespace, id, owner, prefix);
  }
  const Type = override ?? (namespace === HTML_NAMESPACE ? (name === "template" ? TemplateElement : htmlElementTypes.get(name) ??
    (ordinaryHtmlElements.has(name) || isValidCustomElementName(name) ? HTMLElement : HTMLUnknownElement)) : Element);
  internalElement = true;
  try {
    return new Type(name, namespace, id, owner, prefix);
  } finally {
    internalElement = false;
  }
}

function recordElement(document: Document, id: number, name: string, namespace: string | null): void {
  const { journal } = documents.get(document)!;
  if (journal === null) return;
  const tag = journal.intern(AtomKind.Tag, name);
  const ns = namespace === null ? 0 : journal.intern(AtomKind.Namespace, namespace);
  journal.record(Opcode.CreateElement, id, tag, ns);
}

/** Template contents belong to an inert document in browsers, which has no custom element registry. */
export function inTemplateContents(node: Node): boolean {
  let root = node;
  while (root.parentNode !== null) root = root.parentNode;
  return nodeState(root).templateContent === true;
}

/** "Create an element" with the synchronous custom elements flag set, for a defined autonomous element. */
function constructCustomElement(document: Document, definition: CustomElementDefinition, localName: string,
                                prefix: string | null): Element {
  try {
    const result: unknown = Reflect.construct(definition.constructor, []);
    if (!(result instanceof HTMLElement) || !nodes.has(result)) {
      throw new TypeError("The custom element constructor did not return an HTMLElement");
    }
    if (result.hasAttributes()) fail("NotSupportedError", "A newly constructed custom element must not have attributes");
    if (result.hasChildNodes()) fail("NotSupportedError", "A newly constructed custom element must not have children");
    if (result.parentNode !== null) fail("NotSupportedError", "A newly constructed custom element must not have a parent");
    if (result.ownerDocument !== document) fail("NotSupportedError", "A newly constructed custom element belongs to another document");
    if (result.localName !== localName) fail("NotSupportedError", "A newly constructed custom element has another local name");
    (result as { prefix: string | null }).prefix = prefix;
    return result;
  } catch (error) {
    reportException(error);
    const element = document[createElementInternal](localName, HTML_NAMESPACE, prefix, HTMLUnknownElement);
    markFailed(element);
    return element;
  }
}

const createElementInternal: unique symbol = sharedSymbol("document.createElementInternal") as typeof createElementInternal;

export class Document extends ParentNode {
  constructor(journal: Journal | null = realmDocument === undefined ? new Journal() : journalFor(realmDocument), id = 0,
              quirks: QuirksMode = 0, allocator?: Allocator | null, html = false, contentType?: string) {
    super(id, NodeType.Document, null);
    let slots: Allocator | null = null;
    if (journal !== null) {
      slots = allocator ?? allocators.get(journal) ?? { nextSlot: 1 };
      allocators.set(journal, slots);
    }
    documents.set(this, {
      journal, quirks, allocator: slots, html, contentType: contentType ?? (html ? "text/html" : "application/xml"),
      view: null, active: null, focusChain: [], focusRevision: 0, focusVisible: false,
      keyboardModality: true, url: "about:blank", ready: "complete", sheetOwners: new Map(),
    });
  }

  get compatMode(): "CSS1Compat" | "BackCompat" { return documents.get(this)!.quirks === 2 ? "BackCompat" : "CSS1Compat"; }
  get contentType(): string { return documents.get(this)!.contentType; }
  get URL(): string { return documents.get(this)!.url; }
  get documentURI(): string { return this.URL; }
  // document.cookie presents the same empty jar as a browser with cookies disabled.
  get cookie(): string { return ""; }
  set cookie(_value: string) {}
  get readyState(): ReadyState { return documents.get(this)!.ready; }

  // The host reports window focus and occlusion through dispatchWindowState.
  // Documents without a window are neither focused nor visible.
  hasFocus(): boolean {
    const state = documents.get(this)!;
    if (state.view === null) return false;
    const path = ancestorsOfDocument(this);
    return documents.get(path[0])!.windowFocused !== false && path.slice(1).every(doc => {
      const owner = documents.get(doc)!.frameOwner!;
      return documents.get(owner.ownerDocument)!.active === owner && childDocument(owner) === doc;
    });
  }
  get visibilityState(): "visible" | "hidden" {
    const state = documents.get(this)!;
    return state.view === null || state.windowVisible === false ? "hidden" : "visible";
  }
  get hidden(): boolean { return this.visibilityState === "hidden"; }
  getSelection(): Selection | null {
    return documents.get(this)!.view === null ? null : documentSelection(this);
  }

  get scrollingElement(): Element | null {
    return documents.get(this)!.quirks === 2 ? this.body : this.documentElement;
  }

  get activeElement(): Element | null {
    const active = documents.get(this)!.active;
    if (active === null) return this.body ?? this.documentElement;
    // Focus inside a shadow tree shows as its host.
    const candidate = retarget(active, this) as Element;
    return rootOf(candidate) === this ? candidate : null;
  }

  get adoptedStyleSheets(): CSSStyleSheet[] { return documentAdopted(this).array; }
  set adoptedStyleSheets(value: Iterable<CSSStyleSheet>) { documentAdopted(this).replace(value); }
  get defaultView(): EventTarget | null { return documents.get(this)!.view; }
  get styleSheets(): StyleSheetList {
    const state = documents.get(this)!;
    return state.styleSheets ??= styleSheetList(() => {
      const list: CSSStyleSheet[] = [];
      for (const node of descendants(this)) if (isSheetOwner(node) && node.sheet !== null) list.push(node.sheet);
      return list;
    });
  }

  get documentElement(): Element | null { return this.firstElementChild; }
  get doctype(): DocumentType | null { return childrenOf(this).find((child) => implementsNode(child, DocumentType)) ?? null; }
  get head(): Element | null { return this.#htmlChild("head"); }
  get body(): Element | null { return this.#htmlChild("body") ?? this.#htmlChild("frameset"); }
  get scripts(): HTMLCollection<HTMLScriptElement> {
    return byTagNS(this, HTML_NAMESPACE, "script") as HTMLCollection<HTMLScriptElement>;
  }

  #titleElement(): Element | undefined {
    for (const node of descendants(this)) {
      if (implementsNode(node, Element) && node.namespaceURI === HTML_NAMESPACE && node.localName === "title") return node;
    }
  }
  get title(): string {
    return (this.#titleElement()?.textContent ?? "").replace(/[\t\n\f\r ]+/g, " ").replace(/^ | $/g, "");
  }
  set title(value: string) {
    let title = this.#titleElement();
    if (title === undefined) {
      const head = this.head;
      if (head === null) return;
      title = this.createElement("title");
      head.appendChild(title);
    }
    title.textContent = String(value);
  }

  #htmlChild(name: string): Element | null {
    const root = this.documentElement;
    if (root?.namespaceURI !== HTML_NAMESPACE || root.localName !== "html") return null;
    return [...root.children].find((child) => child.namespaceURI === HTML_NAMESPACE && child.localName === name) ?? null;
  }

  createElement(name: string, _options?: unknown): Element {
    if (arguments.length === 0) throw new TypeError("createElement requires a name");
    const { html } = documents.get(this)!;
    const localName = validateLocalName(html ? lowerAscii(String(name)) : String(name), true);
    const namespace = html ? HTML_NAMESPACE : null;
    const definition = lookupDefinition(this, namespace, localName);
    if (definition !== null) return constructCustomElement(this, definition, localName, null);
    return this[createElementInternal](localName, namespace, null);
  }

  createElementNS(namespace: string | null, name: string, _options?: unknown): Element {
    if (arguments.length < 2) throw new TypeError("createElementNS requires namespace and name");
    namespace = namespace == null || namespace === "" ? null : String(namespace);
    const { prefix, localName } = qualifiedName(namespace, String(name));
    const definition = lookupDefinition(this, namespace, localName);
    if (definition !== null) return constructCustomElement(this, definition, localName, prefix);
    return this[createElementInternal](localName, namespace, prefix);
  }

  [createElementInternal](name: string, namespace: string | null, prefix: string | null, override?: typeof HTMLElement): Element {
    const id = allocate(this);
    recordElement(this, id, name, namespace);
    const element = createElementObject(name, namespace, id, this, prefix, override);
    if (implementsNode(element, TemplateElement)) {
      const contents = new DocumentFragment(this, undefined, id);
      templateContents.set(element, contents);
      nodeState(contents).templateContent = true;
    }
    return element;
  }

  createTextNode(data: string): Text {
    if (arguments.length === 0) throw new TypeError("createTextNode requires data");
    return new Text(String(data), this);
  }

  createAttribute(localName: string): Attr {
    if (arguments.length === 0) throw new TypeError("createAttribute requires a name");
    const { html } = documents.get(this)!;
    const name = validateLocalName(html ? lowerAscii(String(localName)) : String(localName), false);
    return createAttr(this, { name, localName: name, prefix: null, namespaceURI: null, value: "" });
  }

  createAttributeNS(namespace: string | null, qualified: string): Attr {
    if (arguments.length < 2) throw new TypeError("createAttributeNS requires a namespace and a name");
    namespace = namespace == null || namespace === "" ? null : String(namespace);
    const name = String(qualified);
    const { prefix, localName } = qualifiedName(namespace, name);
    return createAttr(this, { name, localName, prefix, namespaceURI: namespace, value: "" });
  }

  createComment(data: string): Comment {
    if (arguments.length === 0) throw new TypeError("createComment requires data");
    return new Comment(String(data), this);
  }

  createDocumentFragment(): DocumentFragment { return new DocumentFragment(this); }
  createRange(): Range { return createRange(this); }
  createTreeWalker(root: Node, whatToShow = NodeFilter.SHOW_ALL, filter: Parameters<typeof treeWalker>[2] = null): TreeWalker {
    return treeWalker(root, whatToShow, filter);
  }
  createNodeIterator(root: Node, whatToShow = NodeFilter.SHOW_ALL, filter: Parameters<typeof nodeIterator>[2] = null): NodeIterator {
    if (arguments.length === 0) throw new TypeError("createNodeIterator requires a root");
    return nodeIterator(root, whatToShow, filter);
  }
  get implementation(): DOMImplementation {
    let implementation = implementations.get(this);
    if (implementation === undefined) implementations.set(this, implementation = new DOMImplementation(implementationToken, this));
    return implementation;
  }
  createEvent(interfaceName: string): Event { return createLegacyEvent(interfaceName); }
  getElementById(id: string): Element | null { return byId(this, String(id)); }
  getElementsByTagName(name: string): HTMLCollection<Element> { return byTag(this, String(name)); }
  getElementsByTagNameNS(namespace: string | null, name: string): HTMLCollection<Element> { return byTagNS(this, namespace, String(name)); }
  getElementsByClassName(names: string): HTMLCollection<Element> { return byClass(this, String(names)); }

  importNode<T extends Node>(node: T, deep = false): T {
    expectNode(node);
    if (implementsNode(node, Document)) fail("NotSupportedError", "Cannot import a Document");
    if (implementsNode(node, ShadowRoot)) fail("NotSupportedError", "Cannot import a shadow root");
    return cloneNodeInto(node, this, Boolean(deep)) as T;
  }

  adoptNode<T extends Node>(node: T): T {
    expectNode(node);
    if (implementsNode(node, Document)) fail("NotSupportedError", "Cannot adopt a Document");
    if (implementsNode(node, ShadowRoot)) fail("HierarchyRequestError", "Cannot adopt a shadow root");
    if (implementsNode(node, Attr)) {
      node.ownerElement?.removeAttributeNode(node);
      nodeState(node).owner = this;
      return node;
    }
    if (node.parentNode !== null) unlink(node.parentNode, node);
    adoptSubtree(this, node);
    return node;
  }

  // Of the editing commands, Oxreact runs selectAll, and copy and cut,
  // which write the platform clipboard as the shortcuts do. Like Chromium, a
  // script may run those two only during a user gesture.
  execCommand(commandId: string, _showUI = false, _value = ""): boolean {
    if (arguments.length === 0) throw new TypeError("execCommand requires a command");
    if (selectAllCommand(this, commandId)) {
      const focused = focusedElement(this);
      const now = (globalThis as { performance?: { now(): number } }).performance?.now() ?? 0;
      if (focused === null || !textControl(focused)) return selectAllContents(this, focused, now);
      menuEdit(this, "selectAll", now, focused);
      return true;
    }
    const command = clipboardCommand(this, commandId);
    if (command === null || !hasTransientActivation(this)) return false;
    const target = focusedElement(this) ?? this.body ?? this.documentElement;
    if (target === null) return false;
    const clock = globalThis as { performance?: { now(): number } };
    command(target, clock.performance?.now() ?? 0);
    return true;
  }

  queryCommandSupported(commandId: string): boolean {
    if (arguments.length === 0) throw new TypeError("queryCommandSupported requires a command");
    return selectAllCommand(this, commandId) || clipboardCommand(this, commandId) !== null;
  }

  queryCommandEnabled(commandId: string): boolean {
    if (arguments.length === 0) throw new TypeError("queryCommandEnabled requires a command");
    if (selectAllCommand(this, commandId)) {
      const focused = focusedElement(this);
      return focused !== null && textControl(focused) || selectAllRange(this, focused) !== null;
    }
    if (clipboardCommand(this, commandId) === null || !hasTransientActivation(this)) return false;
    const target = focusedElement(this);
    if (target !== null && clipboardControl(this, target)) return clipboardSelection(this, target) !== "";
    const clip = documentClip(this);
    return clip !== null && !clip.range.collapsed && (lowerAscii(String(commandId)) === "copy" || clip.host !== null);
  }
}

export class XMLDocument extends Document {}

const SUPPORTED_PARSER_TYPES = new Set([
  "text/html",
  "text/xml",
  "application/xml",
  "application/xhtml+xml",
  "image/svg+xml",
]);

export class DOMParser {
  parseFromString(string: string, type: string): Document {
    if (arguments.length < 2) {
      throw new TypeError("DOMParser.parseFromString requires 2 arguments");
    }
    const text = String(string);
    const mime = String(type);
    if (!SUPPORTED_PARSER_TYPES.has(mime)) {
      throw new TypeError(
        `Failed to execute 'parseFromString' on 'DOMParser': The provided value '${mime}' is not a valid enum value of type SupportedType.`,
      );
    }
    const bindings = realmDocument !== undefined ? documents.get(realmDocument)?.bindings : undefined;
    const url = realmDocument !== undefined ? documents.get(realmDocument)!.url : "about:blank";
    if (mime === "text/html") {
      if (bindings?.parseHtml === undefined) {
        fail("NotSupportedError", "HTML document parsing requires the document engine");
      }
      const parsed = bindings.parseHtml(text);
      const doc = new Document(null, 0, parsed.quirksMode, null, true, mime);
      documents.get(doc)!.url = url;
      materializeDocument(doc, parsed.nodes, true);
      return doc;
    }
    if (bindings?.parseXml === undefined) {
      fail("NotSupportedError", "XML document parsing requires the document engine");
    }
    const result = bindings.parseXml(text);
    const doc = new XMLDocument(null, 0, 0, null, false, mime);
    documents.get(doc)!.url = url;
    if (Array.isArray(result)) {
      materializeDocument(doc, result, false);
      return doc;
    }
    buildParserErrorDocument(doc, result.error, result.line, result.column);
    return doc;
  }
}

const implementationToken = Symbol("DOMImplementation constructor");
const implementations = new WeakMap<Document, DOMImplementation>();

function documentType(owner: Document, name: string, publicId: string, systemId: string): DocumentType {
  const id = allocate(owner);
  journalFor(owner)?.record(Opcode.CreateNode, id, NodeType.DocumentType, name);
  return new DocumentType(id, owner, name, publicId, systemId);
}

/** Creates documents without a browsing context, as DOMParser's are: inert and outside the journal. */
export class DOMImplementation {
  readonly #document: Document;

  constructor(token: symbol, document: Document) {
    if (token !== implementationToken) throw new TypeError("Illegal constructor");
    this.#document = document;
  }

  createDocumentType(name: string, publicId: string, systemId: string): DocumentType {
    if (arguments.length < 3) throw new TypeError("createDocumentType requires a name, a public ID and a system ID");
    name = String(name);
    if (/[\0\t\n\f\r >]/.test(name)) fail("InvalidCharacterError", "Invalid doctype name");
    return documentType(this.#document, name, String(publicId), String(systemId));
  }

  createDocument(namespace: string | null, qualified: string | null, doctype: DocumentType | null = null): XMLDocument {
    if (arguments.length < 2) throw new TypeError("createDocument requires a namespace and a qualified name");
    namespace = namespace == null || namespace === "" ? null : String(namespace);
    const name = qualified === null ? "" : String(qualified);
    if (doctype !== null && !implementsNode(doctype, DocumentType)) throw new TypeError("Expected a DocumentType");
    const contentType = namespace === HTML_NAMESPACE ? "application/xhtml+xml" :
      namespace === SVG_NAMESPACE ? "image/svg+xml" : "application/xml";
    const document = new XMLDocument(null, 0, 0, null, false, contentType);
    const element = name === "" ? null : document.createElementNS(namespace, name);
    if (doctype !== null) document.appendChild(doctype);
    if (element !== null) document.appendChild(element);
    return document;
  }

  createHTMLDocument(title?: string): Document {
    const document = new Document(null, 0, 0, null, true, "text/html");
    document.appendChild(documentType(document, "html", "", ""));
    const root = document.appendChild(document.createElement("html"));
    const head = root.appendChild(document.createElement("head"));
    if (title !== undefined) head.appendChild(document.createElement("title")).appendChild(document.createTextNode(String(title)));
    root.appendChild(document.createElement("body"));
    return document;
  }

  hasFeature(): boolean { return true; }
}
Object.defineProperty(DOMImplementation.prototype, Symbol.toStringTag, { value: "DOMImplementation", configurable: true });

const voidElements = new Set("area base br col embed hr img input link meta param source track wbr".split(" "));
const rawText = new Set("iframe noembed noframes plaintext script style xmp".split(" "));
function htmlEscape(value: string, attribute: boolean): string {
  value = value.replaceAll("&", "&amp;").replaceAll("\u00a0", "&nbsp;");
  return attribute ? value.replaceAll('"', "&quot;") : value.replaceAll("<", "&lt;").replaceAll(">", "&gt;");
}

function htmlChildren(node: Element): string {
  const parent = implementsNode(node, TemplateElement) ? node.content ?? node : node;
  return [...parent.childNodes].map(serializeHTML).join("");
}

function htmlStartTag(node: Element): string {
  const name = node.prefix === null ? node.localName : node.prefix + ":" + node.localName;
  let html = "<" + name;
  for (const attribute of attributeRecords(node)) {
    html += " " + attribute.name + '="' + htmlEscape(attribute.value, true) + '"';
  }
  return html + ">";
}

function serializeHTML(node: Node): string {
  if (implementsNode(node, Text)) {
    const parent = node.parentElement;
    return parent?.namespaceURI === HTML_NAMESPACE && rawText.has(parent.localName) ? node.data : htmlEscape(node.data, false);
  }
  if (implementsNode(node, Comment)) return "<!--" + node.data + "-->";
  if (implementsNode(node, DocumentType)) return "<!DOCTYPE " + node.name + ">";
  if (!implementsNode(node, Element)) return "";
  const name = node.prefix === null ? node.localName : node.prefix + ":" + node.localName;
  const html = htmlStartTag(node);
  return node.namespaceURI === HTML_NAMESPACE && voidElements.has(node.localName) ?
    html : html + htmlChildren(node) + "</" + name + ">";
}

function xmlEscape(value: string, attribute: boolean): string {
  value = value.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;");
  return attribute ? value.replaceAll('"', "&quot;") : value;
}

function xmlChildren(node: Element): string {
  const parent = implementsNode(node, TemplateElement) ? node.content ?? node : node;
  return [...parent.childNodes].map(serializeXML).join("");
}

function serializeXML(node: Node): string {
  if (implementsNode(node, Text)) return xmlEscape(node.data, false);
  if (implementsNode(node, Comment)) return "<!--" + node.data + "-->";
  if (implementsNode(node, DocumentType)) return "<!DOCTYPE " + node.name + ">";
  if (!implementsNode(node, Element)) return "";
  const name = node.prefix === null ? node.localName : node.prefix + ":" + node.localName;
  let xml = "<" + name;
  for (const attribute of attributeRecords(node)) {
    xml += " " + attribute.name + '="' + xmlEscape(attribute.value, true) + '"';
  }
  const children = xmlChildren(node);
  return children === "" ? xml + "/>" : xml + ">" + children + "</" + name + ">";
}

for (const name of [...globalEventHandlers, "visibilitychange", "slotchange"]) {
  reflectedEvent(Document.prototype, name);
}
for (const name of globalEventHandlers) {
  reflectedEvent(SVGElement.prototype, name);
  // Window keeps its own onerror, which takes the error's five arguments.
  if (name !== "error") reflectedEvent(Window.prototype, name);
}
reflectedEvent(ShadowRoot.prototype, "slotchange");
reflectedEvent(Window.prototype, "unhandledrejection");
reflectedEvent(Window.prototype, "rejectionhandled");

// Constructed stylesheets and the adoptedStyleSheets of documents and shadow roots.

type ConstructedState = {
  id: number;
  document: Document;
  count: number;
  raw: boolean;
  rules?: readonly string[];
  adopters: Set<Document | ShadowRoot>;
};
const constructedStates = new WeakMap<CSSStyleSheet, ConstructedState>();
const releasedSheets = new FinalizationRegistry<{ journal: Journal; id: number }>(({ journal, id }) => journal.release(id));

installConstructedSheets((sheet, media) => {
  const document = realmDocument ?? defaultDocument();
  const journal = journalFor(document);
  const id = allocate(document);
  if (journal !== null && id !== 0) {
    journal.record(Opcode.CreateSheet, id, media === "" ? NO_STRING : media, 0);
    releasedSheets.register(sheet, { journal, id });
  }
  const state: ConstructedState = { id, document, count: 0, raw: false, adopters: new Set() };
  constructedStates.set(sheet, state);
  const insert = (index: number, rule: string) => {
    if (id !== 0) journal?.record(Opcode.SheetInsert, id, index, rule);
    state.count++;
  };
  const remove = (index: number) => {
    if (id !== 0) journal?.record(Opcode.SheetDelete, id, index, 0);
    state.count--;
  };
  const engine = () => {
    const host = documents.get(document)!.cssom;
    if (host === undefined) fail("NotSupportedError", "Stylesheet rules require the document engine");
    return host;
  };
  const constructed: Constructed = {
    replacing: false,
    replace(text) {
      while (state.count !== 0) remove(state.count - 1);
      state.raw = text !== "";
      state.rules = state.raw ? undefined : [];
      if (state.raw) insert(0, text);
    },
    disabledChanged() {
      for (const scope of state.adopters) adoptedOf(scope).sync();
    },
    queue: task => queueDocumentTask(document, task),
  };
  return {
    constructed,
    source: {
      read() {
        if (!state.raw) return state.rules ?? [];
        const host = engine();
        flushDocument(document);
        const serialized = host.query(10, id) as string[];
        while (state.count !== 0) remove(state.count - 1);
        for (const [index, rule] of serialized.entries()) insert(index, rule);
        state.raw = false;
        return state.rules = serialized;
      },
      parse: rule => engine().cssParseRule(rule),
      insert,
      remove,
    },
  };
});

type AdoptedSheets = {
  /** The ObservableArray that adoptedStyleSheets returns. */
  readonly array: CSSStyleSheet[];
  replace(value: Iterable<CSSStyleSheet>): void;
  /** Sends the enabled sheets to the engine. */
  sync(): void;
};
const adoptedLists = new WeakMap<Document | ShadowRoot, AdoptedSheets>();

function adoptedOf(scope: Document | ShadowRoot): AdoptedSheets {
  return implementsNode(scope, ShadowRoot) ? shadowState(scope).adopted : documentAdopted(scope);
}

function documentAdopted(document: Document): AdoptedSheets {
  let adopted = adoptedLists.get(document);
  if (adopted === undefined) adoptedLists.set(document, adopted = adoptedSheets(document));
  return adopted;
}

function arrayIndex(key: PropertyKey): number | null {
  if (typeof key !== "string") return null;
  const index = Number(key);
  return Number.isInteger(index) && index >= 0 && index < 0xffff_ffff && String(index) === key ? index : null;
}

function adoptedSheets(scope: Document | ShadowRoot): AdoptedSheets {
  const backing: CSSStyleSheet[] = [];
  let adopters = new Set<CSSStyleSheet>();
  const check = (value: unknown): CSSStyleSheet => {
    if (!(value instanceof CSSStyleSheet)) {
      throw new TypeError("Failed to convert value to 'CSSStyleSheet'.");
    }
    const state = constructedStates.get(value);
    if (state === undefined || !isConstructed(value)) {
      throw new DOMException("Can't adopt non-constructed stylesheets.", "NotAllowedError");
    }
    if (state.document !== ownerOf(scope)) {
      throw new DOMException("Sharing constructed stylesheets in multiple documents is not allowed", "NotAllowedError");
    }
    return value;
  };
  const adopted: AdoptedSheets = {
    array: new Proxy(backing, {
      set(target, key, value, receiver) {
        const index = arrayIndex(key);
        if (index !== null) {
          if (index > target.length) return false;
          target[index] = check(value);
          adopted.sync();
          return true;
        }
        if (key === "length") {
          const length = Number(value);
          if (!Number.isInteger(length) || length < 0 || length > target.length) {
            if (length === target.length) return true;
            throw new RangeError("adoptedStyleSheets can only be shortened by setting length");
          }
          target.length = length;
          adopted.sync();
          return true;
        }
        return Reflect.set(target, key, value, receiver);
      },
      defineProperty(target, key, descriptor) {
        const index = arrayIndex(key);
        if (index === null) return Reflect.defineProperty(target, key, descriptor);
        if (index > target.length || !("value" in descriptor)) return false;
        target[index] = check(descriptor.value);
        adopted.sync();
        return true;
      },
      deleteProperty(target, key) {
        const index = arrayIndex(key);
        if (index === null) return Reflect.deleteProperty(target, key);
        if (index !== target.length - 1) return false;
        target.length = index;
        adopted.sync();
        return true;
      },
    }),
    replace(value) {
      if (value === null || typeof value !== "object" || typeof (value as Iterable<unknown>)[Symbol.iterator] !== "function") {
        throw new TypeError("The provided value cannot be converted to a sequence.");
      }
      const sheets = Array.from(value as Iterable<unknown>, check);
      backing.length = 0;
      backing.push(...sheets);
      adopted.sync();
    },
    sync() {
      const current = new Set(backing);
      for (const sheet of adopters) if (!current.has(sheet)) constructedStates.get(sheet)?.adopters.delete(scope);
      for (const sheet of current) constructedStates.get(sheet)?.adopters.add(scope);
      adopters = current;
      const journal = journalFor(scope);
      if (journal === null) return;
      const id = nodeId(scope);
      journal.record(Opcode.AdoptSheet, id, 0, 0);
      for (const sheet of backing) {
        const state = constructedStates.get(sheet)!;
        if (!sheet.disabled && state.id !== 0) journal.record(Opcode.AdoptSheet, id, state.id, 0);
      }
    },
  };
  return adopted;
}

installShadowTrees({
  root: target => nodes.has(target as Node) ? rootOf(target as Node) : null,
  host: node => nodes.has(node as Node) ? nodeState(node as Node).host ?? null : null,
  closed: root => implementsNode(root, ShadowRoot) && shadowState(root).mode === "closed",
  includes: (ancestor, node) => nodes.has(node as Node) && shadowIncludingContains(ancestor as Node, node as Node),
  assigned: node => nodes.has(node as Node) && Boolean(nodeState(node as Node).assignedSlot),
});

ceReactions(Node.prototype, ["nodeValue", "textContent", "appendChild", "insertBefore", "removeChild", "replaceChild", "normalize", "cloneNode"]);
ceReactions(ParentNode.prototype, ["append", "prepend", "replaceChildren"]);
ceReactions(CharacterData.prototype, ["before", "after", "replaceWith", "remove"]);
ceReactions(DocumentType.prototype, ["remove"]);
ceReactions(Element.prototype, ["before", "after", "replaceWith", "remove", "innerHTML", "insertAdjacentElement", "insertAdjacentText",
  "insertAdjacentHTML", "id", "className", "setAttribute", "setAttributeNS", "removeAttribute", "removeAttributeNS", "toggleAttribute"]);
ceReactions(HTMLElement.prototype, ["innerText", "tabIndex"]);
ceReactions(Document.prototype, ["createElement", "createElementNS", "importNode", "adoptNode", "title"]);
ceReactions(CSSStyleDeclaration.prototype, ["cssText", "setProperty", "removeProperty"]);
ceReactions(Element.prototype, ["setAttributeNode", "setAttributeNodeNS", "removeAttributeNode"]);
ceReactions(Attr.prototype, ["value", "nodeValue"]);
ceReactions(NamedNodeMap.prototype, ["setNamedItem", "setNamedItemNS", "removeNamedItem", "removeNamedItemNS"]);
ceReactions(Range.prototype, ["deleteContents", "extractContents", "cloneContents", "insertNode", "surroundContents", "createContextualFragment"]);

function attributeKey(namespace: string | null, localName: string): string { return `${namespace ?? ""}\0${localName}`; }

function attributeAtomFor(journal: Journal, attribute: Attribute): number {
  return attribute.namespaceURI === null ? journal.intern(AtomKind.Attribute, attribute.name) :
    journal.intern(AtomKind.QualifiedAttribute, attributeKey(attribute.namespaceURI, attribute.name));
}

const STYLE_KEY = attributeKey(null, "style");

// Chromium keeps a style attribute that the CSSOM created out of the element's
// attribute list until something reads the attribute or the whole list, so
// an attribute added in between comes first: KaTeX sets a symbol's margin
// before its class and Chromium serializes `class` before `style`. These
// elements hold such an attribute, which stays last until it is read.
const unsyncedStyles = new WeakSet<Element>();

/** The element's attributes, with the style attribute read when `key` names it. */
function attributesFor(element: Element, key: string): Map<string, Attribute> | undefined {
  if (key === STYLE_KEY) unsyncedStyles.delete(element);
  return nodeState(element).attributes;
}

function storeAttribute(element: Element, attribute: Attribute): void {
  const attributes = nodeState(element).attributes ??= new Map();
  const key = attributeKey(attribute.namespaceURI, attribute.localName);
  const added = !attributes.has(key);
  attributes.set(key, attribute);
  const style = attributes.get(STYLE_KEY);
  if (added && key !== STYLE_KEY && style !== undefined && unsyncedStyles.has(element)) {
    attributes.delete(STYLE_KEY);
    attributes.set(STYLE_KEY, style);
  }
}

function invalidateWindowName(element: Element, attribute: Attribute): void {
  if (attribute.namespaceURI === null && (attribute.localName === "id" || attribute.localName === "name")) {
    documents.get(element.ownerDocument)!.windowElements = undefined;
  }
}

function writeAttribute(element: Element, attribute: Attribute, initial = false): void {
  const oldValue = initial ? null : element.getAttributeNS(attribute.namespaceURI, attribute.localName);
  storeAttribute(element, attribute);
  invalidateWindowName(element, attribute);
  const journal = journalFor(element);
  if (journal !== null) {
    journal.record(Opcode.SetAttr, nodeId(element), attributeAtomFor(journal, attribute), attribute.value);
  }
  if (!initial) {
    queueMutation(element, { type: "attributes", name: attribute.localName, namespace: attribute.namespaceURI, oldValue });
    customElementAttributeChanged(element, attribute.localName, oldValue, attribute.value, attribute.namespaceURI);
    if (attribute.namespaceURI === null) slotAttributeChanged(element, attribute.localName, oldValue, attribute.value);
  }
  if (attribute.namespaceURI === null && element instanceof HTMLElement) element[attributeChanged](attribute.name, oldValue);
}

function eraseAttribute(element: Element, attribute: Attribute): void {
  const key = attributeKey(attribute.namespaceURI, attribute.localName);
  detachAttr(element, key, attribute);
  nodeState(element).attributes!.delete(key);
  invalidateWindowName(element, attribute);
  const journal = journalFor(element);
  if (journal !== null) {
    journal.record(Opcode.RemoveAttr, nodeId(element), attributeAtomFor(journal, attribute), 0);
  }
  queueMutation(element, { type: "attributes", name: attribute.localName, namespace: attribute.namespaceURI, oldValue: attribute.value });
  customElementAttributeChanged(element, attribute.localName, attribute.value, null, attribute.namespaceURI);
  if (attribute.namespaceURI === null) slotAttributeChanged(element, attribute.localName, attribute.value, null);
  if (attribute.namespaceURI === null && element instanceof HTMLElement) element[attributeChanged](attribute.name, attribute.value);
}

function unlink(parent: Node, child: Node, suppressObserver = false, syncText = true): void {
  const journal = journalFor(parent);
  const previous = suppressObserver ? null : child.previousSibling;
  const next = suppressObserver ? null : child.nextSibling;
  observeDetachedSubtree(child, parent);
  nodeIteratorsBeforeRemove(child);
  detach(parent, child);
  journal?.record(Opcode.Remove, nodeId(parent), nodeId(child), 0);
  if (!suppressObserver) queueMutation(parent, { type: "childList", added: [], removed: [child], previous, next });
  treeChanged(parent, child, false);
  if (syncText && implementsNode(parent, HTMLStyleElement) && implementsNode(child, Text)) syncStyleText(parent, true);
}

function cloneNodeInto(source: Node, targetDoc: Document, deep: boolean, upgrade = true): Node {
  let clone: Node;
  if (implementsNode(source, Attr)) {
    const { name, localName, prefix, namespaceURI, value } = source;
    return createAttr(targetDoc, { name, localName, prefix, namespaceURI, value });
  }
  if (implementsNode(source, Element)) {
    clone = targetDoc[createElementInternal](source.localName, source.namespaceURI, source.prefix);
    const definition = upgrade ? lookupDefinition(targetDoc, source.namespaceURI, source.localName) : null;
    if (definition !== null) enqueueUpgrade(clone as Element, definition);
    for (const attribute of attributeRecords(source)) writeAttribute(clone as Element, { ...attribute }, true);
    if (implementsNode(source, HTMLInputElement) && implementsNode(clone, HTMLInputElement)) source[cloneInput](clone);
    const shadow = nodeState(source).shadow;
    if (shadow !== undefined && shadowState(shadow).clonable) {
      const { mode, delegatesFocus, slotAssignment, serializable, declarative } = shadowState(shadow);
      const root = attachShadowRoot(clone as Element, { mode, delegatesFocus, slotAssignment, clonable: true, serializable });
      shadowState(root).declarative = declarative;
      for (const child of childrenOf(shadow)) root.appendChild(cloneNodeInto(child, targetDoc, true, upgrade));
    }
  } else if (implementsNode(source, Text)) clone = targetDoc.createTextNode(source.data);
  else if (implementsNode(source, Comment)) clone = targetDoc.createComment(source.data);
  else if (implementsNode(source, DocumentType)) {
    const id = allocate(targetDoc);
    journalFor(targetDoc)?.record(Opcode.CreateNode, id, NodeType.DocumentType, source.name);
    clone = new DocumentType(id, targetDoc, source.name, source.publicId, source.systemId);
  } else if (implementsNode(source, Document)) {
    const { journal, quirks, allocator, html, contentType } = documents.get(source)!;
    clone = implementsNode(source, XMLDocument)
      ? new XMLDocument(journal, 0, quirks, allocator, html, contentType)
      : new Document(journal, 0, quirks, allocator, html, contentType);
  } else clone = targetDoc.createDocumentFragment();
  if (deep) {
    for (const child of source.childNodes) clone.appendChild(cloneNodeInto(child, targetDoc, true, upgrade));
    if (implementsNode(source, TemplateElement) && implementsNode(clone, TemplateElement) && source.content && clone.content) {
      for (const child of source.content.childNodes) clone.content.appendChild(cloneNodeInto(child, targetDoc, true, false));
    }
  }
  return clone;
}

function recordSubtree(journal: Journal, allocateId: () => number, node: Node,
                       onNode?: (node: Node, id: number, parentId: number) => void, parentId = 0): number {
  const id = allocateId();
  onNode?.(node, id, parentId);
  const state = nodeState(node);
  if (implementsNode(node, Element)) {
    const tag = journal.intern(AtomKind.Tag, node.localName);
    const ns = node.namespaceURI === null ? 0 : journal.intern(AtomKind.Namespace, node.namespaceURI);
    journal.record(Opcode.CreateElement, id, tag, ns);
    for (const attribute of state.attributes?.values() ?? []) {
      journal.record(Opcode.SetAttr, id, attributeAtomFor(journal, attribute), attribute.value);
    }
    if (state.editable) journal.record(Opcode.SetState, id, ElementState.Editable, ElementState.Editable);
    if (implementsNode(node, HTMLInputElement) || implementsNode(node, HTMLTextAreaElement) || implementsNode(node, HTMLSelectElement)) {
      const value = node.value;
      if (value !== "") journal.record(Opcode.SetValue, id, value, 0);
    }
    if (implementsNode(node, HTMLInputElement)) {
      if (node.checked) journal.record(Opcode.SetState, id, ElementState.Checked, ElementState.Checked);
      if (node.indeterminate) journal.record(Opcode.SetState, id, ElementState.Indeterminate, ElementState.Indeterminate);
    }
    if (implementsNode(node, HTMLOptionElement) && node.selected) {
      journal.record(Opcode.SetState, id, ElementState.Selected, ElementState.Selected);
    }
    if (node instanceof HTMLElement) {
      if (node.hasAttribute("disabled") && (implementsNode(node, HTMLInputElement) || implementsNode(node, HTMLTextAreaElement) ||
          implementsNode(node, HTMLSelectElement) || implementsNode(node, HTMLOptionElement) || implementsNode(node, HTMLButtonElement) ||
          node.localName === "fieldset" || node.localName === "optgroup")) {
        journal.record(Opcode.SetState, id, ElementState.Disabled, ElementState.Disabled);
      }
      if (node.hasAttribute("readonly") && (implementsNode(node, HTMLInputElement) || implementsNode(node, HTMLTextAreaElement))) {
        journal.record(Opcode.SetState, id, ElementState.ReadOnly, ElementState.ReadOnly);
      }
    }
    if (implementsNode(node, TemplateElement) && node.content !== undefined) {
      const contentId = allocateId();
      onNode?.(node.content, contentId, 0);
      journal.record(Opcode.CreateNode, contentId, NodeType.DocumentFragment, id);
      for (const child of childrenOf(node.content)) {
        const childId = recordSubtree(journal, allocateId, child, onNode, contentId);
        journal.record(Opcode.Insert, contentId, childId, 0);
      }
    }
    if (state.shadow !== undefined) {
      const rootId = allocateId();
      onNode?.(state.shadow, rootId, id);
      journal.record(Opcode.AttachShadow, rootId, id, 0);
      for (const child of childrenOf(state.shadow)) {
        const childId = recordSubtree(journal, allocateId, child, onNode, rootId);
        journal.record(Opcode.Insert, rootId, childId, 0);
      }
    }
  } else if (implementsNode(node, Text)) {
    journal.record(Opcode.CreateText, id, node.data, 0);
  } else if (implementsNode(node, Comment)) {
    journal.record(Opcode.CreateNode, id, NodeType.Comment, node.data);
  } else if (implementsNode(node, DocumentType)) {
    journal.record(Opcode.CreateNode, id, NodeType.DocumentType, node.name);
  } else if (implementsNode(node, DocumentFragment)) {
    journal.record(Opcode.CreateNode, id, NodeType.DocumentFragment, NO_STRING);
  }
  for (const child of childrenOf(node)) {
    const childId = recordSubtree(journal, allocateId, child, onNode, id);
    journal.record(Opcode.Insert, id, childId, 0);
  }
  return id;
}

function setOwnerSubtree(targetDoc: Document, root: Node): void {
  const pending: Node[] = [root];
  while (pending.length !== 0) {
    const current = pending.pop()!;
    const state = nodeState(current);
    state.owner = targetDoc;
    for (const child of state.children ?? noChildren) pending.push(child);
    if (implementsNode(current, TemplateElement) && current.content !== undefined) pending.push(current.content);
    if (state.shadow !== undefined) pending.push(state.shadow);
  }
}

function demoteSubtree(sourceJournal: Journal, targetDoc: Document, root: Node): void {
  const tracker = runtimeNodes.get(sourceJournal);
  const detachAndRelease = (node: Node) => {
    const state = nodeState(node);
    const id = state.id;
    for (const child of [...(state.children ?? noChildren)]) {
      const childId = nodeState(child).id;
      if (id !== 0 && childId !== 0) sourceJournal.record(Opcode.Remove, id, childId, 0);
      detachAndRelease(child);
    }
    if (implementsNode(node, TemplateElement) && node.content !== undefined) {
      detachAndRelease(node.content);
    }
    if (state.shadow !== undefined) detachAndRelease(state.shadow);
    if (id !== 0 && !implementsNode(node, Document)) {
      if (state.tracked !== undefined) {
        tracker?.pendingImages?.delete(id);
        state.tracked.tracker.cleanup.unregister(state.tracked);
        tracker?.index.delete(id);
        state.tracked = undefined;
      }
      sourceJournal.release(id);
      state.id = 0;
    }
    state.owner = targetDoc;
  };
  detachAndRelease(root);
}

function adoptSubtree(targetDoc: Document, root: Node): void {
  const oldDocument = ownerOf(root);
  if (oldDocument === targetDoc) return;
  const sourceJournal = journalFor(root);
  const targetJournal = journalFor(targetDoc);
  if (sourceJournal !== null && sourceJournal !== targetJournal) {
    demoteSubtree(sourceJournal, targetDoc, root);
  }
  if (targetJournal !== null && sourceJournal !== targetJournal) {
    recordSubtree(targetJournal, () => allocate(targetDoc), root, (node, id, parentId) => {
      const state = nodeState(node);
      state.owner = targetDoc;
      state.id = id;
      rememberNode(targetJournal, state, node, true);
      if (implementsNode(node, HTMLImageElement)) node[trackImageRequest](true);
      if (state.tracked !== undefined) state.tracked.parent = parentId;
    });
    // Slots list their assigned nodes once every node has an id.
    for (const node of shadowIncludingDescendants(root)) {
      if (!implementsNode(node, HTMLSlotElement)) continue;
      const assigned = slotStates.get(node)?.assigned ?? [];
      if (assigned.length === 0) continue;
      targetJournal.record(Opcode.AssignSlot, nodeId(node), 0, 0);
      for (const slotted of assigned) targetJournal.record(Opcode.AssignSlot, nodeId(node), nodeId(slotted), 0);
    }
  } else if (sourceJournal === targetJournal) {
    setOwnerSubtree(targetDoc, root);
  }
  for (const node of [root, ...shadowIncludingDescendants(root)]) {
    // Adopted stylesheets belong to their document, so a moved shadow root drops them.
    if (implementsNode(node, ShadowRoot)) shadowState(node).adopted.replace([]);
    if (customElementsActive.enabled) customElementAdopted(node, oldDocument, targetDoc);
  }
}

function mutate(parent: Node, incoming: readonly Node[], before: Node | null, removed: readonly Node[] = []): void {
  if (!implementsNode(parent, ParentNode)) fail("HierarchyRequestError", "This node cannot have children");
  if (before !== null) {
    expectNode(before);
    if (before.parentNode !== parent) fail("NotFoundError", "The reference node is not a child");
  }
  const targetDoc = ownerOf(parent);
  const journal = journalFor(parent);
  const children = new Set<Node>();
  for (const child of incoming) {
    expectNode(child);
    if (shadowIncludingContains(child, parent) || implementsNode(child, Document) ||
        implementsNode(child, DocumentType) && !implementsNode(parent, Document) || implementsNode(child, Attr)) {
      fail("HierarchyRequestError", "Cannot insert an ancestor or this node kind into its descendant");
    }
    for (const item of implementsNode(child, DocumentFragment) ? child.childNodes : [child]) {
      children.delete(item);
      children.add(item);
    }
  }

  const replacing = new Set([...removed, ...children]);
  let reference = before;
  while (reference !== null && replacing.has(reference)) reference = reference.nextSibling;
  if (implementsNode(parent, Document)) {
    const remaining = [...parent.childNodes].filter((child) => !replacing.has(child));
    remaining.splice(reference === null ? remaining.length : remaining.indexOf(reference), 0, ...children);
    const root = remaining.findIndex((child) => implementsNode(child, Element));
    const doctype = remaining.findIndex((child) => implementsNode(child, DocumentType));
    if (remaining.some((child, index) => implementsNode(child, Text) ||
        implementsNode(child, Element) && index !== root || implementsNode(child, DocumentType) && index !== doctype) ||
        root !== -1 && doctype > root) {
      fail("HierarchyRequestError", "Invalid document children");
    }
  }

  for (const child of removed) unlink(parent, child, true, false);
  for (const fragment of incoming) {
    if (implementsNode(fragment, DocumentFragment) && fragment.hasChildNodes()) {
      const detached = [...fragment.childNodes];
      for (const child of detached) unlink(fragment, child, true);
      queueMutation(fragment, { type: "childList", added: [], removed: detached, previous: null, next: null });
    }
  }
  const added = [...children];
  for (const child of children) {
    if (child.parentNode !== null) unlink(child.parentNode, child, false, child.parentNode !== parent);
    if (ownerOf(child) !== targetDoc) adoptSubtree(targetDoc, child);
    insert(parent, child, reference);
    journal?.record(Opcode.Insert, nodeId(parent), nodeId(child), reference === null ? 0 : nodeId(reference));
    treeChanged(parent, child, true);
  }
  if (implementsNode(parent, HTMLStyleElement) && (added.some(node => implementsNode(node, Text)) || removed.some(node => implementsNode(node, Text)))) {
    syncStyleText(parent, true);
  }
  if (added.length !== 0 || removed.length !== 0) {
    const previous = added.length > 0 ? added[0].previousSibling :
      reference !== null ? reference.previousSibling : parent.lastChild;
    queueMutation(parent, { type: "childList", added, removed: [...removed], previous, next: reference });
  }
}

function replaceParsedChildren(parent: ParentNode, added: Node[]): void {
  const state = nodeState(parent);
  const removed = (state.children ?? noChildren).slice();
  const journal = journalFor(parent);
  const id = nodeId(parent);
  for (const child of removed) unlink(parent, child, true, false);
  // The parser only produces fresh nodes owned by this document.
  for (const child of added) {
    const childId = linkFreshChild(parent, state, child);
    journal?.record(Opcode.Insert, id, childId, 0);
    treeChanged(parent, child, true);
  }
  if (implementsNode(parent, HTMLStyleElement) && (added.some(node => implementsNode(node, Text)) || removed.some(node => implementsNode(node, Text)))) {
    syncStyleText(parent, true);
  }
  if (added.length !== 0 || removed.length !== 0) {
    const previous = added.length > 0 ? added[0].previousSibling : parent.lastChild;
    queueMutation(parent, { type: "childList", added, removed, previous, next: null });
  }
}

function linkFreshChild(parent: Node, parentState: NodeState, child: Node): number {
  const state = nodeState(child);
  (parentState.children ??= []).push(child);
  state.parent = parent;
  if (state.tracked !== undefined) state.tracked.parent = parentState.id;
  return state.id;
}

function detach(parent: Node, child: Node): void {
  const state = nodeState(child);
  if (state.parent !== parent) {
    throw new Error("Cannot remove a node from a different parent");
  }
  const siblings = nodeState(parent).children!;
  const index = siblings.indexOf(child);
  rangesBeforeRemove(child, parent, index);
  siblings.splice(index, 1);
  state.parent = null;
  if (state.tracked !== undefined) state.tracked.parent = 0;
}

function insert(parent: Node, child: Node, before: Node | null): void {
  if (parent.nodeType !== ELEMENT && parent.nodeType !== NodeType.Document &&
      parent.nodeType !== NodeType.DocumentFragment) {
    throw new Error("Cannot insert into a node with no children");
  }
  if (child.nodeType === NodeType.Document || nodeState(child).templateContent ||
      (before !== null && before.parentNode !== parent)) {
    throw new Error("Invalid journal insertion");
  }
  for (let ancestor: Node | null = parent; ancestor !== null; ancestor = ancestor.parentNode) {
    if (ancestor === child) {
      throw new Error("Cannot append an ancestor to its descendant");
    }
  }
  if (before === child) {
    return;
  }

  const oldParent = child.parentNode;
  if (oldParent !== null) {
    detach(oldParent, child);
  }
  const parentState = nodeState(parent);
  const childState = nodeState(child);
  const siblings = parentState.children ??= [];
  const index = before === null ? siblings.length : siblings.indexOf(before);
  if (before !== null) rangesAfterInsert(parent, index);
  siblings.splice(index, 0, child);
  childState.parent = parent;
  // A standalone document gets its journal ID on its first insertion.
  if (childState.tracked !== undefined) childState.tracked.parent = nodeId(parent);

  const owner = implementsNode(parent, Document) ? parent : parent.ownerDocument;
  if (owner !== child.ownerDocument) {
    const pending = [child];
    while (pending.length !== 0) {
      const state = nodeState(pending.pop()!);
      state.owner = owner;
      for (const descendant of state.children ?? noChildren) {
        pending.push(descendant);
      }
      if (state.shadow !== undefined) pending.push(state.shadow);
    }
  }
}

function applyAttribute(node: Node, atom: JournalAtom, value: string | null): void {
  if (!implementsNode(node, Element)) {
    throw new Error("Journal attributes require an element");
  }
  let name = atom.text;
  let namespace = "";
  let localName = name;
  if (atom.kind === AtomKind.QualifiedAttribute) {
    const separator = atom.text.indexOf("\0");
    namespace = atom.text.slice(0, separator);
    name = atom.text.slice(separator + 1);
    localName = name.slice(name.indexOf(":") + 1);
  }

  const key = attributeKey(namespace, localName);
  if (value === null) {
    nodeState(node).attributes?.delete(key);
  } else {
    const prefix = namespace !== "" && name.includes(":") ? name.slice(0, name.indexOf(":")) : null;
    storeAttribute(node, { name, localName, value, namespaceURI: namespace || null, prefix });
  }
  if (implementsNode(node, HTMLImageElement) && namespace === "" && localName === "src") node[imageSourceChanged]();
}

export function createDocument(journal: Journal): Document {
  return new Document(journal, 0, 0, undefined, true);
}

/** NodeId of a packed stylesheet is also its sheet id. Internal to oxreact-dom. */
export function packedSheetOwner(document: Document, sheetId: number): Element | undefined {
  return documents.get(document)!.sheetOwners.get(sheetId);
}

/** Called by oxreact-js with batches already validated by oxreact-journal. */
export function bootstrapDocument(
  journal: Journal,
  documentId: number,
  quirks: QuirksMode,
  batches: readonly BootstrapBatch[],
): Document {
  const allocator = { nextSlot: (documentId & MAX_SLOT) + 1 };
  const document = new Document(journal, documentId, quirks, allocator, true);
  // Registry holdings include the node tracker and its realm. Retire both with this journal.
  runtimeNodes.set(journal, { journal, index: new Map(), cleanup: new FinalizationRegistry(releaseCollectedNode) });
  rememberNode(journal, nodeState(document), document, false);
  const byId = new Map<number, Node>([[documentId, document]]);
  const atoms = new Map<number, JournalAtom>();
  const sheetOwners = documents.get(document)!.sheetOwners;
  const add = (id: number, node: Node) => {
    byId.set(id, node);
    if (implementsNode(node, Document)) rememberNode(journal, nodeState(node), node, false);
    allocator.nextSlot = Math.max(allocator.nextSlot, (id & MAX_SLOT) + 1);
  };
  const node = (id: number) => byId.get(id)!;

  for (const [records, strings] of batches) {
    const view = new DataView(records);
    for (let offset = 0; offset < view.byteLength; offset += RECORD_BYTES) {
      const a = view.getUint32(offset + 4, true);
      const b = view.getUint32(offset + 8, true);
      const c = view.getUint32(offset + 12, true);
      const opcode = view.getUint8(offset);
      switch (opcode) {
        case Opcode.DefineAtom:
          atoms.set(a, { kind: c as JournalAtom["kind"], text: strings[b] });
          break;
        case Opcode.CreateElement: {
          const name = atoms.get(b)!.text;
          const namespace = c === 0 ? null : atoms.get(c)!.text;
          add(a, createElementObject(name, namespace, a, document));
          break;
        }
        case Opcode.CreateText:
          add(a, new Text(strings[b], document, a));
          break;
        case Opcode.CreateNode:
          if (b === NodeType.Document) {
            add(a, new Document(journal, a, quirks, allocator));
          } else if (b === NodeType.DocumentType) {
            add(a, new DocumentType(a, document, strings[c]));
          } else if (b === NodeType.Comment) {
            add(a, new Comment(strings[c], document, a));
          } else {
            const created = new DocumentFragment(document, a);
            if (c !== NO_STRING) {
              const template = node(c);
              if (!implementsNode(template, TemplateElement) || templateContents.has(template)) {
                throw new Error("Invalid owner of a template content fragment");
              }
              templateContents.set(template, created);
              nodeState(created).templateContent = true;
            }
            add(a, created);
          }
          break;
        case Opcode.Insert:
          insert(node(a), node(b), c === 0 ? null : node(c));
          break;
        case Opcode.Remove:
          detach(node(a), node(b));
          break;
        case Opcode.SetAttr:
        case Opcode.RemoveAttr:
          applyAttribute(node(a), atoms.get(b)!, opcode === Opcode.SetAttr ? strings[c] : null);
          break;
        case Opcode.SetText:
          if (nodeState(node(a)).value === null) {
            throw new Error("Journal text update requires a text or comment node");
          }
          nodeState(node(a)).value = strings[b];
          break;
        case Opcode.SheetInsert:
        case Opcode.SheetDelete: {
          const owner = node(a);
          if (!isSheetOwner(owner)) throw new Error("Packed stylesheet requires an owning style or link element");
          sheetOwners.set(a, owner);
          const state = backing(owner);
          if (opcode === Opcode.SheetInsert ? b > state.count : b >= state.count) {
            throw new Error("Packed stylesheet rule index is out of bounds");
          }
          state.count += opcode === Opcode.SheetInsert ? 1 : -1;
          state.raw = true;
          break;
        }
        case Opcode.Release:
          if (node(a).parentNode !== null || node(a).firstChild !== null ||
              nodeState(node(a)).templateContent) {
            throw new Error("Cannot release a linked node during bootstrap");
          }
          byId.delete(a);
          runtimeNodes.get(journal)!.pendingImages?.delete(a);
          runtimeNodes.get(journal)!.index.delete(a);
          sheetOwners.delete(a);
          break;
        default:
          throw new Error(`Unexpected opcode ${opcode} in a packed static document`);
      }
    }
  }

  for (const owner of descendants(document)) {
    if (implementsNode(owner, HTMLStyleElement)) {
      const state = backing(owner);
      state.text = styleText(owner);
      state.raw ||= state.text !== "";
    }
  }
  // The Rust bridge is registered after bootstrap. A large editable subtree
  // may fill a journal batch, so publish its inherited state during install.
  for (const item of byId.values()) {
    if (implementsNode(item, Element) && item.namespaceURI === HTML_NAMESPACE && item.hasAttribute("contenteditable")) {
      (documents.get(document)!.packedEditingRoots ??= []).push(item);
    }
  }
  journal.restoreAtoms(atoms);
  return document;
}

/**
 * Gives each interface prototype that lacks one the @@toStringTag Web IDL
 * defines, the interface's name, so Object.prototype.toString names DOM
 * objects as Chromium does ("[object HTMLUnknownElement]", "[object Text]").
 */
function tagInterfaces(interfaces: Record<string, unknown>): void {
  for (const [name, type] of Object.entries(interfaces)) {
    if (typeof type !== "function" || typeof type.prototype !== "object" || type.prototype === null) continue;
    if (!Object.hasOwn(type.prototype, Symbol.toStringTag)) {
      Object.defineProperty(type.prototype, Symbol.toStringTag, { value: name, configurable: true });
    }
  }
}

/** Installs the Node-test realm around a supplied document or an empty HTML tree. */
export function installDOM(global: Record<PropertyKey, unknown>, supplied?: Document, options?: { url?: string; fallbackBase?: string; parent?: FrameWindow; top?: FrameWindow; frameElement?: HTMLIFrameElement }): Document {
  const document = supplied ?? createDocument(new Journal(buffer => new DataView(buffer).getUint32(0, true) / RECORD_BYTES));
  realmDocument = document;
  const state = documents.get(document)!;
  state.ready = "loading";
  const { view, windowType } = installDocumentWindow(global, windowNamedProperties(document));
  state.view = view;
  if (state.packedEditingRoots) {
    for (const root of state.packedEditingRoots) updateEditability(root, isEditable(root.parentElement));
    delete state.packedEditingRoots;
  }
  observeListenerFlags(state.view, flags => state.journal?.record(Opcode.Listeners, 0, flags, 0));
  if (options?.url !== undefined) state.url = options.url;
  state.frameServiceBase = options?.fallbackBase;
  state.fallbackBase = options?.url === "about:blank#blocked" ? options.url
    : options?.frameElement && (options.url === "about:blank" || options.url === "about:srcdoc")
      ? options.frameElement.ownerDocument.baseURI : options?.fallbackBase;
  installCustomElements(global, document);
  const interfaces = {
    Window: windowType, Node, Element, CharacterData, Text, Comment, DocumentFragment,
    Document, XMLDocument, DOMParser, DocumentType, Attr, NamedNodeMap, EventTarget, Event, UIEvent, CompositionEvent, CustomEvent, FocusEvent, MouseEvent, KeyboardEvent,
    PointerEvent, WheelEvent, InputEvent, SubmitEvent, ToggleEvent, ErrorEvent, PromiseRejectionEvent, ProgressEvent,
    CSSStyleSheet, CSSRule, CSSRuleList, StyleSheetList, HTMLStyleElement, HTMLLinkElement,
    SVGElement, SVGGraphicsElement, SVGSVGElement, SVGTextContentElement, NodeFilter, TreeWalker, NodeIterator, DOMImplementation, Selection,
    AbstractRange, NodeRange, StaticRange, Range,
    AbortController, AbortSignal, DOMException, NodeList, HTMLCollection, DOMTokenList, MutationObserver, MutationRecord, CSSStyleDeclaration,
    HTMLElement, HTMLInputElement, HTMLTextAreaElement, HTMLSelectElement, HTMLOptionElement, HTMLBRElement,
    HTMLDialogElement, HTMLButtonElement, HTMLFormElement, HTMLFormControlsCollection, RadioNodeList, HTMLLabelElement, HTMLIFrameElement, HTMLAnchorElement, HTMLCanvasElement, HTMLImageElement, HTMLUnknownElement, HTMLScriptElement,
    HTMLTemplateElement, ShadowRoot, HTMLSlotElement,
  };
  tagInterfaces(interfaces);
  for (const [name, type] of Object.entries({ ...interfaces, ParentNode })) {
    if (typeof type === "function" && (type === Node || type.prototype instanceof Node)) {
      nodeInterfaces.set(name, type);
      interfaceNames.set(type, name);
    }
  }
  Object.assign(global, interfaces, {
    window: global, self: global, opener: null, document,
    getSelection: () => document.getSelection(),
  });
  for (const type of elementInterfaces) global[type.name] = type;
  function Image(width?: number, height?: number): HTMLImageElement {
    if (new.target === undefined) throw new TypeError("Image requires new");
    const image = document.createElement("img") as HTMLImageElement;
    if (width !== undefined) image.width = width;
    if (height !== undefined) image.height = height;
    return image;
  }
  Image.prototype = HTMLImageElement.prototype;
  global.Image = Image;
  Object.defineProperties(global, {
    frameElement: { get: () => options?.frameElement ?? null, configurable: true, enumerable: true },
    parent: { get: () => options?.parent ?? global, configurable: true, enumerable: true },
    top: { get: () => options?.top ?? global, configurable: true, enumerable: true },
  });
  {
    const view = state.view;
    const host = global.__oxreact as {
      logError?(message: string): void;
      locateError?(error: unknown): [string, number, number, string];
      mirrorReportedError?(error: unknown): void;
      notifyScriptError?(error: unknown, filename: string, lineno: number, colno: number, message: string, defaultPrevented: boolean): void;
      reportScriptError?(error: unknown, filename: string, lineno: number, colno: number, message: string): void;
      setRejectionDispatcher?(dispatch: (type: string, promise: Promise<unknown>, reason: unknown, text: string) => boolean): void;
    } | undefined;
    let reporting = false;
    const report = (error: unknown, filename = "", lineno = 0, colno = 0, reported?: string) => {
      if (reported === undefined && filename === "" && lineno === 0 && host?.locateError !== undefined) {
        // An error the page reports itself is located where it was created.
        try { [filename, lineno, colno, reported] = host.locateError(error); } catch { /* a retired frame has no host */ }
      }
      const details = typeof error === "object" && error !== null ? error as Error : undefined;
      const message = reported ?? `Uncaught ${typeof details?.message === "string" ? `${details.name ?? "Error"}: ${details.message}` : String(error)}`;
      const log = (willNotify: boolean) => {
        const text = typeof details?.stack === "string" ? `Uncaught ${details.stack}` : message;
        host?.logError?.(text);
        if (willNotify && host?.mirrorReportedError) host.mirrorReportedError(error);
        else (global.console as { error(error: unknown): void } | undefined)?.error(error);
      };
      const notify = (prevented: boolean) => {
        try { host?.notifyScriptError?.(error, filename, lineno, colno, message, prevented); } catch { /* a retired frame has no host */ }
      };
      // A failure while an error is being reported fires no event, but the
      // observers (the debugger, native modules) still hear it.
      if (reporting) { log(false); notify(false); return; }
      reporting = true;
      let prevented = false;
      try {
        const event = new ErrorEvent("error", { cancelable: true, error, message, filename, lineno, colno });
        prevented = !dispatchTrustedEvent(view, event);
        if (!prevented) log(true);
      } finally { reporting = false; }
      notify(prevented);
    };
    if (host !== undefined) host.reportScriptError = report;
    host?.setRejectionDispatcher?.((type, promise, reason, text) => {
      const proceed = dispatchTrustedEvent(view, new PromiseRejectionEvent(type, { cancelable: type === "unhandledrejection", promise, reason }));
      if (proceed && type === "unhandledrejection") {
        const stack = (reason as { stack?: unknown } | null)?.stack;
        host.logError?.(typeof stack === "string" && reason instanceof Error ? `Uncaught (in promise) ${stack}` : text);
      }
      return proceed;
    });
    global.reportError ??= function reportError(error: unknown) {
      if (arguments.length === 0) throw new TypeError("reportError requires a value");
      report(error);
    };
  }
  if (options?.frameElement && (options.url === "about:blank" || options.url === "about:blank#blocked") && !document.documentElement) {
    const html = document.appendChild(document.createElement("html"));
    html.append(document.createElement("head"), document.createElement("body"));
  }
  if (supplied === undefined) {
    const id = allocate(document);
    journalFor(document)?.record(Opcode.CreateNode, id, NodeType.DocumentType, "html");
    document.appendChild(new DocumentType(id, document, "html"));
    const root = document.appendChild(document.createElement("html"));
    root.append(document.createElement("head"), document.createElement("body"));
  }
  return document;
}

/** The HTTP(S) base used by native services, including for an inherited origin. */
export function documentServiceBase(document: Document): string { return documents.get(document)!.frameServiceBase ?? document.URL; }

export function fallbackBaseURL(document: Document): string { return documents.get(document)!.fallbackBase ?? document.URL; }

export function setDocumentURL(document: Document, url: string): void {
  documents.get(document)!.url = url;
}

/** Advances startup readiness after the packed scripts have run. */
export function finishDocumentStartup(document: Document): void {
  const state = documents.get(document)!;
  if (state.ready !== "loading") return;
  state.ready = "interactive";
  dispatchTrustedEvent(document, new Event("readystatechange"));
  dispatchTrustedEvent(document, new Event("DOMContentLoaded", { bubbles: true }));
  state.parsed = true;
  completeDocument(document);
}

function completeDocument(document: Document): void {
  const state = documents.get(document)!;
  if (!state.parsed || state.ready !== "interactive" || state.frames?.loads.size) return;
  state.ready = "complete";
  dispatchTrustedEvent(document, new Event("readystatechange"));
  if (state.view !== null) dispatchTrustedEvent(state.view, new Event("load"));
  state.loaded?.();
}


type ParsedName = { namespace: string | null; localName: string; prefix: string | null };
type ParsedNode = (ParsedName & { kind: "element"; attrs: (ParsedName & { value: string })[]; children: ParsedNode[] }) |
  { kind: "text" | "comment"; value: string } |
  { kind: "doctype"; name: string; publicId: string; systemId: string };
type ParsedHtmlDocument = { quirksMode: QuirksMode; nodes: ParsedNode[] };
type XmlParseError = { error: string; line: number; column: number };
type Rect = { x: number; y: number; width: number; height: number };
type DocumentBindings = {
  parseFragment(html: string, contextId: number): ParsedNode[];
  parseHtml?(html: string): ParsedHtmlDocument;
  parseXml?(xml: string): ParsedNode[] | XmlParseError;
  selectDetached?(
    batches: ArrayBuffer[],
    rootId: number,
    quirks: QuirksMode,
    isHtml: boolean,
    scopeId: number,
    selector: string,
    mode: string,
  ): unknown;
  query(kind: number, id: number, arg?: unknown): unknown;
  scrollOffset(id: number): { left: number; top: number };
  queryNumber(kind: number, id: number, field: number): number;
  // Present only when forced-layout detection is on.
  layoutGeneration?(): number;
  postTask(callback: () => void): void;
};

function qualified({ prefix, localName }: ParsedName): string {
  return prefix === null ? localName : prefix + ":" + localName;
}

function adjacentPosition(element: Element, position: string): { parent: Node; before: Node | null } | null {
  const where = lowerAscii(String(position));
  switch (where) {
    case "beforebegin":
    case "afterend": {
      const { parentNode } = element;
      return parentNode === null ? null : {
        parent: parentNode, before: where === "beforebegin" ? element : element.nextSibling,
      };
    }
    case "afterbegin": return { parent: element, before: element.firstChild };
    case "beforeend": return { parent: element, before: null };
    default: fail("SyntaxError", "Invalid adjacent insertion position");
  }
}

export function parseMarkup(context: Element, html: string): Node[] {
  if (html === "") return [];
  const document = context.ownerDocument;
  const realm = realmDocument === undefined ? undefined : documents.get(realmDocument);
  const bindings = documents.get(document)!.bindings ?? realm?.bindings;
  if (bindings === undefined || realm === undefined) fail("NotSupportedError", "HTML fragment parsing requires the document engine");
  const journal = journalFor(document);
  // The engine parses against a context element it mirrors. A context in a
  // document outside the realm's journal, such as one DOMParser or
  // DOMImplementation made, lends its name and attributes to a stand-in.
  const id = nodeId(journal === realm.journal ? context : parsingContext(context, realmDocument!));
  realm.journal?.flush();
  return bindings.parseFragment(html, id).map(node => materialize(document, journal, node, false));
}

function parsingContext(context: Element, realm: Document): Element {
  const standIn = realm[createElementInternal](context.localName, context.namespaceURI, context.prefix);
  for (const attribute of nodeState(context).attributes?.values() ?? []) writeAttribute(standIn, { ...attribute }, true);
  for (let ancestor = context.parentElement; ancestor !== null; ancestor = ancestor.parentElement) {
    if (ancestor.namespaceURI === HTML_NAMESPACE && ancestor.localName === "form") {
      realm[createElementInternal]("form", HTML_NAMESPACE, null).appendChild(standIn);
      break;
    }
  }
  return standIn;
}

function materialize(document: Document, journal: Journal | null, node: ParsedNode, markScripts: boolean): Node {
  if (node.kind === "doctype") {
    const id = allocate(document);
    journal?.record(Opcode.CreateNode, id, NodeType.DocumentType, node.name);
    return new DocumentType(id, document, node.name, node.publicId, node.systemId);
  }
  if (node.kind !== "element") {
    return node.kind === "text" ? new Text(node.value, document) : new Comment(node.value, document);
  }
  const element = document[createElementInternal](node.localName, node.namespace, node.prefix);
  if (markScripts && implementsNode(element, HTMLScriptElement)) parserInsertedScripts.add(element);
  for (const attr of node.attrs) {
    writeAttribute(element, {
      name: qualified(attr), localName: attr.localName, namespaceURI: attr.namespace, prefix: attr.prefix, value: attr.value,
    }, true);
  }
  const target = implementsNode(element, TemplateElement) ? element.content! : element;
  const parent = nodeState(target);
  // Each child is new, detached and already belongs to this document.
  for (const child of node.children) {
    const item = materialize(document, journal, child, markScripts);
    const childId = linkFreshChild(target, parent, item);
    journal?.record(Opcode.Insert, parent.id, childId, 0);
    if (parent.editable) updateEditability(item, true);
  }
  if (implementsNode(element, HTMLSelectElement)) element.updateSelection();
  return element;
}

/** Disassociate a retired Document while keeping its JS tree readable. */
export function retireFrameDocument(document: Document): void {
  const state = documents.get(document)!;
  state.view = null;
  state.frameOwner = undefined;
  publishSelection(document);
  if (state.journal !== null) runtimeNodes.get(state.journal)?.pendingImages?.clear();
  state.journal = null;
  for (const load of state.frames?.loads.values() ?? []) load.abort();
  state.frames?.loads.clear();
  state.loaded?.();
  state.frames?.children.clear();
  state.frames?.windows.clear();
  state.frames?.names.clear();
  if (state.frames) updateFrameProperties(state.frames, document);
  state.frames = undefined;
}

/** Replay in parser order, pausing at blocking scripts before inserting their following siblings. */
export function frameWriter(document: Document) {
  const state = documents.get(document)!;
  // Navigation calls from the parent. Start the parser in a child-owned job
  // so its first inline script enters the same realm as subsequent scripts.
  return (parsed: ParsedHtmlDocument, active: () => boolean) => Promise.resolve().then(async () => {
    const deferred: HTMLScriptElement[] = [];
    function* insert(parent: Node, items: readonly ParsedNode[]): Generator<HTMLScriptElement> {
      for (const item of items) {
        if (!active()) return;
        const shallow = item.kind === "element" && item.localName !== "template" ? { ...item, children: [] } : item;
        const node = materialize(document, state.journal, shallow, true);
        parent.appendChild(node);
        if (item.kind !== "element" || implementsNode(node, TemplateElement)) continue;
        yield* insert(node, item.children);
        if (implementsNode(node, HTMLScriptElement)) yield node;
      }
    }
    for (const script of insert(document, parsed.nodes)) {
      const type = script.getAttribute("type")?.trim().toLowerCase();
      if (type && !["module", "text/javascript", "application/javascript"].includes(type)) continue;
      if (type === "module" || (script.hasAttribute("defer") && script.hasAttribute("src"))) deferred.push(script);
      else await state.frameNetwork!.script(script);
    }
    for (const script of deferred) {
      if (!active()) return;
      await state.frameNetwork!.script(script);
    }
    if (!active()) return;
    const done = new Promise<void>(resolve => { state.loaded = resolve; });
    finishDocumentStartup(document);
    await done;
  });
}

function materializeDocument(document: Document, parsed: readonly ParsedNode[], markScripts: boolean): void {
  const parent = nodeState(document);
  for (const child of parsed) {
    const item = materialize(document, null, child, markScripts);
    linkFreshChild(document, parent, item);
  }
}

function buildParserErrorDocument(doc: Document, message: string, line: number, column: number): void {
  const html = doc[createElementInternal]("html", HTML_NAMESPACE, null);
  writeAttribute(html, { name: "xmlns", localName: "xmlns", prefix: null, namespaceURI: XMLNS_NAMESPACE, value: HTML_NAMESPACE }, true);
  const body = doc[createElementInternal]("body", HTML_NAMESPACE, null);
  const error = doc[createElementInternal]("parsererror", HTML_NAMESPACE, null);
  writeAttribute(error, {
    name: "style", localName: "style", prefix: null, namespaceURI: null,
    value: "display: block; white-space: pre; border: 2px solid #c77; padding: 0 1em 0 1em; margin: 1em; background-color: #fdd; color: black",
  }, true);
  const heading = doc[createElementInternal]("h3", HTML_NAMESPACE, null);
  linkFreshChild(heading, nodeState(heading), new Text("This page contains the following errors:", doc));
  const detail = doc[createElementInternal]("div", HTML_NAMESPACE, null);
  writeAttribute(detail, {
    name: "style", localName: "style", prefix: null, namespaceURI: null,
    value: "font-family:monospace;font-size:12px",
  }, true);
  linkFreshChild(detail, nodeState(detail), new Text(`error on line ${line} at column ${column}: ${message}`, doc));
  const footer = doc[createElementInternal]("h3", HTML_NAMESPACE, null);
  linkFreshChild(footer, nodeState(footer), new Text("Below is a rendering of the page up to the first error.", doc));
  const errorState = nodeState(error);
  linkFreshChild(error, errorState, heading);
  linkFreshChild(error, errorState, detail);
  linkFreshChild(error, errorState, footer);
  linkFreshChild(body, nodeState(body), error);
  linkFreshChild(html, nodeState(html), body);
  linkFreshChild(doc, nodeState(doc), html);
}

export function hasPendingRecords(document: Document): boolean {
  return journalFor(document)?.hasPendingRecords ?? false;
}

export function flushDocument(document: Document): void {
  journalFor(document)?.flush();
}

export function notifyWindowResize(global: EventTarget): void {
  dispatchTrustedEvent(global, new Event("resize"));
}

function readFromEngine<T>(node: Node, read: (bindings: DocumentBindings, id: number) => T): T {
  const document = ownerOf(node);
  const bindings = documents.get(document)!.bindings ?? documents.get(realmDocument!)?.bindings;
  if (bindings === undefined) fail("NotSupportedError", "Synchronous DOM reads require the document engine");
  const id = nodeId(node);
  flushDocument(document);
  const tracer = journalFor(document)?.layoutTracer;
  return tracer === undefined ? read(bindings, id) : tracer.read(() => read(bindings, id));
}

export function nativeRead(node: Node, kind: number, argument?: unknown): unknown {
  return readFromEngine(node, (bindings, id) => bindings.query(kind, kind === 6 ? 0 : id, argument));
}

function selectDetached(node: Node, selector: string, mode: string): { result: unknown; nodes: Map<number, Node> } {
  const document = ownerOf(node);
  const state = documents.get(document)!;
  const bindings = state.bindings ?? (realmDocument !== undefined ? documents.get(realmDocument)?.bindings : undefined);
  if (bindings?.selectDetached === undefined) {
    fail("NotSupportedError", "Synchronous DOM reads require the document engine");
  }
  const batches: ArrayBuffer[] = [];
  const tempJournal = new Journal((buffer, length) => {
    batches.push(buffer.slice(0, length));
    return new DataView(buffer).getUint32(0, true) / RECORD_BYTES;
  });
  let nextSlot = 2;
  const allocateTemp = () => nextSlot++;
  const idToNode = new Map<number, Node>();
  let scopeId = 0;
  const root = node.getRootNode();
  const track = (item: Node, id: number) => {
    idToNode.set(id, item);
    if (item === node) scopeId = id;
  };
  if (implementsNode(root, Document)) {
    track(root, 1);
    for (const child of childrenOf(root)) {
      const childId = recordSubtree(tempJournal, allocateTemp, child, track, 1);
      tempJournal.record(Opcode.Insert, 1, childId, 0);
    }
  } else {
    const childId = recordSubtree(tempJournal, allocateTemp, root, track, 1);
    tempJournal.record(Opcode.Insert, 1, childId, 0);
  }
  tempJournal.flush();
  try {
    const result = bindings.selectDetached(batches, 1, state.quirks, state.html, scopeId, String(selector), mode);
    return { result, nodes: idToNode };
  } catch (error) {
    if (error instanceof SyntaxError) fail("SyntaxError", error.message);
    throw error;
  }
}

function select(node: Node, selector: string, mode: string): unknown {
  if (journalFor(node) === null) return selectDetached(node, selector, mode).result;
  try {
    return nativeRead(node, 5, { selector: String(selector), mode });
  } catch (error) {
    if (error instanceof SyntaxError) fail("SyntaxError", error.message);
    throw error;
  }
}

function lookupElement(scope: Node, id: number | null, detachedNodes?: Map<number, Node>): Element | null {
  if (id === null) return null;
  if (detachedNodes !== undefined) {
    const node = detachedNodes.get(id);
    return implementsNode(node, Element) ? node : null;
  }
  const journal = journalFor(scope);
  if (journal === null) return null;
  const node = runtimeNodes.get(journal)?.index.get(id)?.ref.deref();
  return implementsNode(node, Element) ? node : null;
}

export class DOMRect {
  constructor(public x = 0, public y = 0, public width = 0, public height = 0) {}
  get top(): number { return Math.min(this.y, this.y + this.height); }
  get left(): number { return Math.min(this.x, this.x + this.width); }
  get bottom(): number { return Math.max(this.y, this.y + this.height); }
  get right(): number { return Math.max(this.x, this.x + this.width); }
  toJSON(): Rect & { top: number; left: number; bottom: number; right: number } {
    const { x, y, width, height, top, left, bottom, right } = this;
    return { x, y, width, height, top, left, bottom, right };
  }
}

function wrapRect(rect: Rect): DOMRect {
  return new DOMRect(rect.x, rect.y, rect.width, rect.height);
}

function method(prototype: object, name: string, value: Function): void {
  Object.defineProperty(prototype, name, { value, configurable: true, writable: true });
}

/** Adds APIs that have a synchronous engine backing in the V8 realm. */
export function installDocumentBindings(global: Record<PropertyKey, unknown>, document: Document, bindings: DocumentBindings): void {
  documents.get(document)!.bindings = bindings;
  const generation = bindings.layoutGeneration;
  const tracer = journalFor(document)?.layoutTracer;
  if (tracer !== undefined && typeof generation === "function") {
    tracer.attach(() => generation.call(bindings));
    const probe = createRenderProbe();
    tracer.attachRender(probe);
    installRenderSignal(global, probe);
  }
  global.DOMRect = DOMRect;
  installRangeGeometry(global);
  global.getComputedStyle = function getComputedStyle(element: Element, pseudo: string | null = null): CSSStyleDeclaration {
    if (!implementsNode(element, Element)) throw new TypeError("Expected an Element");
    const selector = pseudo === null || pseudo === "" ? null : String(pseudo);
    return computedStyle(property => nativeRead(element, 4, { property, pseudo: selector }) as string);
  };
  method(ParentNode.prototype, "querySelector", function querySelector(this: ParentNode, selector: string) {
    if (journalFor(this) === null) {
      const { result, nodes } = selectDetached(this, selector, "first");
      return lookupElement(this, result as number | null, nodes);
    }
    return lookupElement(this, select(this, selector, "first") as number | null);
  });
  method(ParentNode.prototype, "querySelectorAll", function querySelectorAll(this: ParentNode, selector: string) {
    if (journalFor(this) === null) {
      const { result, nodes } = selectDetached(this, selector, "all");
      const matches = (result as number[]).map(id => lookupElement(this, id, nodes)).filter((node): node is Element => node !== null);
      return new NodeList(() => matches);
    }
    const ids = select(this, selector, "all") as number[];
    const matches = ids.map(id => lookupElement(this, id)).filter((node): node is Element => node !== null);
    return new NodeList(() => matches);
  });
  method(Element.prototype, "matches", function matches(this: Element, selector: string) {
    return select(this, selector, "match");
  });
  method(Element.prototype, "closest", function closest(this: Element, selector: string) {
    if (journalFor(this) === null) {
      const { result, nodes } = selectDetached(this, selector, "closest");
      return lookupElement(this, result as number | null, nodes);
    }
    return lookupElement(this, select(this, selector, "closest") as number | null);
  });
  method(Element.prototype, "getBoundingClientRect", function getBoundingClientRect(this: Element) {
    return wrapRect(nativeRead(this, 1) as Rect);
  });
  method(Element.prototype, "getClientRects", function getClientRects(this: Element) {
    const rects = (nativeRead(this, 2) as Rect[]).map(wrapRect);
    return Object.assign(rects, { item: (index: number) => rects[index] ?? null });
  });
  // A hit inside a shadow tree shows as the host to a tree that cannot see into it.
  const elementFromPoint = function elementFromPoint(this: Document | ShadowRoot, x: number, y: number) {
    x = Number(x);
    y = Number(y);
    if (!Number.isFinite(x) || !Number.isFinite(y)) return null;
    const hit = lookupElement(this, nativeRead(ownerOf(this), 6, { x, y }) as number | null);
    return hit === null ? null : retarget(hit, this) as Element;
  };
  method(Document.prototype, "elementFromPoint", elementFromPoint);
  method(ShadowRoot.prototype, "elementFromPoint", elementFromPoint);
  const elementsFromPoint = function elementsFromPoint(this: Document | ShadowRoot, x: number, y: number) {
    x = Number(x);
    y = Number(y);
    if (!Number.isFinite(x) || !Number.isFinite(y)) {
      throw new TypeError("Failed to execute 'elementsFromPoint' on 'Document': The provided double value is non-finite.");
    }
    const owner = ownerOf(this);
    const found: Element[] = [];
    for (const id of nativeRead(owner, 21, { x, y }) as number[]) {
      const hit = lookupElement(this, id);
      const visible = hit === null ? null : retarget(hit, this) as Element;
      if (visible !== null && !found.includes(visible)) found.push(visible);
    }
    // A point in the viewport always reaches the root element, last.
    const view = owner.defaultView as unknown as { innerWidth: number; innerHeight: number } | null;
    const root = owner.documentElement;
    if (root !== null && view !== null && x >= 0 && y >= 0 && x < view.innerWidth && y < view.innerHeight && !found.includes(root)) {
      found.push(root);
    }
    return found;
  };
  method(Document.prototype, "elementsFromPoint", elementsFromPoint);
  method(ShadowRoot.prototype, "elementsFromPoint", elementsFromPoint);
  for (const [index, name] of [
    "offsetTop", "offsetLeft", "offsetWidth", "offsetHeight", "clientTop", "clientLeft",
    "clientWidth", "clientHeight", "scrollWidth", "scrollHeight",
  ].entries()) {
    Object.defineProperty(index < 4 ? HTMLElement.prototype : Element.prototype, name, {
      get(this: Element) { return readFromEngine(this, (bindings, id) => bindings.queryNumber(3, id, index + 1)); },
      configurable: true, enumerable: true,
    });
  }
  Object.defineProperty(HTMLElement.prototype, "offsetParent", {
    get(this: HTMLElement) {
      const { offsetParent } = nativeRead(this, 3) as { offsetParent: number | null };
      const parent = lookupElement(this, offsetParent);
      return parent === null ? null : retarget(parent, this);
    },
    configurable: true, enumerable: true,
  });
}

/** Resolve the full wire ID against the live DOM rather than a recycled slot. */
export function connectedInputTarget(document: Document, id: number): Node | null {
  const journal = journalFor(document);
  if (journal === null) return null;
  const node = runtimeNodes.get(journal)?.index.get(id)?.ref.deref();
  if (!node?.isConnected || ownerOf(node) !== document) return null;
  const modal = documents.get(document)?.modalDialogs?.at(-1);
  return modal && !flatTreeContains(modal, node) ? modal : node;
}

export function onInputDetach(document: Document, handler: (node: Node) => void): void {
  documents.get(document)!.inputDetached = handler;
}

export function onInputWindowBlur(document: Document, handler: () => void): void {
  documents.get(document)!.inputWindowBlur = handler;
}

const scrollBits = new DataView(new ArrayBuffer(4));

function floatBits(value: number): number {
  scrollBits.setFloat32(0, value, true);
  return scrollBits.getUint32(0, true);
}

export function recordScroll(owner: Document | Element, x: number, y: number): void {
  journalFor(owner)?.record(Opcode.ScrollTo, nodeId(owner), floatBits(x), floatBits(y));
}

export function readScrollOffset(owner: Document | Element): { left: number; top: number } {
  return readFromEngine(owner, (bindings, id) => bindings.scrollOffset(id));
}
