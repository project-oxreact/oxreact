// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { existsSync } from "node:fs";
import fs from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { buildDir as excalidrawBuild } from "../../excalidraw/src/build.mjs";
import { ChromiumDriver } from "./chromium-driver.mjs";
import { OxreactDriver } from "./oxreact-driver.mjs";
import { waitForExpr, waitForFonts } from "./scripts/library-helpers.mjs";

const root = fileURLToPath(new URL("../../../", import.meta.url));
const bin = name => path.join(root, "target/debug", name + (process.platform === "win32" ? ".exe" : ""));
const testId = id => `[data-testid="${id}"]`;

// Compare the accessible role and name plus the properties under test. Keep the
// raw trees on failure so a missing role can be distinguished from a bad name.
function nativeNodes({ nodes, focus }) {
  const aliases = { Label: "StaticText", TextInput: "textbox", RadioButton: "radio",
    CheckBox: "checkbox" };
  const byId = new Map(nodes.map(n => [n.id, n]));
  const owners = new Map(nodes.flatMap(n => n.children.map(id => [id, n.id])));
  return nodes.map(n => {
    let frame = "";
    for (let id = owners.get(n.id); id; id = owners.get(id)) {
      if (byId.get(id).role === "Iframe") { frame = byId.get(id).name; break; }
    }
    return { role: aliases[n.role] ?? n.role.toLowerCase(), name: (n.role === "Label" ? n.value : n.name) ?? "",
      checked: n.checked?.toLowerCase(), value: n.value ?? "", description: n.description ?? "",
      invalid: n.invalid?.toLowerCase() ?? "false", focused: n.id === focus, frame };
  });
}

function chromiumNodes({ frames }) {
  return frames.flatMap(frame => {
    const owner = frames.find(f => f.id === frame.parent)?.nodes.find(n => n.backendDOMNodeId === frame.owner);
    return frame.nodes.filter(n => !n.ignored).map(n => {
      const props = Object.fromEntries(n.properties.map(p => [p.name, p.value.value]));
      return { role: n.role.value, name: n.name?.value ?? "", checked: props.checked ?? props.pressed,
        value: n.value?.value ?? "", description: n.description?.value ?? "", invalid: props.invalid ?? "false",
        focused: props.focused ?? false, frame: owner?.name?.value ?? "" };
    });
  });
}

async function runApp(app, scenario) {
  const work = await fs.mkdtemp(path.join(os.tmpdir(), "oxreact-accessibility-"));
  let native, chromium;
  try {
    const appDir = path.join(root, "apps", app);
    let dist = process.env.OXREACT_A11Y_EXCALIDRAW_DIST ?? excalidrawBuild;
    if (app !== "excalidraw") {
      dist = path.join(work, "dist");
      execFileSync(process.execPath, [path.join(root, "node_modules/vite/bin/vite.js"), "build", "--outDir", dist],
        { cwd: appDir, timeout: 60_000, stdio: "pipe" });
    }
    const pack = path.join(work, "app.oxpak");
    execFileSync(process.env.OXREACT_BIN ?? bin("oxreact"),
      ["pack", path.resolve(dist), "--html", path.resolve(dist, "index.html"), "--out", pack], { timeout: 60_000 });
    const viewport = { width: 1280, height: 800, dpr: 1 };
    native = await OxreactDriver.launch({ binaryPath: process.env.OXREACT_RUNTIME_BIN ?? bin("oxreact-runtime"),
      args: [pack], gpuAdapter: process.env.OXREACT_GPU_ADAPTER, ...viewport });
    chromium = await ChromiumDriver.launch({ distDir: dist, ...viewport });
    const both = async action => { for (const driver of [native, chromium]) await action(driver); };
    async function check(label, checks) {
      // The drawing canvas schedules rAF continuously. Wait for committed
      // frames and the loaded fonts without requiring an idle document.
      await waitForExpr(native, '!document.fonts || document.fonts.status === "loaded"');
      await native.nextPresented();
      await native.nextPresented();
      await waitForFonts(chromium);
      const actual = await native.accessibilityTree();
      const reference = await chromium.accessibilityTree();
      try {
        for (const [engine, nodes] of [["Chromium", chromiumNodes(reference)], ["Oxreact", nativeNodes(actual)]]) {
          for (const [role, name, properties = {}, count = 1] of checks) {
            const matches = nodes.filter(n => n.role === role && n.name === name);
            assert.equal(matches.length, count, `${engine} ${label}: ${role} "${name}" count`);
            for (const [key, value] of Object.entries(properties)) {
              assert.deepEqual(matches.map(n => n[key]), Array(count).fill(value), `${engine} ${label}: ${role} "${name}" ${key}`);
            }
          }
        }
      } catch (error) {
        const dir = path.join(root, "target/a11y-results", app);
        await fs.mkdir(dir, { recursive: true });
        for (const [engine, tree] of [["oxreact", actual], ["chromium", reference]]) {
          await fs.writeFile(path.join(dir, engine + ".json"), JSON.stringify(tree, null, 2));
        }
        await fs.writeFile(path.join(dir, "difference.txt"), error.message + "\n");
        throw new Error(`${error.message} (trees in ${dir})`, { cause: error });
      }
    }
    await scenario(both, check);
  } finally {
    await Promise.all([native?.close(), chromium?.close()]);
    await fs.rm(work, { force: true, recursive: true });
  }
}

