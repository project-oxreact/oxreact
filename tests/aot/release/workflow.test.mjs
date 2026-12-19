// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import test from "node:test";

import { workflowRun } from "../../../scripts/aot/release-evidence.mjs";
import { saveMatrixImages } from "../../../scripts/aot/matrix-images.mjs";
import { repoRoot, tempDir } from "./helpers.mjs";

const workflowPath = path.join(repoRoot, ".github/workflows/aot.yml");
const workflow = fs.readFileSync(workflowPath, "utf8");

test("AOT workflow is manual-only and keeps production CI untouched", () => {
  assert.match(workflow, /^# SPDX-License-Identifier: MIT/m);
  assert.match(workflow, /^name: AOT release rehearsal/m);
  assert.match(workflow, /^on:\n  workflow_dispatch:/m);
  assert.doesNotMatch(workflow, /^\s{2}(push|pull_request):/m);
  assert.doesNotMatch(workflow, /^\s{2}schedule:/m);
  assert.match(workflow, /workflow_dispatch:/);
});

test("AOT workflow never publishes or references secrets", () => {
  assert.doesNotMatch(workflow, /secrets\.[A-Za-z0-9_]/);
  assert.doesNotMatch(workflow, /NPM_TOKEN|CARGO_REGISTRY_TOKEN|GH_TOKEN|id-token:\s*write/);
  assert.doesNotMatch(workflow, /npm\s+publish|cargo\s+publish|gh\s+release|git\s+push|actions\/create-release|softprops\/action-gh-release/);
  assert.match(workflow, /^permissions:\n  contents: read/m);
  assert.match(workflow, /persist-credentials: false/);
  assert.doesNotMatch(workflow, /contents:\s*write/);
});

test("AOT workflow builds paired V8 and compact dist binaries on the desktop matrix", () => {
  assert.match(workflow, /id: linux-x64/);
  assert.match(workflow, /id: darwin-arm64/);
  assert.match(workflow, /id: win32-x64/);
  assert.match(workflow, /cargo build --locked --profile dist -p oxreact-host --bin oxreact-runtime/);
  assert.match(workflow, /cargo build --locked --profile dist -p oxreact-compact --bin oxreact-compact/);
  assert.match(workflow, /release-fixtures\.mjs/);
  assert.match(workflow, /release-evidence\.mjs/);
  assert.match(workflow, /--test-name-pattern "macOS collector"/);
  assert.match(workflow, /--test-name-pattern "Windows supervisor"/);
  assert.match(workflow, /release-smoke\.mjs/);
  assert.match(workflow, /release-rollback\.mjs/);
  assert.match(workflow, /release-gate\.mjs/);
  assert.match(workflow, /--platforms linux-x64,darwin-arm64,win32-x64/);
  assert.match(workflow, /--mode "\$GATE_MODE"/);
  assert.match(workflow, /actions\/upload-artifact@/);
  assert.match(workflow, /actions\/download-artifact@/);
});

test("AOT workflow collects full cross-platform V8 exclusion audit evidence", () => {
  assert.match(workflow, /release-audit\.mjs build-map/);
  assert.match(workflow, /-out "target\/aot-release\/\$\{\{ matrix\.id \}\}\/audit\/compact\.map"/);
  assert.match(workflow, /release-audit\.mjs collect/);
  assert.match(workflow, /--binary target\/dist\/oxreact-compact/);
  assert.match(workflow, /--map target\/aot-release\/\$\{\{ matrix\.id \}\}\/audit\/compact\.map/);
  assert.match(workflow, /--out target\/aot-release\/\$\{\{ matrix\.id \}\}\/audit\.json/);
  assert.match(workflow, /--pack target\/aot-release\/\$\{\{ matrix\.id \}\}\/fixtures\/v1\.oxpak/);
  assert.match(workflow, /--platform \$\{\{ matrix\.id \}\}/);
  assert.match(workflow, /strace/);
  assert.match(workflow, /binutils/);
  assert.match(workflow, /--audit-timeout 300/);
});

test("release evidence is isolated from restored build artifacts", () => {
  const restore = workflow.indexOf("Swatinem/rust-cache@");
  const clean = workflow.indexOf("rmSync('target/aot-release',{recursive:true,force:true})");
  const produce = workflow.indexOf("release-audit.mjs build-map");
  assert.ok(restore >= 0 && restore < clean && clean < produce);
  assert.match(workflow, /desktop-install\.mjs/);
  assert.match(workflow, /install-nsis\.ps1/);
});

test("full compatibility collects the paired traces and matrix in the gated platform directory", () => {
  assert.match(workflow, /full_compatibility:\s+description:[^\n]+\s+type: boolean\s+default: false/);
  assert.match(workflow, /inputs\.full_compatibility && steps\.build_cli\.outcome/);
  assert.match(workflow, /playwright-core\/cli\.js install chromium/);
  assert.match(workflow, /tests\/react-dom\/prepare\.mjs --react all/);
  assert.match(workflow, /for mode in source bytecode/);
  assert.match(workflow, /--engines chromium,v8,compact/);
  assert.match(workflow, /--runtime-kind compact --variant C --preset m8/);
  assert.match(workflow, /--compare-committed-v8/);
  assert.match(workflow, /cp "\$dir\/report.json" "\$evidence\/matrix.json"/);
  assert.match(workflow, /--accessibility "\$evidence\/accessibility.json"/);
  assert.match(workflow, /exit "\$failed"/);
});

test("Windows and Unix checkouts retain byte-identical build provenance inputs", () => {
  const attributes = fs.readFileSync(path.join(repoRoot,".gitattributes"),"utf8").split(/\r?\n/);
  for (const name of ["Cargo.lock","package-lock.json","rust-toolchain.toml"]) {
    assert.ok(attributes.includes("/" + name + " text eol=lf"));
  }
});

test("headless adapter overrides stay downstream of the platform audit and are cleaned up", () => {
  const start = workflow.indexOf("./scripts/aot/windows-adapter.ps1");
  const end = workflow.indexOf("./scripts/aot/windows-adapter.ps1 -Cleanup");
  assert.ok(start > workflow.indexOf("release-audit.mjs collect"));
  assert.ok(start < workflow.indexOf("tests/aot/desktop-matrix.mjs"));
  assert.ok(end > workflow.indexOf("matrix.mjs run"));
  assert.match(workflow.slice(workflow.lastIndexOf("if:",end),end), /always\(\)/);
  assert.match(workflow, /FONTCONFIG_FILE=.*fonts-linux.conf/);
  assert.match(workflow, /for pattern in :family=sans-serif :family=system-ui ''/);
  assert.match(workflow, /fc-match .*"\$pattern".*Liberation Sans 1/);
  const adapter = fs.readFileSync(path.join(repoRoot,"scripts/aot/windows-adapter.ps1"),"utf8");
  assert.match(adapter, /New-ItemProperty -Path \$registry -Name \$icd -PropertyType DWord -Value 0 \|/);
  assert.match(adapter, /Remove-ItemProperty -Path \$registry -Name \$env:OXREACT_REGISTERED_ICD/);
});

test("matrix timeout leaves time to save partial evidence before the job wrapper exits", () => {
  const outerSeconds = workflow.match(/with-timeout\.mjs (\d+) node scripts\/aot\/matrix\.mjs run/);
  const innerMs = workflow.match(/--run-timeout-ms (\d+)/);
  assert.ok(outerSeconds && innerMs);
  assert.ok(Number(outerSeconds[1]) * 1000 - Number(innerMs[1]) >= 60_000);
  assert.match(workflow, /for images in screenshots diffs/);
});

test("failed matrix runs retain only failing app comparison PNGs within a byte budget", (t) => {
  const matrix = workflow.slice(workflow.indexOf("Run the complete compact"), workflow.indexOf("Remove temporary Windows"));
  const branch = matrix.match(/if \[ "\$failed" -ne 0 \]; then([\s\S]*?)fi\s+exit "\$failed"/);
  assert.ok(branch);
  assert.match(branch[1], /with-timeout\.mjs 60 node scripts\/aot\/matrix-images\.mjs "\$dir" "\$evidence\/matrix-images"/);
  const dir = tempDir(t);
  const output = path.join(dir, "evidence");
  const subdirs = ["build/expected-headless", "actual/headless", "diff/headless"];
  for (const app of ["lib-markdown", "report-only"]) {
    const base = path.join(dir, "apps", app);
    for (const subdir of subdirs) {
      fs.mkdirSync(path.join(base, subdir), { recursive: true });
      for (const name of ["failed.png", "passed.png", "unused.png", "failed.exe"]) {
        fs.writeFileSync(path.join(base, subdir, name), "png");
      }
      fs.writeFileSync(path.join(base, subdir, "large.png"), "larger");
      fs.writeFileSync(path.join(base, subdir, "../outside.png"), "png");
    }
    fs.writeFileSync(path.join(base, "result.json"), JSON.stringify({
      pass: app === "report-only",
      screenshots: ["../outside", "passed", "large", "failed"].map(name => ({ name, pass: name === "passed" })),
    }));
  }
  // The first trio is too large. The second fits as a complete comparison.
  assert.equal(saveMatrixImages(dir, output, 9), 9);
  const files = fs.readdirSync(output, { recursive: true, withFileTypes: true }).filter(entry => entry.isFile());
  assert.deepEqual(files.map(entry => path.relative(output, path.join(entry.parentPath, entry.name))).sort(),
    subdirs.map(subdir => path.join("lib-markdown", subdir, "failed.png")).sort());
});

test("the full Windows rehearsal also replays both compact modes under DX12", () => {
  const replay = workflow.slice(workflow.indexOf("Replay effects-heavy"), workflow.indexOf("Upload platform release"));
  assert.match(replay, /runner.os == 'Windows'/);
  assert.match(replay, /OXREACT_GPU_BACKEND: dx12/);
  assert.match(replay, /OXREACT_GPU_ADAPTER: software/);
  assert.match(replay, /foreach .*'B', 'C'/);
  assert.match(replay, /desktop\/tests\/headless.mjs/);
});

test("build provenance records a workflow run across all platform jobs", () => {
  assert.equal(workflowRun({}), undefined);
  const env = { GITHUB_RUN_ID: "50489802904", GITHUB_RUN_NUMBER: "12", GITHUB_WORKFLOW: "Rehearsal" };
  const expected = { id: "50489802904", number: "12", workflow: "Rehearsal" };
  assert.deepEqual(workflowRun(env), expected);
  assert.deepEqual(workflowRun({ ...env, GITHUB_RUN_ATTEMPT: "2" }), expected);
  for (const field of Object.keys(env)) {
    assert.throws(() => workflowRun({ ...env, [field]: "" }), /workflow run identity/);
  }
});

test("failed browser comparisons retain the font diagnostics", () => {
  assert.match(workflow, /steps.browser_traces.outcome == 'failure'/);
  assert.match(workflow, /tests\/aot\/platform\/font-probe.mjs/);
  assert.match(workflow, /-name font-probe.json/);
});

test("the release artifact retains both the gate report and the distribution measurements", () => {
  assert.match(workflow, /node scripts\/aot\/desktop-size.mjs --evidence-dir target\/aot-release/);
  const upload = workflow.slice(workflow.indexOf("Upload release gate report"));
  for (const name of ["gate.json", "desktop-size.json"]) {
    assert.ok(upload.includes("target/aot-release/" + name));
  }
});

test("full platform checks exercise native glyphs and inline geometry before adapter cleanup", () => {
  const checks = workflow.slice(
    workflow.indexOf("Verify platform font metrics"),
    workflow.indexOf("Remove temporary Windows software adapter"),
  );
  assert.match(checks, /inputs\.full_compatibility/);
  assert.match(checks, /OXREACT_GPU_TESTS: "1"/);
  assert.match(checks, /-p oxreact-text --lib -- directwrite_ windows_metrics_preserve/);
  assert.match(checks, /--test static_layout matches_chromium_windows_inline_metrics/);
  assert.match(checks, /-p oxreact-text --lib raster::macos/);
  assert.match(checks, /-p oxreact-gpu --lib canvas_text_uses_the_foreground_to_correct_glyph_coverage/);
});
