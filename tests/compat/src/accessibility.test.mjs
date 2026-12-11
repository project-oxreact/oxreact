// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright-core";
import { findChromiumPath, chromiumRenderOptions } from "../../../scripts/chromium-path.mjs";
import { Client } from "../../../crates/oxreact-js/tests/fixtures/cdp.mjs";
import { OxreactDriver } from "./oxreact-driver.mjs";

const root = fileURLToPath(new URL("../../../", import.meta.url));
const fixture = path.join(root, "tests/a11y/basic.html");
const bin = name => path.join(root, "target/debug", name + (process.platform === "win32" ? ".exe" : ""));

for (const dpr of [1, 2]) {
  test(`the window accessibility tree follows layout, control state and focus at DPR ${dpr}`, {
    skip: process.env.OXREACT_GPU_TESTS !== "1", timeout: 90_000,
  }, () => compareWindowTree(dpr));
}

async function compareWindowTree(dpr) {
  const work = await fs.mkdtemp(path.join(os.tmpdir(), "oxreact-a11y-"));
  let driver, browser;
  try {
    const pack = path.join(work, "fixture.oxpak");
    execFileSync(process.env.OXREACT_BIN ?? bin("oxreact"),
      ["pack", path.dirname(fixture), "--html", fixture, "--out", pack], { timeout: 15_000 });
    driver = await OxreactDriver.launch({ binaryPath: process.env.OXREACT_RUNTIME_BIN ?? bin("oxreact-runtime"),
      args: [pack], width: 800, height: 600, dpr, gpuAdapter: process.env.OXREACT_GPU_ADAPTER });
    browser = await chromium.launch({ executablePath: findChromiumPath(), ...chromiumRenderOptions() });
    const page = await browser.newPage({ viewport: { width: 800, height: 600 }, deviceScaleFactor: dpr });
    await page.setContent(await fs.readFile(fixture, "utf8"));
    const cdp = await page.context().newCDPSession(page);
    await cdp.send("Accessibility.enable");
    for (const mutation of [
      "document.getElementById('save').focus()",
      "document.getElementById('save').setAttribute('aria-label','Apply'); document.getElementById('scroller').scrollTop=30; document.getElementById('drink').selectedIndex=1; document.getElementById('notify').checked=false; document.getElementById('notify').focus()",
    ]) {
      await page.evaluate(mutation);
      await driver.eval(mutation);
      const tree = await driver.accessibilityTree();
      const { nodes } = await cdp.send("Accessibility.getFullAXTree");
      for (const [id, role] of Object.entries({ heading: "Heading", save: "Button", disabled: "Button", notify: "CheckBox" })) {
        const actual = tree.nodes.find(n => n.authorId === id);
        const expected = nodes.find(n => !n.ignored && n.role.value === role.toLowerCase() && n.name.value === actual?.name);
        assert.ok(expected, JSON.stringify(actual));
        assert.equal(actual.role, role);
        const props = Object.fromEntries(expected.properties.map(p => [p.name, p.value.value]));
        assert.equal(actual.id === tree.focus, !!props.focused, id);
        assert.equal(actual.disabled, !!props.disabled, id);
        if (id === "notify") assert.equal(actual.checked.toLowerCase(), props.checked);
        if (id === "heading") assert.equal(actual.level, props.level);
      }
      const byAuthor = id => tree.nodes.find(n => n.authorId === id);
      for (const [id, role] of [["named","heading"],["email","textbox"],["notes","textbox"],["self","button"],["decorated","button"],["range","slider"],["from-value","button"],["star","image"]]) {
        const actual = byAuthor(id);
        const expected = nodes.find(n => !n.ignored && n.role.value === role && n.name.value === actual.name);
        assert.ok(expected, id + " AX name: " + actual.name);
        assert.equal(actual.description ?? "", expected.description?.value ?? "", id);
      }
      const drink = nodes.find(n => n.role.value === "combobox" && n.name.value === "Drink");
      assert.equal(byAuthor("drink").value, drink.value.value);
      assert.equal(byAuthor("tea").selected, drink.value.value === "Tea");
      assert.ok(!byAuthor("skip-wrapper") && byAuthor("promoted"));
      const marker = byAuthor("numbered").children.map(id => tree.nodes.find(n => n.id === id)).find(n => n.role === "ListMarker");
      assert.equal(marker.value.trim(), "7.");
      const generated = byAuthor("decorated").children.map(id => tree.nodes.find(n => n.id === id)?.value);
      assert.deepEqual(generated.map(s => s.trim()), ["Open","new","window"]);
      assert.ok(nodes.some(n => n.role.value === "table" && n.name.value === "Scores"));
      assert.equal(byAuthor("grid").table.rows, 2);
      assert.equal(byAuthor("grid").table.columns, 3);
      assert.equal(byAuthor("score").table.column, 1);
      assert.equal(byAuthor("score").table.row, 1);
      assert.equal(byAuthor("notes").value, "one\ntwo");
      assert.equal(byAuthor("from-value").name, "3");
      assert.deepEqual(byAuthor("owner").children, ["unlisted","second","external","first"].map(id => byAuthor(id).id));
      assert.equal(byAuthor("range").numericValue, 2);
      assert.ok(byAuthor("range").actions.includes("Increment"));
      assert.ok(!byAuthor("range").actions.includes("SetValue"));
      assert.ok(byAuthor("notes").actions.includes("SetTextSelection"));
      assert.equal(byAuthor("range").value, "Medium");
      assert.deepEqual(byAuthor("choices").controls, [byAuthor("status").id]);
      assert.ok(byAuthor("choices").children.includes(byAuthor("opt").id));
      assert.equal(byAuthor("choices").activeDescendant, byAuthor("opt").id);
      assert.equal(byAuthor("status").live, "Polite");
      assert.equal(byAuthor("status").busy, true);
      assert.equal(byAuthor("status").relevant, "removals");
      assert.ok(!tree.nodes.some(n => n.authorId === "hidden"));
      assert.ok(!JSON.stringify(tree).includes("private123"));
      const scroll = await page.locator("#scroller").evaluate(el => [el.scrollTop, el.scrollHeight - el.clientHeight]);
      assert.deepEqual([byAuthor("scroller").scroll.y, byAuthor("scroller").scroll.maxY], scroll);
      const more = await page.locator("#offscreen").boundingBox();
      assert.ok(Math.abs(byAuthor("offscreen").bounds.y - more.y) <= 1, "scrolled offscreen content");
      const actual = tree.nodes.find(n => n.authorId === "save").bounds;
      const rect = await page.locator("#save").boundingBox();
      for (const key of Object.keys(rect)) assert.ok(Math.abs(actual[key] - rect[key]) <= 1, key);
    }
    await compareRoleContexts(page, cdp, driver);
    await compareDialogs(page, cdp, driver);
    await compareComposedNames(page, cdp, driver);
    const makeFrames = `
      const outer = document.createElement("iframe");
      outer.id = "outer";
      outer.style.cssText = "position:absolute;left:170px;top:180px;width:220px;height:130px;border:3px solid;transform:translate(7px,9px)";
      document.body.appendChild(outer);
      const inner = outer.contentDocument.createElement("iframe");
      inner.id = "inner";
      inner.style.cssText = "position:absolute;left:12px;top:14px;width:160px;height:75px;border:2px solid";
      outer.contentDocument.body.appendChild(inner);
      const field = inner.contentDocument.createElement("textarea");
      field.id = "child-field";
      field.style.cssText = "position:absolute;box-sizing:border-box;padding:0;border:1px solid;left:8px;top:6px;width:110px;height:40px";
      field.value = "A😀 abc אבג";
      inner.contentDocument.body.appendChild(field);
      field.focus();
      field.setSelectionRange(1,3,"backward");
    `;
    await page.evaluate(makeFrames);
    await driver.eval(makeFrames);
    const embedded = await driver.accessibilityTree();
    const child = embedded.nodes.find(n => n.authorId === "child-field");
    assert.equal(embedded.focus, child.id);
    assert.equal(child.value, "A😀 abc אבג");
    const frame = page.frameLocator("#outer").frameLocator("#inner");
    const rect = await frame.locator("#child-field").boundingBox();
    for (const key of Object.keys(rect)) assert.ok(Math.abs(child.bounds[key] - rect[key]) <= 1,
      `nested frame ${key}: ${child.bounds[key]} versus ${rect[key]}`);
    const childRuns = child.children.map(id => embedded.nodes.find(n => n.id === id));
    assert.equal(childRuns.map(n => n.value).join(""), child.value);
    const offset = endpoint => {
      let utf16 = 0;
      for (const run of childRuns) {
        if (run.id === endpoint.run) {
          const bytes = run.characterLengths.slice(0, endpoint.index).reduce((n, l) => n + l, 0);
          return utf16 + Buffer.from(run.value).subarray(0, bytes).toString().length;
        }
        utf16 += run.value.length;
      }
      throw Error("selection endpoint outside its field");
    };
    assert.equal(offset(child.selection.anchor), 3);
    assert.equal(offset(child.selection.focus), 1);
    // Blink's editing movement treats the 301-byte extended grapheme as one
    // caret step. Our u8 schema may split the bytes but keeps those same stops.
    const caret = await frame.locator("#child-field").evaluate(el => {
      el.value = "x" + "\u0301".repeat(150);
      el.setSelectionRange(0, 0);
      return el.value.length;
    });
    await page.keyboard.press("ArrowRight");
    assert.equal(await frame.locator("#child-field").evaluate(el => el.selectionStart), caret);
    const observer = `
      const owner = document.getElementById("outer");
      const observed = new ResizeObserver(() => {
        const child = owner.contentDocument.getElementById("inner").contentDocument;
        child.querySelector("textarea").setAttribute("aria-label", "Resized child " + owner.clientWidth);
      });
      observed.observe(owner);
      owner.style.width = "202px";
    `;
    await driver.eval(observer);
    await page.evaluate(observer);
    await frame.locator("textarea[aria-label='Resized child 202']").waitFor();
    const observedTree = await driver.accessibilityTree();
    const frameTree = (await cdp.send("Page.getFrameTree")).frameTree.childFrames[0].childFrames[0];
    const chromeChild = (await cdp.send("Accessibility.getFullAXTree", { frameId: frameTree.frame.id })).nodes
      .find(n => n.role.value === "textbox");
    assert.equal(observedTree.nodes.find(n => n.authorId === "child-field").name, chromeChild.name.value);
    await driver.eval('document.getElementById("outer").remove()');
    assert.ok(!(await driver.accessibilityTree()).nodes.some(n => n.authorId === "child-field"));
    await compareEditingEdges(page, cdp, driver);
  } finally {
    await driver?.close();
    await browser?.close();
    await fs.rm(work, { force: true, recursive: true });
  }
}

