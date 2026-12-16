// SPDX-License-Identifier: MIT

export {
  bootstrapDocument, createDocument, dispatchCanvasLost, dispatchImageResult, dispatchWindowState, finishDocumentStartup, flushDocument, focusedFrameDocument, hasPendingRecords, installCSSOM, installDocumentBindings, installFrames, frameWriter, retireFrameDocument, installDOM, notifyWindowResize, runFocusFixup, Node, Element, CharacterData, Text, Comment,
  Document, XMLDocument, DOMParser, DocumentFragment, DocumentType, HTMLElement, HTMLInputElement, HTMLTextAreaElement, HTMLBRElement,
  HTMLSelectElement, HTMLOptionElement, HTMLButtonElement, HTMLDialogElement, HTMLFormElement, HTMLLabelElement, HTMLIFrameElement, HTMLAnchorElement, HTMLCanvasElement, HTMLImageElement, HTMLUnknownElement, HTMLScriptElement, HTMLStyleElement, HTMLLinkElement, SVGElement, SVGGraphicsElement, SVGSVGElement, SVGTextContentElement,
  HTMLTemplateElement, HTMLSlotElement, ShadowRoot,
} from "./document.js";
// Registers per-tag element interfaces with document.js, so it loads after it.
export * from "./html-elements.js";
// Adds the Popover API to the element interfaces, so it loads after them.
import "./popover.js";
export {
  Event, CompositionEvent, CustomEvent, EventTarget, DOMException, ErrorEvent, PromiseRejectionEvent, FocusEvent, InputEvent, KeyboardEvent, MouseEvent, PointerEvent,
  ProgressEvent, SubmitEvent, ToggleEvent, UIEvent, WheelEvent, Window,
} from "./events.js";
export { DOMTokenList, HTMLCollection, NodeList } from "./collections.js";
export { CSSStyleDeclaration } from "./style.js";
export { MutationObserver, MutationRecord } from "./mutation.js";
export { installTiming } from "./timing.js";
export { formatConsole, installConsole } from "./console.js";

export { AbortController, AbortSignal } from "./abort.js";

export { installInput } from "./input.js";

export { CSSRule, CSSRuleList, CSSStyleSheet, StyleSheetList } from "./stylesheet.js";
export { installObservers } from "./observers.js";
export { dispatchAnimationEvent, installMedia } from "./media.js";

export { NodeFilter, TreeWalker } from "./tree-walker.js";
export { AbstractRange, NodeRange, Range, StaticRange } from "./range.js";
export { Selection } from "./selection.js";

export { installScroll } from "./scroll.js";

export { installNavigation, installFrameMessaging } from "./navigation.js";

export { installNetworking } from "./network.js";

export { CanvasRenderingContext2D, ImageData, installCanvas } from "./canvas.js";
export { DOMMatrix } from "./canvas-matrix.js";
export { Path2D } from "./canvas-path.js";
export { installFiles } from "./file-reader.js";
export { installCrypto } from "./web-crypto.js";
export { installFonts } from "./fonts.js";
export { installIndexedDB } from "./indexed-db.js";
export { installPlatform } from "./platform.js";
export { dispatchUpdaterEvent } from "./updater.js";
export type {
  UpdateCheckOptions,
  UpdateHandle,
  UpdateInfo,
  UpdateInstallOptions,
  UpdateProgress,
  UpdaterApi,
} from "./updater.js";
export { installNative, NATIVE_API } from "./native.js";
export { DragController, DragEvent, DRAG_THRESHOLD, dragSource } from "./drag.js";
export { dispatchFullscreenChange } from "./fullscreen.js";
export { installFormData } from "./form-data.js";
export { installWasm } from "./wasm.js";
export { installCSSNamespace } from "./css-namespace.js";
export { installWorkers } from "./worker.js";
