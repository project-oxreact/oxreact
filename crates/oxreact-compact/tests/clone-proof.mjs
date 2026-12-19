// SPDX-License-Identifier: MIT
// The same script runs in a real window realm on both hosts and Chromium.
// Report booleans only. Do not copy application data, exception text or stacks.
import assert from "node:assert/strict";
import path from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { chromium } from "playwright-core";
import { chromiumRenderOptions, findChromiumPath } from "../../../scripts/chromium-path.mjs";
import { OxreactDriver } from "../../../tests/compat/src/oxreact-driver.mjs";

function probe(retainURL) {
  const results = globalThis.cloneResults = {};
  const check = (name, run) => {
    try { results[name] = run() === true; }
    catch { results[name] = false; }
  };
  const rejects = run => {
    try { run(); return false; }
    catch (e) { return e.name === "DataCloneError"; }
  };
  check("cycles", () => {
    const graph = new Map();
    const set = new Set([graph]);
    graph.set(graph, set);
    const c = structuredClone({ graph, set });
    return c.graph.get(c.graph) === c.set && c.set.has(c.graph);
  });
  check("sparse", () => {
    const a = [, undefined, ,];
    Object.defineProperty(a, "__proto__", {value: 7, enumerable: true});
    const c = structuredClone(a);
    return !(0 in c) && 1 in c && c.length === 3 && c.__proto__ === 7 && c instanceof Array;
  });
  check("deletedProperty", () => {
    const v = {get first() { delete this.second; return 1; }, second: 2};
    return !Object.hasOwn(structuredClone(v), "second");
  });
  check("getterException", () => {
    const b = new ArrayBuffer(5);
    const marker = {};
    try { structuredClone({get value() { throw marker; }}, {transfer:[b]}); }
    catch (e) { return e === marker && b.byteLength === 5; }
  });
  check("transferOrder", () => {
    const b = new ArrayBuffer(8);
    const v = new Uint16Array(b, 2, 2);
    const c = structuredClone({b, v, d:new DataView(b, 1, 4), get last() { v[0] = 37; return 1; }}, {transfer:[b]});
    return c.b === c.v.buffer && c.b === c.d.buffer && c.d.byteOffset === 1 &&
      c.d.byteLength === 4 && c.v[0] === 37 && c.v.byteOffset === 2 && b.detached && !v.byteLength;
  });
  check("transferValidation", () => {
    const b = new ArrayBuffer(1);
    let read = false;
    return rejects(() => structuredClone({get x() { read = true; }}, {transfer:[b,b]})) &&
      !read && rejects(() => structuredClone({bad:Symbol()}, {transfer:[b]})) && !b.detached;
  });
  check("detached", () => {
    const b = new ArrayBuffer(2), d = new DataView(b);
    structuredClone(1, {transfer:[b]});
    return b.detached && rejects(() => structuredClone(d)) && rejects(() => structuredClone(b));
  });
  check("bufferShadow", () => {
    const a = new Uint8Array([8]);
    Object.defineProperty(a, "buffer", {get() { throw 1; }});
    return structuredClone(a)[0] === 8;
  });
  check("boxed", () => {
    const x = Object(3n);
    const c = structuredClone([x,x,new Number(-0),new Boolean(false),new String("abc")]);
    return c[0] === c[1] && c[0].valueOf() === 3n && Object.is(c[2].valueOf(),-0) &&
      c[3].valueOf() === false && c[4].valueOf() === "abc";
  });
  check("errorCause", () => {
    const a = new TypeError("a", {cause:{x:2}});
    a.extra = 42;
    const c = structuredClone([a,a.cause]);
    return c[0] instanceof TypeError && c[0].cause === c[1] && c[0].message === "a" &&
      !Object.keys(c[0]).length && Object.hasOwn(c[0], "cause");
  });
  check("errorNames", () => {
    const a = new TypeError();
    a.name = "CustomError";
    const c = structuredClone(a);
    return c.constructor === Error && c.name === "Error" && !Object.hasOwn(c, "message");
  });
  check("file", () => {
    const file = new File(["hi"], "x", {lastModified:17, type:"TEXT/PLAIN"});
    const c = structuredClone([file,file,new Blob(["abc"])]);
    return c[0] instanceof File && c[0] === c[1] && c[0].name === "x" && c[0].type === "text/plain" &&
      c[0].lastModified === 17 && c[0].size === 2 && c[2] instanceof Blob && c[2].size === 3;
  });
  check("intrinsics", () => {
    const m = new Map([[1,2]]), s = new Set([7]), d = new Date(333);
    m[Symbol.iterator] = s[Symbol.iterator] = d.getTime = () => { throw 1; };
    const c = structuredClone([m,s,d]);
    return c[0].get(1) === 2 && c[1].has(7) && c[2].getTime() === 333;
  });
  check("collectionSnapshot", () => {
    const m = new Map();
    m.set("a", {get go() { m.clear(); return 1; }});
    m.set("b", 2);
    return structuredClone(m).get("b") === 2;
  });
  check("tag", () => structuredClone({get [Symbol.toStringTag]() { throw 1; }, ok:1}).ok === 1);
  check("proxy", () => {
    let called = false;
    const p = new Proxy({}, {ownKeys() { called = true; return []; }});
    return rejects(() => structuredClone(p)) && !called;
  });
  for (const [name, value] of Object.entries({event:new Event("x"), target:new EventTarget(),
    element:document.body, promise:Promise.resolve(), weak:new WeakMap(), symbol:Object(Symbol())})) {
    check(name, () => rejects(() => structuredClone(value)));
  }
  const w = document.body.appendChild(document.createElement("iframe")).contentWindow;
  check("receiverRealm", () => {
    const c = w.structuredClone([new Date(4),new SyntaxError("bad"),new Uint8Array(8),new Map(),new Blob(["x"])]);
    return c instanceof w.Array && c[0] instanceof w.Date && c[1] instanceof w.SyntaxError &&
      c[2] instanceof w.Uint8Array && c[3] instanceof w.Map && c[4] instanceof w.Blob && c[4].size === 1;
  });
  check("foreignEvent", () => rejects(() => structuredClone(new w.Event("foreign"))));
  results.frameMessage = false;
  w.onmessage = ({data}) => {
    results.frameMessage = data instanceof w.Array && data[0] instanceof w.File &&
      data[0].name === "a" && data[1] instanceof w.RangeError;
  };
  check("frameSend", () => {
    w.postMessage([new File(["x"],"a"), new RangeError("bad")], "*");
    return true;
  });
  function echo() {
    onmessage = ({data:x}) => {
      const copy = structuredClone(x);
      const ok = x.view instanceof Uint8Array && x.file instanceof File && x.date instanceof Date &&
        x.error instanceof TypeError && x.map instanceof Map && x.map.get(x) === x.file &&
        x.view.buffer === x.buffer && x.view[0] === 91 && copy.map.get(copy) === copy.file;
      postMessage({x,ok}, [x.buffer]);
      postMessage(x.buffer.detached);
    };
  }
  results.workerGraph = results.workerDetach = false;
  check("workerSend", () => {
    const url = URL.createObjectURL(new Blob(["(" + echo.toString() + ")()"], {type:"text/javascript"}));
    const worker = new Worker(url);
    // The optional diagnostic keeps worker startup independent of an
    // immediate Blob URL revocation. Both modes require both replies.
    if (!retainURL) URL.revokeObjectURL(url);
    worker.onmessage = ({data}) => {
      if (typeof data === "boolean") {
        results.workerDetach = data;
        worker.terminate();
        if (retainURL) URL.revokeObjectURL(url);
        return;
      }
      const {x,ok} = data;
      results.workerGraph = ok && x.file instanceof File && x.file.lastModified === 9 &&
        x.error instanceof TypeError && x.map.get(x) === x.file && x.view instanceof Uint8Array &&
        x.view.buffer === x.buffer && x.view[0] === 91;
    };
    const view = new w.Uint8Array(5);
    const x = {view, buffer:view.buffer, file:new w.File(["abc"],"x",{lastModified:9}),
      error:new w.TypeError("worker"), map:new w.Map(), date:new w.Date(7),
      get last() {view[0]=91; return 1;}};
    x.map.set(x,x.file);
    worker.postMessage(x,[x.buffer]);
    return x.buffer.detached;
  });
  return true;
}

const [engine, runtime, pack] = process.argv.slice(2);
const script = "(" + probe.toString() + ")(" + process.argv.includes("--retain-url") + ")";
async function run() {
  if (engine === "chromium") {
    const browser = await chromium.launch({...chromiumRenderOptions(), executablePath:findChromiumPath({allowSystem:false})});
    try {
      const page = await browser.newPage();
      await page.setContent("<!doctype html><body></body>");
      await page.evaluate(script);
      await delay(1000);
      return await page.evaluate("cloneResults");
    } finally { await browser.close(); }
  }
  assert(["compact", "reference"].includes(engine));
  const driver = await OxreactDriver.launch({binaryPath:path.resolve(runtime), stdioControl:engine === "compact",
    args:[path.resolve(pack)], env:{OXREACT_COMPACT_WORKERS:"1"}});
  try {
    await driver.eval(script);
    await delay(1000);
    await driver.waitForIdle();
    return await driver.eval("cloneResults");
  } finally { await driver.close(); }
}
const results = await run();
console.log(JSON.stringify(results));
assert.equal(Object.keys(results).length, 29);
assert.deepEqual(Object.keys(results).filter(key => results[key] !== true), []);
