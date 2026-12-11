// SPDX-License-Identifier: MIT

const HEADER_BYTES = 16;
export const RECORD_BYTES = 16;
const MAX_RECORD_BYTES = 65_536;
const WIRE_VERSION = 1;
export const NO_STRING = 0xffff_ffff;
export const STYLE_IMPORTANT = 1 << 0;
export const SELECTION_BACKWARD = 1 << 0;

export const Opcode = {
  CreateElement: 0x01,
  CreateText: 0x02,
  Insert: 0x03,
  Remove: 0x04,
  SetAttr: 0x05,
  RemoveAttr: 0x06,
  SetText: 0x07,
  SetStyle: 0x08,
  SetState: 0x09,
  SetValue: 0x0a,
  SheetInsert: 0x0b,
  SheetDelete: 0x0c,
  ScrollTo: 0x0d,
  Focus: 0x0e,
  Release: 0x0f,
  DefineAtom: 0x10,
  CanvasSubmit: 0x11,
  FontFace: 0x12,
  CanvasSize: 0x13,
  CreateNode: 0x14,
  Listeners: 0x15,
  SetSelection: 0x16,
  SetPreedit: 0x17,
  AttachShadow: 0x18,
  AssignSlot: 0x19,
  CreateSheet: 0x1a,
  AdoptSheet: 0x1b,
  DocumentSelection: 0x1c,
} as const;

export const AtomKind = {
  Tag: 1,
  Attribute: 2,
  CssProperty: 3,
  Namespace: 4,
  QualifiedAttribute: 5,
} as const;

export const NodeType = {
  Comment: 8,
  Document: 9,
  DocumentType: 10,
  DocumentFragment: 11,
} as const;

export const FontFaceAction = {
  Define: 0,
  Add: 1,
  Remove: 2,
} as const;

export const ElementState = {
  Hover: 1 << 0,
  Active: 1 << 1,
  Focus: 1 << 2,
  FocusVisible: 1 << 3,
  FocusWithin: 1 << 4,
  Checked: 1 << 5,
  Indeterminate: 1 << 6,
  Disabled: 1 << 7,
  Selected: 1 << 8,
  ReadOnly: 1 << 9,
  PlaceholderShown: 1 << 10,
  Invalid: 1 << 11,
  Editable: 1 << 12,
  Modal: 1 << 13,
  TopmostModal: 1 << 14,
  PopoverOpen: 1 << 15,
} as const;

export const ListenerFlags = {
  NonPassiveWheel: 1 << 0,
  NonPassiveTouchmove: 1 << 1,
} as const;

export const FocusFlags = {
  Blur: 1 << 0,
  PreventScroll: 1 << 1,
} as const;

type Opcode = (typeof Opcode)[keyof typeof Opcode];
type AtomKind = (typeof AtomKind)[keyof typeof AtomKind];
type Operand = number | string;
type Flush = (buffer: ArrayBuffer, length: number) => number;
export type DocumentSelection = {
  anchor: number; anchorOffset: number; focus: number; focusOffset: number;
  host: number; caret: boolean; upstream: boolean;
};
export type JournalAtom = { kind: AtomKind; text: string };

function isWireOperand(value: Operand): boolean {
  return typeof value !== "number" || (value >>> 0) === value;
}

export class Journal {
  #view = new DataView(new ArrayBuffer(256));
  #recordBytes = 0;
  #strings: string[] = [];
  #codeUnits = 0;
  #atoms = new Map<AtomKind, Map<string, number>>();
  #nextAtom = 1;
  #sink: Flush | undefined;
  #flushing = false;
  #released: number[] = [];
  #recycled: number[] = [];
  #retained?: Set<object>;
  #started = false;
  #pending: { owner: object; seal: () => void } | undefined;

  constructor(sink?: Flush) {
    this.#sink = sink;
  }

  // Packed atoms are already in the mirror. Seed interning without recording definitions.
  restoreAtoms(definitions: ReadonlyMap<number, JournalAtom>): void {
    if (this.#started) {
      throw new Error("Bootstrap requires a fresh journal");
    }
    for (const [id, { kind, text }] of definitions) {
      let atoms = this.#atoms.get(kind);
      if (atoms === undefined) {
        atoms = new Map();
        this.#atoms.set(kind, atoms);
      }
      if (!atoms.has(text)) {
        atoms.set(text, id);
      }
      this.#nextAtom = Math.max(this.#nextAtom, id + 1);
    }
    this.#started = true;
  }

