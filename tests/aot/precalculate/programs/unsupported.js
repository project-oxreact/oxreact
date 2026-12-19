// SPDX-License-Identifier: MIT
// What stays dynamic by design: getters, proxies, generators and await,
// `with`, BigInt, regular expressions, `this`, tagged templates, class
// fields and anything read from the environment. Only closed arithmetic
// around them (and inside template substitutions) folds.
// expect-kept: o.v + 1
// expect-kept: px.v
// expect-kept: 10n + 1n
// expect-kept: /a+/.source
// expect-kept: tag`a${
// expect-kept: new C().f + 1
const o = {
  get v() {
    log("getter ran");
    return 1;
  },
};
log("getter", o.v + 1);
const px = new Proxy({}, { get: () => 7 });
log("proxy", px.v);
log("bigint", typeof (10n + 1n));
log("regexp", /a+/.source);
const tag = (s, ...v) => s.raw.join("|") + v.join(",");
log("tag", tag`a${1 + 1}b`);
class C {
  f = 2;
}
log("class", new C().f + 1);
async function later() {
  const v = await 1;
  return v + 1;
}
later().then((v) => log("await", v));
log("closed", 2 ** 10, "a" + "b");
