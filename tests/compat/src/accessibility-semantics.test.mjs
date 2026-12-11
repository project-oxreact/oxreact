// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath, pathToFileURL } from "node:url";
import { chromium } from "playwright-core";
import { findChromiumPath, chromiumRenderOptions } from "../../../scripts/chromium-path.mjs";
import { OxreactDriver } from "./oxreact-driver.mjs";

const root = fileURLToPath(new URL("../../../", import.meta.url));
const bin = name => path.join(root, "target/debug", name + (process.platform === "win32" ? ".exe" : ""));

test("accessibility semantics match pinned Chromium", {
  skip: process.env.OXREACT_GPU_TESTS !== "1", timeout: 90_000,
}, async t => {
  const work = await fs.mkdtemp(path.join(os.tmpdir(), "oxreact-ax-semantics-"));
  t.after(() => fs.rm(work, { recursive: true, force: true }));
  await fs.writeFile(path.join(work, "index.html"), "<!doctype html><body></body>");
  const pack = path.join(work, "fixture.oxpak");
  execFileSync(process.env.OXREACT_BIN ?? bin("oxreact"), ["pack", work, "--html", path.join(work, "index.html"), "--out", pack], { timeout: 15000 });
  const driver = await OxreactDriver.launch({ binaryPath: process.env.OXREACT_RUNTIME_BIN ?? bin("oxreact-runtime"),
    args: [pack], gpuAdapter: process.env.OXREACT_GPU_ADAPTER });
  t.after(() => driver.close());
  const options = chromiumRenderOptions();
  const browser = await chromium.launch({ executablePath: findChromiumPath(), ...options,
    args: [...options.args, "--force-renderer-accessibility"] });
  t.after(() => browser.close());
  const context = await browser.newContext();
  const page = await context.newPage();
  await page.goto(pathToFileURL(path.join(work, "index.html")).href);
  const cdp = await page.context().newCDPSession(page);
  await cdp.send("Accessibility.enable");
  async function edit(script) {
    await page.evaluate(script);
    await driver.eval(script);
  }
  const markup = html => edit("document.body.innerHTML = " + JSON.stringify(html));
  async function compare(id) {
    const { root } = await cdp.send("DOM.getDocument");
    const { nodeId } = await cdp.send("DOM.querySelector", { nodeId: root.nodeId, selector: "#" + id });
    const { node } = await cdp.send("DOM.describeNode", { nodeId });
    const { nodes } = await cdp.send("Accessibility.getPartialAXTree", { backendNodeId: node.backendNodeId });
    const reference = nodes.find(n => n.backendDOMNodeId === node.backendNodeId);
    const tree = await driver.accessibilityTree();
    const actual = tree.nodes.find(n => n.authorId === id);
    assert.ok(reference && actual, id);
    return { reference, actual, tree, nodes };
  }

  await t.test("popover invokers, reading order and light-dismiss focus match Chromium", async () => {
    await markup(`<button id="invoker" popovertarget="panel">Extras</button>
      <button id="outside">Outside</button>
      <div id="section" role="group" aria-label="Options">
        <button id="adjacent" popovertarget="panel">Another invoker</button>
        <div id="panel" popover aria-label="Panel"><button id="inside" autofocus>Inside</button></div>
        <button id="after">After</button>
      </div>`);
    async function check(open) {
      for (const id of ["invoker", "adjacent"]) {
        const { actual, reference, tree } = await compare(id);
        const prop = name => reference.properties.find(p => p.name === name)?.value;
        const details = prop("details")?.relatedNodes.map(n => n.idref) ?? [];
        assert.equal(prop("expanded").value, open);
        assert.equal(actual.expanded, open);
        assert.ok(actual.actions.includes(open ? "Collapse" : "Expand"));
        assert.deepEqual(details, open && id === "invoker" ? ["panel"] : []);
        assert.deepEqual((actual.details ?? []).map(target => tree.nodes.find(n => n.id === target).authorId), details);
      }
      const { actual, reference, nodes, tree } = await compare("section");
      const children = reference.childIds.map(id => nodes.find(n => n.nodeId === id));
      assert.deepEqual(actual.children.map(id => tree.nodes.find(n => n.id === id).name),
        children.map(n => n.name.value));
      assert.equal(tree.nodes.some(n => n.authorId === "panel"), open);
      if (open) {
        const panel = children.find(n => n.name.value === "Panel");
        assert.equal(panel.role.value, "group");
        assert.equal(tree.nodes.find(n => n.authorId === "panel").role, "Group");
      }
    }
    async function clickAndCheck(selector, open, focused) {
      await page.click(selector);
      await driver.click(selector);
      await check(open);
      const { actual, reference, tree } = await compare(focused);
      assert.equal(await page.evaluate(() => document.activeElement.id), focused);
      assert.equal(await driver.eval("document.activeElement.id"), focused);
      assert.ok(reference.properties.find(p => p.name === "focused")?.value.value);
      assert.equal(tree.focus, actual.id);
    }
    await check(false);
    await clickAndCheck("#invoker", true, "inside");
    await clickAndCheck("#outside", false, "outside");

    // A plain hint and an explicit author relation override the implicit link.
    await edit('panel.setAttribute("popover", "hint"); panel.textContent = "Plain hint"; panel.showPopover()');
    for (const target of [null, "outside", "missing"]) {
      if (target) await edit(`invoker.setAttribute("aria-details", ${JSON.stringify(target)})`);
      const { actual, reference, tree } = await compare("invoker");
      const details = reference.properties.find(p => p.name === "details")?.value.relatedNodes ?? [];
      assert.deepEqual((actual.details ?? []).map(id => tree.nodes.find(n => n.id === id).authorId),
        details.map(n => n.idref));
    }
  });

  await t.test("native text fields leave owned targets under their original parent", async () => {
    for (const tag of ["input", "textarea"]) {
      await markup(`<${tag} aria-owns="target"></${tag}><div role="group" aria-label="Original"><button id="target">Two</button></div>`);
      const { reference, actual, tree, nodes } = await compare("target");
      const parent = nodes.find(n => n.nodeId === reference.parentId);
      assert.equal(tree.nodes.find(n => n.children.includes(actual.id)).name, parent.name.value);
    }
  });

  await t.test("heading fallback uses only HTML heading tag names", async () => {
    for (const [tag, level] of [["h7", ""], ["h0", ""], ["h01", ""], ["h5", ""], ["h3", "0"], ["h4", "10"], ["h0", "4"]]) {
      await markup(`<${tag} id="h" role="heading" aria-level="${level}">Heading</${tag}>`);
      const { actual, reference } = await compare("h");
      assert.equal(actual.level, reference.properties.find(p => p.name === "level").value.value, tag);
    }
  });

  await t.test("focusable descendants inherit aria-disabled until overridden", async () => {
    await markup('<div id="group" role="group" aria-disabled="true"><button id="save">Save</button><div aria-disabled="false"><button id="cancel">Cancel</button></div><div id="static" role="button">Static</div></div>');
    for (const id of ["save", "cancel", "static"]) {
      const { actual, reference } = await compare(id);
      assert.equal(!!actual.disabled, !!reference.properties.find(p => p.name === "disabled")?.value.value, id);
    }
    await edit('document.querySelector("#group").setAttribute("aria-disabled", "false")');
    const { actual } = await compare("save");
    assert.ok(!actual.disabled);
  });

  await t.test("native and ARIA range values match Chromium", async () => {
    const roles = { progressbar: "ProgressIndicator", meter: "Meter", slider: "Slider" };
    await markup('<progress id="p"></progress><meter id="m"></meter><div id="s" role="slider"></div><div id="am" role="meter"></div><div id="ap" role="progressbar"></div>');
    for (const script of ["", 'for (const e of [p,m]) e.setAttribute("value",".5"); s.setAttribute("aria-valuenow","10")',
      'p.setAttribute("value","bad"); m.setAttribute("min","3"); m.setAttribute("max","2"); s.setAttribute("aria-valuenow","120")',
      'p.setAttribute("max","0"); m.removeAttribute("value"); am.setAttribute("aria-valuemin","10"); ap.setAttribute("aria-valuenow","0")']) {
      if (script) await edit(script);
      for (const id of ["p", "m", "s", "am", "ap"]) {
        const { reference, actual } = await compare(id);
        const prop = name => reference.properties.find(p => p.name === name)?.value.value;
        assert.deepEqual([actual.role, actual.numericValue, actual.min, actual.max],
          [roles[reference.role.value], reference.value?.value ?? null, prop("valuemin"), prop("valuemax")], id);
      }
    }
  });

  await t.test("virtual list totals follow the declared set across mounted slices", async () => {
    await edit('document.title = "Virtual list comparison"');
    // CDP omits set sizes. Chromium's Blink tree formatter includes the
    // computed container size and the item's one-based position.
    const internals = await page.context().newPage();
    try {
      for (const [position, total] of [[5, 100], [20, 100], [20, 80]]) {
        await markup(`<ul id="items"><li id="item" aria-setsize="${total}" aria-posinset="${position}">Slice ${position} of ${total}</li></ul>`);
        const { tree } = await compare("items");
        await internals.goto("chrome://accessibility/");
        await internals.locator("#apiType").selectOption("blink");
        await internals.locator('button[id^="page_"][aria-label="Show accessibility tree for Virtual list comparison"]').click({ timeout: 3000 });
        const dump = await internals.locator("pre").filter({ hasText: "rootWebArea" }).innerText({ timeout: 3000 });
        const list = dump.split("\n").find(s => /\blist /.test(s) && /htmlTag='ul'/.test(s));
        const item = dump.split("\n").find(s => /\blistItem /.test(s));
        assert.ok(list && item);
        assert.equal(tree.nodes.find(n => n.authorId === "items").setSize, Number(/setSize=(\d+)/.exec(list)[1]));
        assert.equal(tree.nodes.find(n => n.authorId === "item").positionInSet + 1, Number(/posInSet=(\d+)/.exec(item)[1]));
      }
    } finally { await internals.close(); }
  });

  await t.test("relative links use the current document and first base in tree order", async () => {
    await page.route("https://ax.test/**", route => route.fulfill({ contentType: "text/html", body: "<body></body>" }));
    await page.goto("https://ax.test/index.html");
    await markup('<a id="link" href="item">Item</a>');
    for (const script of [
      'history.pushState(null, "", "/chapter/page")',
      'let b = document.createElement("base"); b.href="/course/"; document.head.append(b)',
      'document.head.insertAdjacentHTML("afterbegin", "<base href=/first/>")',
      'document.head.firstChild.setAttribute("href", "/changed/")',
      'document.head.firstChild.remove()',
      'document.head.querySelector("base").remove()',
    ]) {
      await edit('(() => {' + script + '})()');
      const { actual, reference } = await compare("link");
      const url = reference.properties.find(p => p.name === "url").value.value;
      assert.equal(new URL(actual.url).pathname, new URL(url).pathname, script);
    }
  });

  await t.test("names follow accepted ownership, order and edited remote text", async () => {
    await markup('<button id="owner" aria-owns="second first second owner">One</button><button id="former">Old<span id="first">Two</span><span id="second">Three</span></button><button id="later" aria-owns="first">Last</button>');
    for (const editText of [false, true]) {
      if (editText) await edit('document.querySelector("#first").firstChild.data = "Changed"');
      for (const id of ["owner", "former", "later"]) {
        const { reference, actual } = await compare(id);
        assert.equal(actual.name, reference.name.value, id);
      }
    }
  });

  await t.test("adjacent text nodes preserve UTF-16 across name contributions", async () => {
    for (const parts of [[0xd83d, 0xde00], [0xd83d], [0xd83d, "br", 0xde00]]) {
      await markup('<button id="emoji"></button>');
      await edit(`for (const part of ${JSON.stringify(parts)}) {
        document.querySelector("#emoji").appendChild(part === "br" ? document.createElement("br")
          : document.createTextNode(String.fromCharCode(part)));
      }`);
      const { actual, reference } = await compare("emoji");
      assert.equal(actual.name, reference.name.value.toWellFormed(), JSON.stringify(parts));
    }
  });
});
