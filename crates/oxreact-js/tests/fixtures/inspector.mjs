// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { once } from "node:events";
import { setTimeout as delay } from "node:timers/promises";
import { SourceMap } from "node:module";

const origin = process.argv[2];
const targets = async () => (await fetch(origin + "/json/list")).json();
const watchdog = setTimeout(() => { console.error("CDP fixture timed out at " + step); process.exit(1); }, 25_000);
let step = "discover";

class Client {
  constructor(url) {
    this.socket = new WebSocket(url);
    this.pending = [];
    this.events = [];
    this.ids = 0;
    this.closed = once(this.socket, "close");
    this.socket.onmessage = ({ data }) => {
      const message = JSON.parse(data);
      const index = this.pending.findIndex(waiter => waiter.matches(message));
      if (index < 0) this.events.push(message);
      else this.pending.splice(index, 1)[0].resolve(message);
    };
  }
  static async open(url) {
    const client = new Client(url);
    await once(client.socket, "open");
    return client;
  }
  next(matches) {
    const index = this.events.findIndex(matches);
    if (index >= 0) return Promise.resolve(this.events.splice(index, 1)[0]);
    return new Promise(resolve => this.pending.push({ matches, resolve }));
  }
  async call(method, params = {}) {
    const id = ++this.ids;
    this.socket.send(JSON.stringify({ id, method, params }));
    const message = await this.next(m => m.id === id);
    if (message.error) throw Error(method + ": " + JSON.stringify(message.error));
    return message.result;
  }
  async event(method, predicate = () => true) {
    return (await this.next(m => m.method === method && predicate(m.params))).params;
  }
  async eval(expression, contextId) {
    const { result, exceptionDetails } = await this.call("Runtime.evaluate", { expression, contextId, returnByValue: true });
    assert.equal(exceptionDetails, undefined, result.description);
    return result.value;
  }
}