// Slot reassignment and a stylesheet mutation change the composed name even
// when the shadow button and its own attributes stay the same.
async function compareComposedNames(page, cdp, driver) {
  const mount = `
    const host = document.createElement("div");
    host.innerHTML = '<span slot="primary">Blue</span><span slot="alternate">Green</span>';
    document.body.appendChild(host);
    const root = host.attachShadow({ mode: "open" });
    root.innerHTML = '<style>button::after { content: " team" }</style>' +
      '<button id="team"><slot name="primary"></slot></button>' +
      '<button id="shadow-label" aria-labelledby="firstname">In shadow</button>';
    window.teamHost = host;
  `;
  await page.evaluate(mount);
  await driver.eval(mount);
  const rename = `
    teamHost.shadowRoot.querySelector("slot").name = "alternate";
    teamHost.shadowRoot.querySelector("style").textContent = 'button::after { content: " group" }';
  `;
  for (const [mutation, name, shadowName] of [
    ["", "Blue team", "In shadow team"],
    [rename, "Green group", "In shadow group"],
  ]) {
    if (mutation) {
      await page.evaluate(mutation);
      await driver.eval(mutation);
    }
    const { nodes } = await cdp.send("Accessibility.getFullAXTree");
    const actual = await driver.accessibilityTree();
    for (const [id, expected] of [["team", name], ["shadow-label", shadowName]]) {
      assert.ok(nodes.some(n => !n.ignored && n.role.value === "button" && n.name.value === expected), expected);
      assert.equal(actual.nodes.find(n => n.authorId === id)?.name, expected, id);
    }
  }
}

