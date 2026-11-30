// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import { bootstrapDocument, installFormData } from "@strange-quark/dom";
import { Journal } from "@strange-quark/dom/journal";
import { createFetch } from "../dist/fetch.js";
// The runtime's own URLSearchParams, which a document installs as the global.
import { URLSearchParams } from "../dist/url.js";

function parseURL(input, base) {
  try {
    const url = new URL(input, base ?? undefined);
    const { href, protocol, origin, username, password, hostname, host, port, pathname, search, hash } = url;
    return { href, protocol, origin, username, password, hostname, host, port, pathname, search, hash };
  } catch {
    return undefined;
  }
}

/** A global with fetch's classes and FormData, as a document installs them. */
function fetchGlobal() {
  const global = {};
  const host = {
    parseURL,
    utf8Encode: (text) => new TextEncoder().encode(text),
    utf8Decode: (bytes) => new TextDecoder().decode(bytes),
    fetchStart() {},
    fetchCredit() {},
    fetchCancel() {},
  };
  Object.assign(global, createFetch(host, () => 1, () => {}, global));
  installFormData(global);
  return global;
}

test("a URLSearchParams body is urlencoded and parses back as form data", async () => {
  const { Request, Response } = fetchGlobal();
  const request = new Request("https://example.com/save", {
    method: "POST",
    body: new URLSearchParams([["theme", "dark"], ["note", "two words & more"]]),
  });
  assert.equal(request.headers.get("content-type"), "application/x-www-form-urlencoded;charset=UTF-8");
  assert.equal(await request.clone().text(), "theme=dark&note=two+words+%26+more");
  const form = await request.formData();
  assert.deepEqual([...form], [["theme", "dark"], ["note", "two words & more"]]);

  const response = new Response(new URLSearchParams("a=1"));
  assert.equal(response.headers.get("content-type"), "application/x-www-form-urlencoded;charset=UTF-8");
  assert.equal((await response.formData()).get("a"), "1");
});

test("a FormData body is multipart encoded and round-trips files and line breaks", async () => {
  const { FormData, File, Request, Response } = fetchGlobal();
  const data = new FormData();
  data.append("note", "line one\nline two\rline three");
  data.append('we"ird\nname', "x");
  data.append("upload", new File(["hello"], "hello.txt", { type: "text/plain" }));
  data.append("quoted", new File([], 'a "b".txt'));
  data.append("raw", new File([new Uint8Array([0, 13, 10, 255])], "raw.bin"));

  const request = new Request("https://example.com/upload", { method: "POST", body: data });
  const contentType = request.headers.get("content-type");
  const boundary = /^multipart\/form-data; boundary=(.+)$/.exec(contentType)?.[1];
  assert.ok(boundary, contentType);
  const text = await request.clone().text();
  assert.ok(text.startsWith(`--${boundary}\r\nContent-Disposition: form-data; name="note"\r\n\r\n`));
  assert.ok(text.includes("line one\r\nline two\r\nline three\r\n"));
  assert.ok(text.includes('name="we%22ird%0D%0Aname"'));
  assert.ok(text.includes('name="upload"; filename="hello.txt"\r\nContent-Type: text/plain\r\n\r\nhello\r\n'));
  assert.ok(text.includes('name="quoted"; filename="a %22b%22.txt"'));
  assert.ok(text.includes('filename="raw.bin"\r\nContent-Type: application/octet-stream\r\n'));
  assert.ok(text.endsWith(`--${boundary}--\r\n`));

  const parsed = await request.formData();
  assert.ok(parsed instanceof FormData);
  assert.equal(parsed.get("note"), "line one\r\nline two\r\nline three");
  const upload = parsed.get("upload");
  assert.ok(upload instanceof File);
  assert.equal(upload.name, "hello.txt");
  assert.equal(upload.type, "text/plain");
  assert.equal(await upload.text(), "hello");
  assert.deepEqual([...(await parsed.get("raw").bytes())], [0, 13, 10, 255]);

  const echoed = await new Response(parsed).formData();
  assert.equal(echoed.get("note"), "line one\r\nline two\r\nline three");
});

test("formData() rejects bodies that are not form data", async () => {
  const { Request, Response } = fetchGlobal();
  await assert.rejects(new Response("a=1").formData(), TypeError);
  await assert.rejects(
    new Response("garbage", { headers: { "content-type": "multipart/form-data; boundary=x" } }).formData(),
    TypeError,
  );
  await assert.rejects(
    new Request("https://example.com/", { method: "POST", body: "{}", headers: { "content-type": "application/json" } }).formData(),
    TypeError,
  );
});

test("other objects are sent as text, as WebIDL's string conversion does", async () => {
  const { Request } = fetchGlobal();
  const request = new Request("https://example.com/", { method: "POST", body: { toString: () => "plain" } });
  assert.equal(request.headers.get("content-type"), "text/plain;charset=UTF-8");
  assert.equal(await request.text(), "plain");
});

test("a submitted form reaches a route action as form data", async () => {
  // React Router's <Form method="post"> builds FormData from the form, turns
  // it into URLSearchParams and hands the action a Request.
  const global = fetchGlobal();
  const document = bootstrapDocument(new Journal(), 1, 0, []);
  const form = document.appendChild(document.createElement("html")).appendChild(document.createElement("form"));
  const theme = form.appendChild(document.createElement("input"));
  theme.type = "radio";
  theme.name = "theme";
  theme.value = "dark";
  theme.checked = true;
  const notifications = form.appendChild(document.createElement("input"));
  notifications.type = "checkbox";
  notifications.name = "notifications";
  notifications.checked = true;
  const entries = new global.FormData(form);
  const body = new URLSearchParams();
  for (const [name, value] of entries) body.append(name, value);
  const request = new global.Request("https://example.com/settings", { method: "POST", body });
  const received = await request.formData();
  assert.equal(received.get("theme"), "dark");
  assert.equal(received.get("notifications"), "on");
});