const scenarios = {
  async counter(both, check) {
    await both(d => d.waitForSelector(testId("inc")));
    await check("initial", [["heading", "Counter"], ["button", "+1"], ["group", "Step size"]]);
    await both(d => d.click(testId("step-5")));
    await both(d => d.click(testId("inc")));
    await check("increment by five", [["button", "+5", { focused: true }], ["button", "5", { checked: "true" }],
      ["StaticText", "+5 → 5"]]);
  },
  async todomvc(both, check) {
    await both(d => d.click(testId("new-todo")));
    await both(d => d.type("Buy milk"));
    await both(d => d.press("Enter"));
    await check("added", [["checkbox", "", { checked: "false" }], ["StaticText", "Buy milk"]]);
    await both(d => d.dblclick(testId("todo-label")));
    await check("editing", [["textbox", "", { value: "Buy milk", focused: true }]]);
    await both(d => d.press("a", { primary: true }));
    await both(d => d.type("Buy tea"));
    await both(d => d.press("Enter"));
    await both(d => d.click(testId("todo-toggle")));
    await check("completed", [["checkbox", "", { checked: "true" }], ["StaticText", "Buy tea"]]);
    await both(d => d.click(testId("filter-active")));
    await check("filtered", [["link", "Active"], ["StaticText", "Buy tea", {}, 0]]);
  },
  async shadcn(both, check) {
    await both(d => d.click(testId("open-dialog")));
    await both(d => d.waitForSelector(testId("dialog-content")));
    await check("open", [["dialog", "Confirm deployment", { description: "Publish the current workspace configuration to production." }],
      ["button", "Cancel", { focused: true }], ["button", "Confirm"]]);
    await both(d => d.press("Escape"));
    await check("closed", [["button", "Deploy", { focused: true }], ["dialog", "Confirm deployment", {}, 0]]);
  },
  async "lib-formik"(both, check) {
    await both(d => d.click(testId("input-name")));
    await check("empty", [["textbox", "Name", { value: "", focused: true, invalid: "false" }]]);
    await both(d => d.type("A"));
    await both(d => d.press("Tab"));
    await both(d => waitForExpr(d, 'document.querySelector(\'[data-testid="input-name"]\').getAttribute("aria-invalid") === "true"'));
    await check("invalid", [["textbox", "Name Name needs at least 2 letters", { value: "A", invalid: "true" }]]);
    await both(d => d.click(testId("input-name")));
    await both(d => d.press("End"));
    await both(d => d.type("da"));
    await check("valid", [["textbox", "Name", { value: "Ada", invalid: "false" }]]);
  },
  async "frame-preview"(both, check) {
    const child = 'document.querySelector("iframe").contentDocument';
    const frame = "Document preview";
    await both(d => waitForExpr(d, child + '.getElementById("draft") !== null'));
    await both(d => d.eval(child + '.getElementById("draft").focus()'));
    await check("portal", [["button", "Select draft", { frame, focused: true }]]);
    await both(d => d.click("#update"));
    await both(d => waitForExpr(d, child + '.getElementById("annotation") !== null'));
    await both(d => d.eval(child + '.getElementById("annotation").focus()'));
    await check("srcdoc", [["textbox", "Annotation", { frame, focused: true }], ["button", "Select draft", {}, 0]]);
    await both(d => d.click("#file"));
    await both(d => waitForExpr(d, 'document.getElementById("status").textContent === "File opened"'));
    await check("navigated", [["StaticText", "Packaged proof", { frame }], ["textbox", "Annotation", {}, 0]]);
  },
  async excalidraw(both, check) {
    await both(d => d.waitForSelector(testId("main-menu-trigger")));
    await check("toolbar", [["region", "Shapes"], ["button", "Zoom in"], ["radio", "Text", { checked: "false" }]]);
    await both(d => d.click(testId("main-menu-trigger")));
    await check("menu", [["button", "Export image..."], ["button", "Command palette"]]);
    await both(d => d.press("Escape"));
    await both(d => d.eval('document.querySelector(\'[data-testid="toolbar-text"]\').click()'));
    await check("text tool", [["radio", "Text", { checked: "true" }], ["button", "Command palette", {}, 0]]);
  },
};

for (const [app, scenario] of Object.entries(scenarios)) {
  test(`${app} accessibility follows the app across interactions`, {
    skip: process.env.OXREACT_GPU_TESTS !== "1" || (app === "excalidraw" &&
      !process.env.OXREACT_A11Y_EXCALIDRAW_DIST && !existsSync(path.join(excalidrawBuild, "index.html"))),
    timeout: 120_000,
  }, () => runApp(app, scenario));
}