async function compareDialogs(page, cdp, driver) {
  const setup = `
    document.title = 'Dialog comparisons';
    const mount = document.createElement("section");
    mount.id = "dialogs";
    mount.innerHTML = '<button id="background">Background probe</button>' +
      '<div role="dialog" aria-modal="true" aria-label="ARIA probe"><button id="ariaButton">ARIA button</button></div>' +
      '<dialog id="firstDialog" aria-label="First probe"><button>First button</button></dialog>' +
      '<dialog id="lastDialog" aria-label="Last probe"><button>Last button</button></dialog>';
    document.body.appendChild(mount);
  `;
  const names = ["Background probe", "ARIA probe", "ARIA button", "First probe", "First button", "Last probe", "Last button"];
  for (const change of [setup, 'document.querySelector("#ariaButton").focus()',
    'document.querySelector("#lastDialog").showModal()', 'document.querySelector("#firstDialog").showModal()',
    'document.querySelector("#firstDialog").close()', 'document.querySelector("#lastDialog").removeAttribute("open")',
    'document.querySelector("#lastDialog").remove()', 'document.querySelector("#firstDialog").show()', 'document.querySelector("#firstDialog").close()',
    'document.querySelector("#firstDialog").showModal()', 'document.querySelector("#firstDialog").remove()']) {
    await page.evaluate(change);
    await driver.eval(change);
    const { nodes } = await cdp.send("Accessibility.getFullAXTree");
    const tree = await driver.accessibilityTree();
    const title = nodes.find(n => n.role.value === "RootWebArea").name.value;
    assert.equal(tree.nodes.find(n => n.role === "Window").name, title);
    for (const name of names) {
      const expected = nodes.find(n => !n.ignored && n.name.value === name && ["button", "dialog"].includes(n.role.value));
      const actual = tree.nodes.find(n => n.name === name && ["Button", "Dialog"].includes(n.role));
      assert.equal(!!actual, !!expected, change + " / " + name);
      if (actual) {
        assert.equal(actual.modal, !!expected.properties.find(p => p.name === "modal")?.value.value, name);
        assert.equal(tree.focus === actual.id, !!expected.properties.find(p => p.name === "focused")?.value.value, name);
      }
    }
  }
}

