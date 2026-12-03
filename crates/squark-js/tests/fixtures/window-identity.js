// SPDX-License-Identifier: MIT
// Evaluate as a classic script, including its implicit non-strict receiver.
({
  scriptThis: this,
  implicitThis: (function () { return this; })(),
  window,
  globalThis,
  document,
  array: Array,
  readDocument: () => document,
  readThis: function () { return this; },
})