  intern(kind: AtomKind, text: string): number {
    const atoms = this.#atoms.get(kind);
    const existing = atoms?.get(text);
    if (existing !== undefined) {
      return existing;
    }

    const atom = this.#nextAtom;
    this.#append(Opcode.DefineAtom, atom, text, kind, 0);
    this.#nextAtom++;
    if (atoms === undefined) {
      this.#atoms.set(kind, new Map([[text, atom]]));
    } else {
      atoms.set(text, atom);
    }
    this.#flushWhenFull();
    return atom;
  }

  // String operands are indexed only after rollover so they live with the
  // record that references them.
  record(opcode: Opcode, a: number, b: Operand, c: Operand, flags = 0): void {
    this.#append(opcode, a, b, c, flags);
    this.#flushWhenFull();
  }

  documentSelection(value: DocumentSelection | null): void {
    if (value === null) {
      this.record(Opcode.DocumentSelection, 0, 0, NO_STRING);
      return;
    }
    const { anchor, anchorOffset, focus, focusOffset, host, caret, upstream } = value;
    const payload = String.fromCharCode(anchorOffset & 0xffff, anchorOffset >>> 16,
      focusOffset & 0xffff, focusOffset >>> 16, host & 0xffff, host >>> 16);
    this.record(Opcode.DocumentSelection, anchor, focus, payload, Number(caret) | (Number(upstream) << 1));
  }

  release(id: number): void {
    this.#append(Opcode.Release, id, 0, 0, 0);
    this.#released.push(id);
    this.#flushWhenFull();
  }