try {
  const [page] = await targets();
  const client = await Client.open(page.webSocketDebuggerUrl);
  await client.call("Runtime.enable");
  await client.call("Debugger.enable");
  await client.call("Page.enable");
  assert.equal(await client.eval("typeof firstRan"), "undefined");
  step = "break on start";
  await client.call("Runtime.runIfWaitingForDebugger");
  const initial = await client.event("Debugger.paused");
  assert.equal(initial.reason, "Break on start");
  assert.equal(await client.eval("typeof firstRan"), "undefined");
  const first = await client.call("Debugger.getScriptSource", { scriptId: initial.callFrames[0].location.scriptId });
  assert.match(first.scriptSource, /window.__boot = 1/);
  assert.equal(await client.eval("typeof __boot"), "undefined");
  await client.call("Debugger.resume");
  const parsed = await client.event("Debugger.scriptParsed", event => event.url.endsWith("/assets/main.js"));

  step = "authored breakpoint";
  const decoded = await (await fetch(parsed.sourceMapURL)).json();
  assert.deepEqual(decoded.sources, ["http://oxreact.invalid/src/math.ts"]);
  assert.match(decoded.sourcesContent[0], /const local/);
  const map = new SourceMap(decoded);
  const { scriptSource } = await client.call("Debugger.getScriptSource", { scriptId: parsed.scriptId });
  const pos = scriptSource.split("\n").map((_, line) => map.findEntry(line, 0))
    .find(entry => entry.originalSource === decoded.sources[0] && entry.originalLine === 2);
  assert.ok(pos);
  const { breakpointId } = await client.call("Debugger.setBreakpointByUrl", {
    url: parsed.url, lineNumber: pos.generatedLine, columnNumber: pos.generatedColumn,
  });
  const calculation = client.eval("measured(19)");
  const hit = await client.event("Debugger.paused");
  assert.ok(hit.hitBreakpoints.includes(breakpointId));
  const call = hit.callFrames[0];
  const authored = map.findEntry(call.location.lineNumber, call.location.columnNumber);
  assert.equal(authored.originalSource, decoded.sources[0]);
  assert.equal(authored.originalLine + 1, 3);
  assert.equal((await client.call("Debugger.evaluateOnCallFrame", { callFrameId: call.callFrameId, expression: "local" })).result.value, 21);
  await client.call("Debugger.resume");
  assert.equal(await calculation, 42);

  step = "console and profiler";
  await client.eval("console.warn('inspect', {answer: 42})\n//# sourceURL=http://oxreact.invalid/print.js");
  const log = await client.event("Runtime.consoleAPICalled", e => e.type === "warning" && e.args[0].value === "inspect");
  assert.equal(log.stackTrace.callFrames[0].url, "http://oxreact.invalid/print.js");
  const properties = await client.call("Runtime.getProperties", { objectId: log.args[1].objectId, ownProperties: true });
  assert.equal(properties.result.find(p => p.name === "answer").value.value, 42);
  await client.eval(`const app = document.getElementById("app");
    app.getBoundingClientRect();
    app.style.width = "55px";
    app.getBoundingClientRect(); 0
    //# sourceURL=http://oxreact.invalid/resize.js`);
  const forced = await client.event("Runtime.consoleAPICalled", e =>
    e.type === "warning" && typeof e.args[0]?.value === "string" &&
    e.args[0].value.startsWith("Forced synchronous layout:") && e.args[0].value.includes("/resize.js"));
  assert.match(forced.args[0].value, /read:[\s\S]*resize.js[\s\S]*after this change:[\s\S]*resize.js/);
  assert.equal(forced.stackTrace.callFrames[0].url, "http://oxreact.invalid/resize.js");
  await client.call("Profiler.enable");
  await client.call("Profiler.start");
  assert.ok(await client.eval("profileWork()") > 0);
  const {profile} = await client.call("Profiler.stop");
  assert.ok(profile.samples.length && profile.nodes.some(n => n.callFrame.functionName === "profileWork"));

  step = "uncaught script error";
  await client.eval("try { throwInApp() } catch {}");
  await client.eval("addEventListener('error', e => e.preventDefault(), {once:true}); setTimeout(throwInApp, 0); 0");
  // The second timer is a barrier after the canceled event.
  await client.eval("setTimeout(() => { globalThis.afterCanceled = true }, 0); 0");
  while (!await client.eval("globalThis.afterCanceled")) await delay(5);
  assert.ok(!client.events.some(e => e.method === "Runtime.exceptionThrown"));
  await client.eval("setTimeout(throwInApp, 0); 0");
  const { exceptionDetails } = await client.event("Runtime.exceptionThrown");
  assert.equal(exceptionDetails.url, parsed.url);
  const source = (await client.call("Debugger.getScriptSource", { scriptId: parsed.scriptId })).scriptSource;
  assert.equal(source.split("\n")[exceptionDetails.lineNumber].slice(exceptionDetails.columnNumber, exceptionDetails.columnNumber + 3), "new");
  assert.equal(exceptionDetails.stackTrace.callFrames[0].scriptId, parsed.scriptId);
  assert.equal(exceptionDetails.exception.subtype, "error");
  const errorProps = await client.call("Runtime.getProperties", { objectId: exceptionDetails.exception.objectId, ownProperties: true });
  assert.equal(errorProps.result.find(p => p.name === "marker").value.value, 42);

  assert.ok(!client.events.some(e => e.method === "Runtime.consoleAPICalled" && e.params.type === "error"));
  await client.eval("console.error('explicit call')");
  assert.equal((await client.event("Runtime.consoleAPICalled", e => e.type === "error")).args[0].value, "explicit call");
  await client.eval("const savedError = console.error; console.error = () => { globalThis.userConsoleCalled = true }; setTimeout(throwInApp, 0); 0");
  await client.event("Runtime.exceptionThrown");
  assert.equal(await client.eval("console.error = savedError; userConsoleCalled"), true);

  await client.eval("setTimeout(() => throwInApp({marker:43}), 0); 0");
  const plain = (await client.event("Runtime.exceptionThrown")).exceptionDetails;
  assert.equal(plain.url, parsed.url);
  assert.match(source.split("\n")[plain.lineNumber], /throw value/);

  step = "late rejection handler";
  await client.eval(`setTimeout(() => {
    Promise.reject(new Error("same turn")).catch(() => {});
    globalThis.latePromise = Promise.reject(new Error("late handler"));
  }, 0); 0`);
  const rejection = (await client.event("Runtime.exceptionThrown")).exceptionDetails;
  assert.match(rejection.text, /Uncaught \(in promise\)/);
  assert.match(rejection.exception.description, /late handler/);
  await client.eval("setTimeout(() => latePromise.catch(() => {}), 0); 0");
  const revoked = await client.event("Runtime.exceptionRevoked");
  assert.equal(revoked.exceptionId, rejection.exceptionId);
  assert.ok(!client.events.some(e => e.method === "Runtime.exceptionThrown"));

  step = "heap snapshot";
  await client.call("HeapProfiler.enable");
  await client.call("HeapProfiler.takeHeapSnapshot");
  const chunks = client.events.filter(e => e.method === "HeapProfiler.addHeapSnapshotChunk");
  assert.ok(chunks.length > 0);
  const heap = JSON.parse(chunks.map(e => e.params.chunk).join(""));
  assert.ok(heap.snapshot.node_count > 0 && heap.nodes.length > 0);
  await client.call("HeapProfiler.disable");

  step = "iframe navigation";
  await client.eval("globalThis.frame = document.body.appendChild(document.createElement('iframe')); 0");
  const child = (await client.event("Runtime.executionContextCreated", e => e.context.name === "about:blank")).context;
  assert.equal(child.origin, "http://oxreact.invalid");
  assert.equal(await client.eval("window !== top", child.id), true);
  const {frameTree} = await client.call("Page.getFrameTree");
  assert.equal(frameTree.childFrames[0].frame.id, child.auxData.frameId);
  await client.eval("frame.srcdoc = '<html><body>new</body></html>'; 0");
  await client.event("Runtime.executionContextDestroyed", e => e.executionContextId === child.id);
  const navigated = (await client.event("Runtime.executionContextCreated", e => e.context.name === "about:srcdoc")).context;
  assert.equal(navigated.auxData.frameId, child.auxData.frameId);
  assert.notEqual(navigated.id, child.id);
  assert.equal(await client.eval("document.body.textContent", navigated.id), "new");
  await client.eval("console.info(42)", navigated.id);
  const childLog = await client.event("Runtime.consoleAPICalled", e => e.type === "info");
  assert.equal(childLog.executionContextId, navigated.id);
  await client.eval("setTimeout(() => reportError(new Error('frame failure')), 0); 0", navigated.id);
  const frameError = await client.event("Runtime.exceptionThrown");
  assert.equal(frameError.exceptionDetails.executionContextId, navigated.id);
  await client.eval("frame.remove()");
  await client.event("Page.frameDetached", e => e.frameId === navigated.auxData.frameId);
  await assert.rejects(client.eval("true", navigated.id));

  step = "pause and terminate worker";
  await client.eval("globalThis.job = new Worker('/worker.js', {name:'test worker'}); 0");
  let worker;
  while (!(worker = (await targets()).find(t => t.type === "worker"))) await delay(10);
  let childClient = await Client.open(worker.webSocketDebuggerUrl);
  await childClient.call("Runtime.enable");
  const workerContext = (await childClient.event("Runtime.executionContextCreated")).context;
  assert.equal(workerContext.origin, "http://oxreact.invalid");
  await childClient.call("Debugger.enable");
  assert.equal(await childClient.eval("typeof postMessage"), "function");
  await childClient.eval("console.warn('worker')");
  const workerLog = await childClient.event("Runtime.consoleAPICalled", e => e.type === "warning");
  assert.equal(workerLog.executionContextId, workerContext.id);
  await client.eval("job.onerror = event => event.preventDefault(); job.postMessage('fail')");
  const workerError = await childClient.event("Runtime.exceptionThrown");
  assert.equal(workerError.exceptionDetails.executionContextId, workerContext.id);
  assert.equal(workerError.exceptionDetails.url, worker.url);
  assert.match(workerError.exceptionDetails.exception.description, /worker failure/);
  await client.eval("job.onmessage = () => { globalThis.workerResumed = true }; job.postMessage(0)");
  await childClient.event("Debugger.paused");
  assert.equal(await client.eval("firstRan"), true);
  childClient.socket.close();
  await childClient.closed;
  while (!await client.eval("globalThis.workerResumed")) await delay(10);
  childClient = await Client.open(worker.webSocketDebuggerUrl);
  await childClient.call("Debugger.enable");
  await client.eval("job.postMessage(0)");
  await childClient.event("Debugger.paused");
  await client.eval("job.terminate()");
  await childClient.closed;
  assert.ok(!(await targets()).some(t => t.id === worker.id));

  step = "close paused window";
  void client.eval("debugger; 0").catch(() => {});
  await client.event("Debugger.paused");
  console.log("close paused window");
  await client.closed;
  assert.deepEqual(await targets(), []);
} finally {
  clearTimeout(watchdog);
}
