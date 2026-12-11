// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import { bootstrapDocument, flushDocument, installDocumentBindings, installDOM } from "@oxreact/dom";
import { Journal, RECORD_BYTES, TracingJournal } from "@oxreact/dom/journal";

// A fake engine whose layout generation moves when it lays out: a read lays
// out if a flush made the tree dirty, and `frame()` lays out as a frame does.
function setup({ tracing = true } = {}) {
  const state = { dirty: false, generation: 1, generationReads: 0 };
  const warnings = [];
  const original = console.warn;
  console.warn = (text) => warnings.push(String(text));
  const sink = (buffer) => {
    state.dirty = true;
    return new DataView(buffer).getUint32(0, true) / RECORD_BYTES;
  };
  const global = {};
  const document = bootstrapDocument(tracing ? new TracingJournal(sink) : new Journal(sink), 1, 0, []);
  installDOM(global, document);
  const html = document.appendChild(document.createElement("html"));
  html.append(document.createElement("head"), document.createElement("body"));
  installDocumentBindings(global, document, {
    parseFragment() { return []; },
    query(kind) {
      if (state.dirty) {
        state.dirty = false;
        state.generation++;
      }
      if (kind === 1) return { x: 0, y: 0, width: 10, height: 10 };
      throw new Error(`unexpected query ${kind}`);
    },
    layoutGeneration() {
      state.generationReads++;
      return state.generation;
    },
    scrollOffset() { return { left: 0, top: 0 }; },
    queryNumber() { return 0; },
    postTask(callback) { queueMicrotask(callback); },
  });
  const box = document.body.appendChild(document.createElement("div"));
  // Settle the page: the setup writes are not the test's.
  box.getBoundingClientRect();
  warnings.length = 0;
  return {
    state, warnings, document, box,
    // A frame flushes the journal, then lays out.
    frame() {
      flushDocument(document);
      if (state.dirty) { state.dirty = false; state.generation++; }
    },
    restore() { console.warn = original; },
  };
}

function writeThenRead(box, value) {
  box.setAttribute("data-x", value);
  return box.getBoundingClientRect();
}

test("a read after a write forces a layout and names both sites", () => {
  const t = setup();
  try {
    writeThenRead(t.box, "1");
    assert.equal(t.warnings.length, 1);
    const [text] = t.warnings;
    assert.match(text, /^Forced synchronous layout/);
    assert.match(text, /read:\n\s+at writeThenRead/);
    assert.match(text, /after this change:\n\s+at writeThenRead/);
    assert.doesNotMatch(text, /@oxreact\/dom\/dist/, "runtime frames are not shown");
  } finally { t.restore(); }
});

test("reads with nothing changed, or after a frame laid out, are not forced", () => {
  const t = setup();
  try {
    t.box.getBoundingClientRect();
    t.box.getBoundingClientRect();
    t.box.setAttribute("data-x", "1");
    t.frame();
    t.box.getBoundingClientRect();
    assert.deepEqual(t.warnings, []);
  } finally { t.restore(); }
});

test("a relayout the page did not cause is not blamed on it", () => {
  const t = setup();
  try {
    t.state.generation++; // an image arrived and the engine laid out again
    t.box.getBoundingClientRect();
    assert.deepEqual(t.warnings, []);
  } finally { t.restore(); }
});

test("each site is reported once", () => {
  const t = setup();
  try {
    writeThenRead(t.box, "1");
    writeThenRead(t.box, "2");
    assert.equal(t.warnings.length, 1);
    t.box.setAttribute("data-y", "1");
    t.box.getBoundingClientRect(); // a different read site
    assert.equal(t.warnings.length, 2);
  } finally { t.restore(); }
});

test("alternating reads and writes in one task report layout thrashing once", async () => {
  const t = setup();
  try {
    for (let i = 0; i < 12; i++) writeThenRead(t.box, String(i));
    const thrash = t.warnings.filter((text) => text.startsWith("Layout thrashing: 10 forced layouts"));
    assert.equal(thrash.length, 1);
    await Promise.resolve();
    t.warnings.length = 0;
    for (let i = 0; i < 3; i++) writeThenRead(t.box, String(i));
    assert.equal(t.warnings.filter((text) => text.startsWith("Layout thrashing")).length, 0, "the count starts over each task");
  } finally { t.restore(); }
});

test("without detection nothing is traced and the engine generation is never read", () => {
  const t = setup({ tracing: false });
  try {
    writeThenRead(t.box, "1");
    writeThenRead(t.box, "2");
    assert.deepEqual(t.warnings, []);
    assert.equal(t.state.generationReads, 0);
  } finally { t.restore(); }
});

test("detection leaves the batches the engine receives byte-identical", () => {
  const run = (tracing) => {
    const batches = [];
    const sink = (buffer, length) => {
      batches.push(Buffer.from(new Uint8Array(buffer, 0, length)));
      return new DataView(buffer).getUint32(0, true) / RECORD_BYTES;
    };
    const document = bootstrapDocument(tracing ? new TracingJournal(sink) : new Journal(sink), 1, 0, []);
    installDOM({}, document);
    const html = document.appendChild(document.createElement("html"));
    const body = html.appendChild(document.createElement("body"));
    for (let i = 0; i < 20; i++) {
      const child = body.appendChild(document.createElement("p"));
      child.setAttribute("class", `c${i}`);
      child.textContent = `row ${i}`;
      child.style.color = "red";
    }
    document.documentElement.remove();
    flushDocument(document);
    return batches;
  };
  const plain = run(false);
  const traced = run(true);
  assert.ok(plain.length > 0, "the page flushed");
  assert.deepEqual(traced.map((b) => b.toString("hex")), plain.map((b) => b.toString("hex")));
});