async function compareRoleContexts(page, cdp, driver) {
  const markup = `<section id="role-fixture"><ul role="presentation" id="present-list"><li id="present-item">one</li>
    <li id="explicit-item" role="listitem">two</li><li><ul><li id="nested-item">three</li></ul></li></ul>
    <table role="none" id="present-table"><caption id="part-caption">Scores</caption>
    <thead id="part-head"><tr id="part-row"><th id="part-header">Time</th></tr></thead>
    <tbody id="part-body"><tr role="row" id="explicit-row"><td id="part-cell">10</td>
    <td role="cell" id="explicit-cell">20</td></tr></tbody></table>
    <div role="list" id="context-list" aria-owns="owned-item"></div><div role="listitem" id="owned-item">item</div>
    <div role="option" id="orphan-option">option</div><div role="treeitem" id="orphan-tree">tree</div>
    <div role="group"><div role="treeitem" id="group-tree">member</div></div></section>`;
  const roles = new Map(Object.entries({ generic: "GenericContainer", listitem: "ListItem", caption: "Caption",
    row: "Row", cell: "Cell", rowgroup: "RowGroup", columnheader: "ColumnHeader", treeitem: "TreeItem" }));
  for (const change of [`document.body.insertAdjacentHTML('beforeend', ${JSON.stringify(markup)});
    const box = document.getElementById("role-fixture");
    for (const tag of ["tr", "td", "tbody"]) {
      const part = document.createElement(tag); part.id = "orphan-" + tag; part.textContent = tag;
      box.appendChild(part);
    }`,
    `document.getElementById('present-list').removeAttribute('role');
     document.getElementById('present-table').removeAttribute('role');
     document.getElementById('context-list').removeAttribute('aria-owns');
     const orphan = document.getElementById('owned-item'); orphan.replaceWith(orphan.cloneNode(true))`]) {
    await page.evaluate(change);
    await driver.eval(change);
    await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(resolve))));
    const tree = await driver.accessibilityTree();
    const { root } = await cdp.send("DOM.getDocument");
    for (const id of ["orphan-tr","orphan-td","orphan-tbody","present-item","explicit-item","nested-item","part-caption","part-head","part-row",
      "part-header","part-body","explicit-row","part-cell","explicit-cell","owned-item","orphan-option","orphan-tree","group-tree"]) {
      const { nodeId } = await cdp.send("DOM.querySelector", { nodeId: root.nodeId, selector: "#" + id });
      const { node } = await cdp.send("DOM.describeNode", { nodeId });
      const { nodes } = await cdp.send("Accessibility.getPartialAXTree", { backendNodeId: node.backendNodeId });
      const expected = nodes.find(n => n.backendDOMNodeId === node.backendNodeId);
      const actual = tree.nodes.find(n => n.authorId === id);
      assert.ok(expected && (expected.ignored || roles.has(expected.role.value)), id + " " + expected?.role.value);
      assert.equal(actual?.role, expected.ignored ? undefined : roles.get(expected.role.value), id + " after " + change);
    }
  }
  const cleanup = "document.getElementById('role-fixture').remove()";
  await page.evaluate(cleanup);
  await driver.eval(cleanup);
}

