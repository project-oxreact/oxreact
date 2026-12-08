// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import { PNG } from "pngjs";
import { OxreactDriver } from "../../../../tests/compat/src/oxreact-driver.mjs";

const [runtime, pack] = process.argv.slice(2);
const driver = await OxreactDriver.launch({
  binaryPath: runtime,
  args: [pack],
  width: 160,
  height: 120,
  headless: false,
});
try {
  const list = async () => (await driver.request("window.list")).windows;
  const [main] = await list();
  assert.equal(main.label, "main");
  await assert.rejects(driver.request("window.open", {url: "https://example.org/"}), /app origin/);
  await assert.rejects(driver.request("window.open", {url: "/other%2ehtml"}), /cannot open this document/);
  assert.equal(await driver.eval(`globalThis.board = window.open("/draw/board?mode=edit#top", "_blank"); !board.closed`), true);
  const {windowId: child} = await until(async () => (await list()).find(w => w.windowId !== main.windowId && w.ready), "board presentation");
  const target = (windowId, method, params = {}) => driver.request(method, params, { windowId });
  const evaluate = async (windowId, script) => (await target(windowId, "dom.eval", { script })).value;
  const fill = color => `(() => {
    const cover = document.createElement("div");
    cover.style.cssText = "position:fixed;inset:0;background:${color};z-index:100";
    document.body.appendChild(cover);
    globalThis.marker = "${color}";
    return globalThis.marker;
  })()`;
  const pixel = async windowId => {
    await target(windowId, "frame.waitIdle", { frames: 2 });
    const { pngBase64 } = await target(windowId, "frame.screenshot");
    const { data } = PNG.sync.read(Buffer.from(pngBase64, "base64"));
    return [...data.subarray(0, 4)];
  };

  async function until(read, description) {
    const deadline = performance.now() + 6500;
    while (performance.now() < deadline) {
      const value = await read();
      if (value) return value;
      await new Promise(resolve => setTimeout(resolve, 15));
    }
    assert.fail(description);
  }
  const readyOther = () => until(async () => (await list()).find(w => w.ready && ![child, main.windowId].includes(w.windowId)), "new document");
  await evaluate(child, "sessionStorage.setItem('draft', 'initial'), true");
  assert.deepEqual(await evaluate(child, `globalThis.editor = open("notes", "editor"),
    [editor.closed, typeof editor.document, open("", "editor") === editor, open("/other.html") === null]`),
    [false, "undefined", true, true]);
  const {windowId: editor} = await readyOther();
  assert.deepEqual(await evaluate(editor, "[location.pathname, window.name, opener.closed, typeof opener.document]"),
    ["/draw/notes", "editor", false, "undefined"]);
  assert.equal(await evaluate(editor, "sessionStorage.draft"), "initial");
  await evaluate(editor, `globalThis.changes = [], onstorage = e => changes.push([e.key,e.oldValue,e.newValue,e.url,
    e.storageArea === localStorage,e.isTrusted]), sessionStorage.draft = 'independent', true`);
  assert.equal(await evaluate(child, "sessionStorage.draft"), "initial");
  await evaluate(child, `localStorage.setItem("k","a"), localStorage.setItem("k","a"),
    localStorage.setItem("k","b"), localStorage.removeItem("k"), true`);
  await until(() => evaluate(editor, "changes.length >= 3"), "peer storage events");
  assert.deepEqual(await evaluate(editor, "changes"), [[null,"a"],["a","b"],["b",null]].map(
    ([oldValue,newValue]) => ["k",oldValue,newValue,"http://oxreact.invalid/draw/board?mode=edit#top",true,true]));
  assert.equal(await evaluate(child, "open('other', 'editor') === editor"), true);
  await until(() => evaluate(editor, "location.pathname === '/draw/other'"), "named target navigation");
  await evaluate(child, `globalThis.replies = [], onmessage = event => {
    replies.push([event.origin, event.source === editor, event.data.self === event.data,
      Array.from(event.data.bytes), event.isTrusted]);
  }, true`);
  await evaluate(editor, `onmessage = event => {
    if (event.source === opener) event.source.postMessage(event.data, {targetOrigin: location.origin});
  }, true`);
  assert.deepEqual(await evaluate(child, `(() => {
    const bytes = new Uint8Array([8, 13]);
    const data = {bytes}; data.self = data;
    editor.postMessage("discard", "https://example.org");
    let error; try { editor.postMessage(1, "://"); } catch (e) { error = e.name; }
    editor.postMessage(data, location.origin, [bytes.buffer]);
    return [bytes.byteLength, error];
  })()`), [0, "SyntaxError"]);
  await until(() => evaluate(child, "replies.length === 1"), "cloned reply");
  assert.deepEqual(await evaluate(child, "replies"), [["http://oxreact.invalid", true, true, [8,13], true]]);
  await evaluate(editor, `globalThis.channel = new BroadcastChannel("edit");
    globalThis.broadcasts = []; channel.onmessage = e => broadcasts.push([e.data[0], e.origin, e.source]); true`);
  assert.deepEqual(await evaluate(child, `(() => {
    globalThis.sender = new BroadcastChannel("edit");
    globalThis.peer = new BroadcastChannel("edit");
    globalThis.siblingMessages = [];
    { const sibling = new BroadcastChannel("edit"); sibling.addEventListener("message", e => siblingMessages.push(e.data[0]), {once:true}); }
    globalThis.echo = []; sender.onmessage = () => echo.push("self");
    peer.onmessage = e => echo.push(e.data[0]);
    const bytes = new Uint8Array([42]); sender.postMessage(bytes); bytes[0] = 12;
    peer.close();
    let error; try { peer.postMessage(1); } catch(e) { error = e.name; }
    return [bytes.byteLength, error];
  })()`), [1, "InvalidStateError"]);
  await until(() => evaluate(editor, "broadcasts.length === 1"), "window broadcast");
  assert.deepEqual(await evaluate(editor, "broadcasts"), [[42, "http://oxreact.invalid", null]]);
  assert.deepEqual(await evaluate(child, "echo"), []);
  assert.deepEqual(await evaluate(child, "siblingMessages"), [42]);
  await evaluate(child, `globalThis.workerEcho = null;
    globalThis.broadcastWorker = new Worker(URL.createObjectURL(new Blob([
      'const c = new BroadcastChannel("edit"); c.onmessage = e => postMessage(e.data); postMessage("ready")'
    ], {type:"text/javascript"})));
    broadcastWorker.onmessage = e => { if(e.data === "ready") sender.postMessage(19); else workerEcho = e.data; }; true`);
  await until(() => evaluate(child, "workerEcho === 19"), "worker broadcast");
  await evaluate(child, "broadcastWorker.terminate(), sender.close(), true");
  const setupDatabase = `globalThis.dbLog = [];
    globalThis.openDb = version => {
      const req = indexedDB.open("sibling", version);
      req.onupgradeneeded = () => { if (!req.result.objectStoreNames.includes("items")) req.result.createObjectStore("items"); };
      req.onblocked = e => dbLog.push("blocked:" + e.oldVersion + ":" + e.newVersion);
      req.onsuccess = () => { globalThis.db = req.result; dbLog.push("open:" + db.version);
        db.onversionchange = e => dbLog.push("change:" + e.oldVersion + ":" + e.newVersion); };
    };
    globalThis.put = key => { const tx = db.transaction("items","readwrite");
      tx.objectStore("items").put(key,key); tx.oncomplete = () => dbLog.push("put:" + key); };
    openDb(1), true`;
  for (const id of [child,editor]) {
    await evaluate(id, setupDatabase);
    await until(() => evaluate(id, "dbLog.includes('open:1')"), "database connection");
  }
  await Promise.all([evaluate(child,"put('a'), true"), evaluate(editor,"put('b'), true")]);
  for (const [id,k] of [[child,"a"],[editor,"b"]])
    await until(() => evaluate(id, `dbLog.includes('put:${k}')`), "concurrent write");
  await evaluate(child, `db.close(), openDb(2), true`);
  await until(() => evaluate(editor, "dbLog.includes('change:1:2')"), "old connection versionchange");
  await until(() => evaluate(child, "dbLog.includes('blocked:1:2')"), "blocked upgrade");
  await evaluate(editor, "db.close(), true");
  await until(() => evaluate(child, "dbLog.includes('open:2')"), "resumed upgrade");
  await evaluate(child, `globalThis.keys = []; const tx = db.transaction("items");
    for (const k of ["a","b"]) {const r = tx.objectStore("items").get(k); r.onsuccess = () => keys.push(r.result);} true`);
  await until(() => evaluate(child, "keys.length === 2"), "both writes survived upgrade");
  assert.deepEqual(await evaluate(child, "keys"), ["a","b"]);
  const blobUrl = await evaluate(editor, "URL.createObjectURL(new Blob(['from editor']))");
  await evaluate(child, `globalThis.blobUrl = ${JSON.stringify(blobUrl)}, globalThis.blobText = null,
    fetch(blobUrl).then(r => r.text()).then(s => blobText = s), true`);
  await until(() => evaluate(child, "blobText === 'from editor'"), "shared object URL");
  await evaluate(child, "editor.close(), true");
  await until(() => evaluate(child, "editor.closed"), "closed proxy");
  // Removing the native window precedes joining its document thread. A fetch
  // that already captured the bytes may finish while that thread shuts down.
  await until(() => evaluate(child, `if (!globalThis.revoked)
    fetch(blobUrl).catch(() => globalThis.revoked = true); Boolean(globalThis.revoked)`), "creator teardown revoked object URL");
  assert.equal(await evaluate(child, "open('/private', 'editor', 'noreferrer') === null"), true);
  const {windowId: privateId} = await readyOther();
  assert.deepEqual(await evaluate(privateId, "[window.opener === null, sessionStorage.getItem('draft')]"), [true, null]);
  await target(privateId, "window.requestClose");

  assert.deepEqual((await list()).map(w => [w.windowId, w.ready]), [[main.windowId, true], [child, true]]);
  assert.equal(await evaluate(child, "location.pathname + location.search + location.hash"), "/draw/board?mode=edit#top");
  await evaluate(main.windowId, "Array.prototype.oxreactOwner = 1, document.body.id = 'primary', true");
  assert.deepEqual(await evaluate(child, "[[].oxreactOwner ?? null, document.body.id, new URL('next', location.href).pathname]"),
    [null, "", "/draw/next"]);
  await evaluate(main.windowId, fill("red"));
  assert.equal(await evaluate(child, "typeof globalThis.marker"), "undefined");
  await evaluate(child, fill("blue"));
  assert.equal(await driver.eval("globalThis.marker"), "red");
  assert.deepEqual(await pixel(main.windowId), [255, 0, 0, 255]);
  assert.deepEqual(await pixel(child), [0, 0, 255, 255]);
  assert.equal((await target(child, "frame.nextPresented")).windowId, child);
  await assert.rejects(target("9999", "dom.eval", { script: "1" }), /unknown windowId/);

  const press = async (id, key, code) => {
    for (const kind of ["down", "up"]) await target(id, "input.key", {kind, key, code, modifiers: 0});
  };
  await evaluate(main.windowId, `globalThis.keypresses = [], globalThis.packet = null;
    addEventListener("keydown", e => keypresses.push(e.key));
    onmessage = e => { if (e.source === board) packet = Array.from(e.data); }; true`);
  await evaluate(child, `onmessage = e => { if (e.source === opener) {
    const bytes = e.data; addEventListener("keydown", () => opener.postMessage(bytes, location.origin), {once: true});
    globalThis.armed = true;
  }}; true`);
  await evaluate(main.windowId, `const bytes = new Uint8Array([17, 23]);
    board.postMessage(bytes, location.origin); bytes[0] = 99; true`);
  await until(() => evaluate(child, "globalThis.armed === true"), "child received cloned bytes");
  await press(child, "e", "KeyE");
  await until(() => driver.eval("packet !== null"), "child handled addressed input");
  assert.deepEqual(await driver.eval("[packet, keypresses]"), [[17, 23], []]);
  assert.deepEqual(await target(child, "window.requestClose"), {closed: true});
  assert.equal(await driver.eval("board.closed"), true);
  await assert.rejects(target(child, "dom.eval", {script: "true"}), /window closed/);
  await press(main.windowId, "m", "KeyM");
  await until(() => driver.eval('keypresses.includes("m")'), "primary remains interactive");
  assert.deepEqual(await pixel(main.windowId), [255, 0, 0, 255]);

  // Also close the primary first and verify the surviving window still presents.
  const {windowId: survivor} = await driver.request("window.open");
  await evaluate(survivor, fill("blue"));
  assert.deepEqual(await driver.request("window.requestClose"), { closed: true });
  await assert.rejects(driver.eval("document.title"), /primary window closed/);
  await assert.rejects(target(main.windowId, "frame.nextPresented"), /window closed/);
  assert.deepEqual(await pixel(survivor), [0, 0, 255, 255]);
  const another = await driver.request("window.open");
  assert.notEqual(another.windowId, survivor);
  await target(another.windowId, "window.requestClose");
  assert.deepEqual((await list()).map(w => w.windowId), [survivor]);
  assert.equal(driver.stderrText().match(/oxreact-startup device /g)?.length, 1);
  assert.deepEqual(await driver.request("app.quit"), {ok: true});
} finally {
  await driver.close();
}
