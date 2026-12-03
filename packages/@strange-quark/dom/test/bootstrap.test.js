// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import { bootstrapDocument, installDOM } from "@strange-quark/dom";
import { AtomKind, ElementState, Journal, Opcode, RECORD_BYTES } from "@strange-quark/dom/journal";
import { nodeId, packedSheetOwner } from "../dist/document.js";

function batch(records, strings) {
  const bytes = new ArrayBuffer(records.length * RECORD_BYTES);
  const view = new DataView(bytes);
  records.forEach(([opcode, a, b, c], index) => {
    const offset = index * RECORD_BYTES;
    view.setUint8(offset, opcode);
    view.setUint32(offset + 4, a, true);
    view.setUint32(offset + 8, b, true);
    view.setUint32(offset + 12, c, true);
  });
  return [bytes, strings];
}

test("bootstrap preserves the static tree and starts a silent journal with imported atoms", () => {
  const journal = new Journal(() => {
    throw new Error("Unexpected flush");
  });
  const batches = [
    batch([
      [Opcode.DefineAtom, 10, 0, AtomKind.Tag],
      [Opcode.DefineAtom, 11, 1, AtomKind.Namespace],
      [Opcode.CreateElement, 42, 10, 11],
      [Opcode.Insert, 3, 42, 0],
    ], ["style", "http://www.w3.org/1999/xhtml"]),
    batch([
      [Opcode.CreateText, 9, 0, 0],
      [Opcode.Insert, 42, 9, 0],
      [Opcode.SheetInsert, 42, 0, 0],
    ], ["body { color: red }"]),
  ];
  const document = bootstrapDocument(journal, 3, 2, batches);
  const style = document.documentElement;
  assert.equal(document.compatMode, "BackCompat");
  assert.equal(style.ownerDocument, document);
  assert.equal(style.parentNode, document);
  assert.equal(style.textContent, "body { color: red }");
  assert.equal(packedSheetOwner(document, 42), style);
  assert.equal(journal.flush(), 0);
  assert.throws(() => bootstrapDocument(journal, 3, 2, batches), /fresh journal/);

  style.appendChild(document.createElement("STYLE"));
  const bytes = new DataView(journal.snapshot());
  const word = (offset) => bytes.getUint32(offset, true);
  assert.equal(word(0), 32);
  assert.equal(word(4), 0);
  assert.deepEqual([word(20), word(24), word(28)], [43, 10, 11]);
  assert.deepEqual([word(36), word(40), word(44)], [42, 43, 0]);
});

test("a failed replay leaves the journal available for a fresh bootstrap", () => {
  const journal = new Journal();
  const invalid = batch([
    [Opcode.DefineAtom, 10, 0, AtomKind.Tag],
    [Opcode.SheetInsert, 42, 0, 0],
  ], ["div"]);
  assert.throws(() => bootstrapDocument(journal, 3, 0, [invalid]), /owning style or link/);
  assert.equal(journal.flush(), 0);

  const document = bootstrapDocument(journal, 3, 1, []);
  assert.equal(document.compatMode, "CSS1Compat");
  assert.equal(document.documentElement, null);
  document.createElement("div");
  const bytes = new DataView(journal.snapshot());
  assert.equal(bytes.getUint8(16), Opcode.DefineAtom);
  assert.equal(bytes.getUint32(20, true), 1);
  assert.equal(bytes.getUint32(52, true), 4);
});

test("effective editability is journaled after bootstrap and follows light DOM moves", () => {
  const journal = new Journal(buffer => new DataView(buffer).getUint32(0, true) / RECORD_BYTES);
  const document = bootstrapDocument(journal, 1, 0, [batch([
    [Opcode.DefineAtom, 1, 0, AtomKind.Tag], [Opcode.DefineAtom, 2, 1, AtomKind.Namespace],
    [Opcode.DefineAtom, 3, 2, AtomKind.Attribute], [Opcode.CreateElement, 2, 1, 2],
    [Opcode.SetAttr, 2, 3, 3], [Opcode.Insert, 1, 2, 0], [Opcode.CreateElement, 3, 1, 2],
    [Opcode.Insert, 2, 3, 0],
  ], ["div", "http://www.w3.org/1999/xhtml", "contenteditable", ""])]);
  function changes() {
    const view = new DataView(journal.snapshot());
    const states = [];
    for (let i = 16; i < 16 + view.getUint32(0, true); i += RECORD_BYTES) {
      if (view.getUint8(i) === Opcode.SetState && view.getUint32(i + 12, true) === ElementState.Editable) {
        states.push([view.getUint32(i + 4, true), view.getUint32(i + 8, true)]);
      }
    }
    journal.flush();
    return states;
  }
  assert.deepEqual(changes(), []);
  installDOM({}, document);
  const bit = 1 << 12;
  assert.deepEqual(changes(), [[2, bit], [3, bit]]);
  const host = document.documentElement;
  const leaf = host.firstChild;
  const island = document.createElement("div");
  island.contentEditable = "false";
  host.appendChild(island);
  assert.deepEqual(changes(), []);
  island.appendChild(leaf);
  assert.deepEqual(changes(), [[3, 0]]);
  host.appendChild(leaf);
  assert.deepEqual(changes(), [[3, bit]]);
  const nested = island.appendChild(document.createElement("b"));
  nested.contentEditable = "plaintext-only";
  assert.deepEqual(changes(), [[nodeId(nested), bit]]);
  host.removeAttribute("contenteditable");
  assert.deepEqual(changes(), [[2, 0], [3, 0]]);
  assert.deepEqual(leaf.getAttributeNames(), []);
  assert.equal(nested.isContentEditable, true);
});