async function compareEditingEdges(page, cdp, driver) {
  async function change(script) {
    await page.evaluate(script);
    await driver.eval(script);
  }
  await change(`window.edgeField = document.body.appendChild(document.createElement("textarea"));
    edgeField.id = "edge-field"; edgeField.setAttribute("aria-label", "Edge field");
    edgeField.style.cssText = "position:fixed;top:0;left:0;width:250px;height:90px;font:16px monospace";
    edgeField.focus(); edgeField.value = "a"; edgeField.setSelectionRange(1,1)`);
  async function compare() {
    const native = await driver.accessibilityTree();
    const field = native.nodes.find(n => n.authorId === "edge-field");
    const chrome = (await cdp.send("Accessibility.getFullAXTree")).nodes.find(n => n.name?.value === "Edge field");
    assert.equal(field.value, chrome.value?.value ?? "");
    const runs = field.children.map(id => native.nodes.find(n => n.id === id));
    const position = endpoint => {
      let offset = 0;
      for (const run of runs) {
        if (run.id === endpoint.run) {
          const bytes = run.characterLengths.slice(0, endpoint.index).reduce((a,b) => a+b, 0);
          return offset + Buffer.from(run.value).subarray(0, bytes).toString().length;
        }
        offset += run.value.length;
      }
      assert.fail("endpoint outside the current runs");
    };
    const [start, end, direction] = await page.evaluate(() => [edgeField.selectionStart, edgeField.selectionEnd, edgeField.selectionDirection]);
    assert.deepEqual([position(field.selection.anchor), position(field.selection.focus)],
      direction === "backward" ? [end, start] : [start, end]);
    return runs;
  }
  async function compose(text) {
    await cdp.send("Input.imeSetComposition", { text, selectionStart: text.length, selectionEnd: text.length });
    const bytes = Buffer.byteLength(text);
    await driver.request("input.ime", { kind:"preedit", text, cursor:[bytes, bytes] });
  }
  await driver.nextPresented();
  await compare();
  await compose("に");
  await compare();
  await cdp.send("Input.insertText", { text:"日本" });
  await driver.request("input.ime", { kind:"commit", text:"日本" });
  await compare();
  await compose("仮");
  await compare();
  await cdp.send("Input.imeSetComposition", { text:"", selectionStart:0, selectionEnd:0 });
  await driver.request("input.ime", { kind:"end", text:"" });
  await compare();
  await change(`edgeField.value = "one " + "x" + "\u0301".repeat(150) + " three four five six seven";
    edgeField.setSelectionRange(edgeField.value.length, edgeField.value.length)`);
  const wide = await compare();
  for (let i = 0; i < 6; i++) {
    const mac = process.platform === "darwin";
    await page.keyboard.press((mac ? "Alt" : "Control") + "+Shift+ArrowLeft");
    await driver.press("ArrowLeft", { ctrl:!mac, alt:mac, shift:true });
    await compare();
  }
  await change('edgeField.style.width="72px"');
  const narrow = await compare();
  assert.ok(narrow.length > wide.length, "narrowing the field splits lines and preserves UTF-16 endpoints");
}

