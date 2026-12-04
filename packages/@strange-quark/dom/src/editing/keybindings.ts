// SPDX-License-Identifier: MIT

import type { KeyboardEvent } from "../events.js";
import type { HostOS } from "../navigator-identity.js";

type Direction = "left" | "right" | "up" | "down" | "backward" | "forward";
type Granularity = "character" | "word" | "line" | "paragraph" | "lineboundary" | "paragraphboundary" | "documentboundary";
export type Movement = { alter: "move" | "extend"; direction: Direction; granularity: Granularity };
type Key = Pick<KeyboardEvent, "type" | "key" | "shiftKey" | "altKey" | "ctrlKey" | "metaKey" | "isComposing" | "defaultPrevented">;
type Bindings = ReadonlyMap<string, readonly [Direction, Granularity]>;

const arrows: Bindings = new Map([
  ["ArrowLeft", ["left", "character"]], ["ArrowRight", ["right", "character"]],
  ["ArrowUp", ["up", "line"]], ["ArrowDown", ["down", "line"]],
]);

const wordAndParagraph: Bindings = new Map([
  ["ArrowLeft", ["left", "word"]], ["ArrowRight", ["right", "word"]],
  ["ArrowUp", ["backward", "paragraph"]], ["ArrowDown", ["forward", "paragraph"]],
]);

// Cocoa's Control+A and Control+E, to the ends of the paragraph.
const controlLetters: Bindings = new Map([["a", ["backward", "paragraphboundary"]], ["e", ["forward", "paragraphboundary"]]]);

const lineEnds: Bindings = new Map([["Home", ["backward", "lineboundary"]], ["End", ["forward", "lineboundary"]]]);
const documentEnds: Bindings = new Map([["Home", ["backward", "documentboundary"]], ["End", ["forward", "documentboundary"]]]);
const commandArrows: Bindings = new Map([
  ["ArrowLeft", ["left", "lineboundary"]], ["ArrowRight", ["right", "lineboundary"]],
  ["ArrowUp", ["backward", "documentboundary"]], ["ArrowDown", ["forward", "documentboundary"]],
]);

/** Resolve host navigation after page keydown dispatch. Repeats use the same binding. */
export function movementKeybinding(os: HostOS, target: "host" | "control" | "none", event: Key): Movement | null {
  if (target !== "host" || event.type !== "keydown" || event.defaultPrevented || event.isComposing) return null;
  const { key, ctrlKey, altKey, metaKey, shiftKey } = event;
  const mac = os === "macos";
  let binding;
  if (!ctrlKey && !altKey && !metaKey) {
    binding = arrows.get(key);
    if (!binding && !mac) binding = lineEnds.get(key);
    // Unshifted Mac Home/End scroll. Shift+Home/End extends to the document boundary.
    if (!binding && mac && shiftKey) binding = documentEnds.get(key);
  } else if (!metaKey && (mac ? altKey && !ctrlKey : ctrlKey && !altKey)) {
    binding = wordAndParagraph.get(key) ?? (mac ? undefined : documentEnds.get(key));
  } else if (mac && metaKey && !ctrlKey && !altKey) {
    binding = commandArrows.get(key);
  } else if (mac && ctrlKey && !metaKey && !altKey) {
    binding = controlLetters.get(key.toLowerCase());
  }
  if (!binding) return null;
  const [direction, granularity] = binding;
  return { alter: shiftKey ? "extend" : "move", direction, granularity };
}
