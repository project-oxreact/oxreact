// SPDX-License-Identifier: MIT
// Credentials, network, locale, time and device state are never read at
// build time. Their operations stay where and when they were.
// expect-kept: secrets.token
// expect-kept: fetch("/api")
// expect-kept: typeof devicePixelRatio
const token = globalThis.secrets && secrets.token;
log("token", typeof token, token);
if (globalThis.fetch) fetch("/api");
log("locale", (1234.5).toLocaleString("en-US"));
log("now", typeof Date.now());
log("dpr", typeof devicePixelRatio);
log("pure", "ok" + 1);
