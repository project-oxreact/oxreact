// SPDX-License-Identifier: MIT
// A login flag changes after launch: both branches stay reachable. A
// constant flag decides its branch, which is reported but not removed.
// expect-kept: loggedIn ? "dashboard" : "login"
const DEBUG = false;
let loggedIn = globalThis.initialLogin === true;
function render() {
  return loggedIn ? "dashboard" : "login";
}
log("a", render());
loggedIn = true;
log("b", render());
if (DEBUG) {
  log("debug", "never");
} else {
  log("debug", "off");
}
log("mode", DEBUG ? "verbose" : "quiet", DEBUG || "fallback", DEBUG && expensive());
