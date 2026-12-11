// SPDX-License-Identifier: MIT

import assert from "node:assert/strict";
import test from "node:test";
import { Event, EventTarget } from "@oxreact/dom";

// The runtime's `__oxreact.callListener` runs a listener and reports what it
// throws from the throw site. A frame that navigates gets a new `__oxreact`,
// with its own function, in the same realm, so dispatch must call the one the
// window has now, not the one it had when the module was evaluated.

function host(name, calls) {
  return {
    callListener(listener, receiver, event) {
      calls.push(name);
      listener.call(receiver, event);
    },
  };
}

test("dispatch calls listeners through the window's current __oxreact.callListener", () => {
  const before = globalThis.__oxreact;
  const calls = [];
  const heard = [];
  try {
    const target = new EventTarget();
    target.addEventListener("ping", () => heard.push("listener"));

    globalThis.__oxreact = host("first", calls);
    target.dispatchEvent(new Event("ping"));
    target.dispatchEvent(new Event("ping"));
    // The window gets another host, as a navigated frame does.
    globalThis.__oxreact = host("second", calls);
    target.dispatchEvent(new Event("ping"));
    // And a host with no callListener at all falls back to a plain call.
    globalThis.__oxreact = {};
    target.dispatchEvent(new Event("ping"));
    globalThis.__oxreact = undefined;
    target.dispatchEvent(new Event("ping"));

    assert.deepEqual(calls, ["first", "first", "second"]);
    assert.equal(heard.length, 5, "every dispatch reached the listener");
  } finally {
    if (before === undefined) delete globalThis.__oxreact;
    else globalThis.__oxreact = before;
  }
});
