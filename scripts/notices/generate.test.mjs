// SPDX-License-Identifier: MIT
import assert from "node:assert/strict";
import test from "node:test";
import { renderRustLicenses } from "./generate.mjs";

test("notices omit workspace package IDs and retain third-party users of a shared licence", () => {
  const member = { id: "path+file:///project/crates/public#1.0.0", name: "public", version: "1.0.0", publish: ["crates-io"] };
  const privateMember = { id: "path+file:///project/crates/private#1.0.0", name: "private", version: "1.0.0", publish: [] };
  const vendor = { id: "path+file:///project/vendor/vendor#1.0.0", name: "vendor", version: "1.0.0", repository: "https://example.com/vendor" };
  const thirdParty = { ...member, id: "registry+example#public@0.1", version: "0.1" };
  const group = (text, ...crates) => ({ name: "MIT License", text, used_by: crates.map(crate => ({ crate })) });
  const text = renderRustLicenses([
    group("first-party text", member, privateMember),
    group("shared licence text", member, vendor, thirdParty),
  ], [member.id, privateMember.id]);
  assert.doesNotMatch(text, /first-party text|public 1\.0\.0|private 1\.0\.0/);
  assert.match(text, /vendor 1\.0\.0 <https:\/\/example.com\/vendor>\n  public 0\.1\n/);
  assert.match(text, /shared licence text$/);
});