  takeRecycledNodeId(): number | undefined { return this.#recycled.pop(); }

  #append(opcode: Opcode, a: number, b: Operand, c: Operand, flags: number): void {
    if (this.#flushing) {
      throw new Error("Cannot write while flushing the journal");
    }
    if (!isWireOperand(a) || !isWireOperand(b) || !isWireOperand(c)) {
      throw new RangeError("Journal operand is outside u32");
    }
    if (typeof flags !== "number" || (flags & 0xff) !== flags) {
      throw new RangeError("Journal flags are outside u8");
    }
    this.#sealPending();
    if (this.#recordBytes === MAX_RECORD_BYTES) {
      this.flush();
    }

    const strings = Number(typeof b === "string") + Number(typeof c === "string");
    const units = (typeof b === "string" ? b.length : 0) + (typeof c === "string" ? c.length : 0);
    const offset = HEADER_BYTES + this.#recordBytes;
    const length = offset + RECORD_BYTES + (this.#strings.length + strings + 1) * 4 +
      (this.#codeUnits + units) * 2;
    if (length > 0xffff_ffff) {
      throw new RangeError("Journal batch length is outside u32");
    }
    if (length > this.#view.byteLength) {
      const grown = new ArrayBuffer(Math.min(0xffff_ffff, Math.max(length, this.#view.byteLength * 2)));
      new Uint8Array(grown).set(new Uint8Array(this.#view.buffer, 0, offset));
      this.#view = new DataView(grown);
    }

    const view = this.#view;
    // Write opcode, flags and the two reserved zero bytes together.
    view.setUint32(offset, opcode & 0xff | flags << 8, true);
    view.setUint32(offset + 4, a, true);
    view.setUint32(offset + 8, this.#word(b), true);
    view.setUint32(offset + 12, this.#word(c), true);
    this.#recordBytes += RECORD_BYTES;
    this.#started = true;
  }

  #flushWhenFull(): void {
    if (this.#recordBytes === MAX_RECORD_BYTES && this.#sink !== undefined) {
      this.flush();
    }
  }

  #word(operand: Operand): number {
    if (typeof operand === "number") {
      return operand;
    }
    const index = this.#strings.length;
    this.#strings.push(operand);
    this.#codeUnits += operand.length;
    return index;
  }

  #encode(): number {
    const view = this.#view;
    view.setUint32(0, this.#recordBytes, true);
    view.setUint32(4, this.#strings.length, true);
    view.setUint32(8, this.#codeUnits, true);
    view.setUint32(12, WIRE_VERSION, true);

    const offsetsStart = HEADER_BYTES + this.#recordBytes;
    const stringsStart = offsetsStart + (this.#strings.length + 1) * 4;
    view.setUint32(offsetsStart, 0, true);
    let unitsWritten = 0;
    for (let index = 0; index < this.#strings.length; index++) {
      const value = this.#strings[index];
      for (let unit = 0; unit < value.length; unit++) {
        view.setUint16(stringsStart + unitsWritten * 2, value.charCodeAt(unit), true);
        unitsWritten++;
      }
      view.setUint32(offsetsStart + (index + 1) * 4, unitsWritten, true);
    }
    return stringsStart + unitsWritten * 2;
  }

  // A run of canvas commands must appear before the next journal record.
  // Switching owners also seals the run, keeping cross-canvas reads ordered.
  deferRecord(owner: object, seal: () => void): void {
    if (this.#pending?.owner === owner) return;
    this.#sealPending();
    this.#flushWhenFull();
    this.#pending = { owner, seal };
  }

  // A deferral is removed before sealing. Leave the sealed record in the
  // batch if its sink rejects, so retrying the flush consumes it only once.
  recordDeferred(opcode: Opcode, a: number, b: Operand, c: Operand): void {
    this.#append(opcode, a, b, c, 0);
  }

  #sealPending(): void {
    const pending = this.#pending;
    if (pending === undefined) return;
    this.#pending = undefined;
    try {
      pending.seal();
    } catch (error) {
      this.#pending = pending;
      throw error;
    }
  }

  snapshot(): ArrayBuffer {
    if (this.#flushing) {
      throw new Error("Cannot snapshot while flushing the journal");
    }
    this.#sealPending();
    return this.#view.buffer.slice(0, this.#encode());
  }

  // The sink borrows the first length bytes for the duration of the call.
  get hasPendingRecords(): boolean { return this.#recordBytes !== 0 || this.#pending !== undefined; }
  get hasSink(): boolean { return this.#sink !== undefined; }

  // Set only by TracingJournal. A normal journal pays one property read.
  get layoutTracer(): LayoutTracer | undefined { return undefined; }

  // A deferred draw can refer to a detached source. Keep it alive until
  // the engine has consumed the batch that names it.
  retainUntilFlush(source: object): void {
    (this.#retained ??= new Set()).add(source);
  }

  flush(): number {
    if (this.#flushing) {
      throw new Error("Cannot reenter a journal flush");
    }
    this.#sealPending();
    const count = this.#recordBytes / RECORD_BYTES;
    if (count === 0) {
      return 0;
    }
    if (this.#sink === undefined) {
      throw new Error("A journal sink is required to flush records");
    }
    const length = this.#encode();
    this.#flushing = true;
    try {
      if (this.#sink(this.#view.buffer, length) !== count) {
        throw new Error("The sink did not acknowledge the entire journal batch");
      }
      this.#recordBytes = 0;
      this.#strings.length = 0;
      this.#codeUnits = 0;
      for (const id of this.#released) {
        if ((id >>> 24) !== 255) this.#recycled.push(id + 0x0100_0000);
      }
      this.#released.length = 0;
      this.#retained?.clear();
      return count;
    } finally {
      this.#flushing = false;
    }
  }
}

// Opcodes after which the engine must lay out again before it can answer a
// geometry read.
const LAYOUT_OPCODES: ReadonlySet<number> = new Set([
  Opcode.Insert, Opcode.Remove, Opcode.SetAttr, Opcode.RemoveAttr, Opcode.SetText,
  Opcode.SetStyle, Opcode.SetState, Opcode.SetValue, Opcode.SheetInsert, Opcode.SheetDelete,
  Opcode.FontFace, Opcode.CanvasSize, Opcode.AttachShadow, Opcode.AssignSlot, Opcode.AdoptSheet,
]);

const THRASH_THRESHOLD = 10;
const MAX_REPORTS = 50;
const INTERNAL_FRAME = /oxreact-runtime:\/\/\/|node:internal|@oxreact\/dom\/dist\//;

function appFrames(stack: string | undefined): string[] {
  return (stack ?? "").split("\n").slice(1).filter(line => !INTERNAL_FRAME.test(line));
}

// Finds a synchronous layout the page forced: a read that made the engine
// lay out because the page had changed the DOM since the last layout. The
// engine's layout generation says whether the read laid out; the first
// layout-affecting write since then supplies the other half of the story.
export class LayoutTracer {
  #generation: (() => number) | undefined;
  #write: string | undefined;
  #writeGeneration = -1;
  #reported = new Set<string>();
  #forcedInTask = 0;
  #thrashReported = false;

  #render: { inRender(): boolean; component(): string | undefined } | undefined;

  attach(generation: () => number): void { this.#generation = generation; }

  // Where React's render phase is told from; see render-hook.ts.
  attachRender(probe: { inRender(): boolean; component(): string | undefined }): void { this.#render = probe; }

  noteWrite(): void {
    if (this.#write !== undefined) return;
    this.#write = new Error().stack ?? "";
    this.#writeGeneration = this.#generation?.() ?? -1;
  }

  // Runs one engine read and reports it if it forced a layout.
  read<T>(perform: () => T): T {
    const generation = this.#generation;
    if (generation === undefined) return perform();
    const before = generation();
    // A frame laid the page out since the write, so the write is spent.
    if (this.#write !== undefined && before !== this.#writeGeneration) this.#write = undefined;
    const write = this.#write;
    const rendering = this.#render?.inRender() === true;
    const component = rendering ? this.#render?.component() : undefined;
    try {
      return perform();
    } finally {
      if (generation() !== before) {
        this.#write = undefined;
        if (write !== undefined) this.#forced(write, new Error().stack, rendering, component);
      }
    }
  }

  #forced(write: string, read: string | undefined, rendering: boolean, component: string | undefined): void {
    const at = appFrames(read).slice(0, 3);
    // A read the runtime itself made, such as revealing the caret, is not the page's.
    if (at.length === 0) return;
    const after = appFrames(write).slice(0, 3);
    if (after.length === 0) after.push("    (the runtime, for example while delivering an input event)");
    const key = (rendering ? "render|" : "") + at[0] + "|" + after[0];
    if (this.#forcedInTask++ === 0) void Promise.resolve().then(() => { this.#forcedInTask = 0; this.#thrashReported = false; });
    if (this.#forcedInTask >= THRASH_THRESHOLD && !this.#thrashReported) {
      this.#thrashReported = true;
      this.#warn(`Layout thrashing: ${this.#forcedInTask} forced layouts in one task. Reads and writes alternate; do all the reads first, then the writes.\n${at.join("\n")}`);
    }
    if (this.#reported.has(key) || this.#reported.size >= MAX_REPORTS) return;
    this.#reported.add(key);
    const headline = rendering
      ? `Forced synchronous layout during render${component === undefined ? "" : ` of ${component}`}: a component read layout after the DOM changed. Measure in a layout effect instead.`
      : "Forced synchronous layout: a layout read made the engine lay out because the DOM changed after the last layout.";
    this.#warn(`${headline}\nread:\n${at.join("\n")}\nafter this change:\n${after.join("\n")}`);
    if (this.#reported.size === MAX_REPORTS) this.#warn(`Forced synchronous layout: ${MAX_REPORTS} distinct sites reported; later ones are not shown.`);
  }

  #warn(text: string): void {
    try {
      (globalThis as { console?: { warn?(text: string): void } }).console?.warn?.(text);
    } catch {
      // Reporting must never throw into the page.
    }
  }
}

// The journal the runtime builds when forced-layout detection is on.
export class TracingJournal extends Journal {
  readonly #tracer = new LayoutTracer();

  override get layoutTracer(): LayoutTracer { return this.#tracer; }

  override record(opcode: Opcode, a: number, b: Operand, c: Operand, flags = 0): void {
    if (LAYOUT_OPCODES.has(opcode)) this.#tracer.noteWrite();
    super.record(opcode, a, b, c, flags);
  }

  override recordDeferred(opcode: Opcode, a: number, b: Operand, c: Operand): void {
    if (LAYOUT_OPCODES.has(opcode)) this.#tracer.noteWrite();
    super.recordDeferred(opcode, a, b, c);
  }
}