test("accessibility dumps report an inspector pause and observe the resumed checkpoint", {
  skip: process.env.OXREACT_GPU_TESTS !== "1", timeout: 60_000,
}, async () => {
  const work = await fs.mkdtemp(path.join(os.tmpdir(), "oxreact-a11y-pause-"));
  let driver, browser, client;
  try {
    const markup = '<button id="pause-target">Before</button><script type="module" src="./start.js"></script>';
    await fs.writeFile(path.join(work, "index.html"), markup);
    await fs.writeFile(path.join(work, "start.js"), 'globalThis.started = true;');
    const pack = path.join(work, "inspect.oxpak");
    execFileSync(process.env.OXREACT_BIN ?? bin("oxreact"), ["pack", work, "--html", path.join(work,"index.html"), "--out", pack], {timeout:15_000});
    driver = await OxreactDriver.launch({ binaryPath:process.env.OXREACT_RUNTIME_BIN ?? bin("oxreact-runtime"),
      args:[pack, "--inspect-brk=0"], gpuAdapter:process.env.OXREACT_GPU_ADAPTER, width:320, height:200 });
    const endpoint = driver.stderrText().match(/Inspector listening on (http:\/\/\S+)/)?.[1];
    assert.ok(endpoint, driver.stderrText());
    const targets = await (await fetch(endpoint+"/json/list",{signal:AbortSignal.timeout(5000)})).json();
    client = await Client.open(targets.find(t => t.type === "page").webSocketDebuggerUrl);
    await client.call("Runtime.enable");
    await client.call("Debugger.enable");
    await client.call("Runtime.runIfWaitingForDebugger");
    await client.event("Debugger.paused");
    await client.call("Debugger.resume");
    const initial = await driver.accessibilityTree();
    assert.equal(initial.nodes.find(n => n.authorId === "pause-target").name, "Before");

    const edit = `document.querySelector("button").textContent = "During"; debugger;
      document.querySelector("button").textContent = "Resumed"; 0`;
    const evaluation = client.eval(edit);
    await client.event("Debugger.paused");
    await assert.rejects(driver.accessibilityTree(), /debugger paused this document/);
    await client.call("Debugger.resume");
    await evaluation;
    const actual = (await driver.accessibilityTree()).nodes.find(n => n.authorId === "pause-target");

    browser = await chromium.launch({executablePath:findChromiumPath(), ...chromiumRenderOptions()});
    const page = await browser.newPage();
    await page.setContent('<button>Before</button>');
    const cdp = await page.context().newCDPSession(page);
    await cdp.send("Debugger.enable");
    const stopped = new Promise(resolve => cdp.once("Debugger.paused", resolve));
    const editing = cdp.send("Runtime.evaluate", {expression:edit});
    await stopped;
    await cdp.send("Debugger.resume");
    await editing;
    const expected = (await cdp.send("Accessibility.getFullAXTree")).nodes.find(n => n.role.value === "button");
    assert.equal(actual.name, expected.name.value);
    assert.equal(actual.name, "Resumed");
  } finally {
    client?.socket.close();
    await driver?.close();
    await browser?.close();
    await fs.rm(work, { recursive:true, force:true });
  }
});
