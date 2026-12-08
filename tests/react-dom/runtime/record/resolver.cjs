// SPDX-License-Identifier: MIT
// Jest's default resolver, unchanged, with each answer appended to the
// record so the runtime lane resolves every require as Jest did.

const { appendFileSync } = require("node:fs");
const { resolve } = require("node:path");

const record = process.env.OXREACT_REACT_RECORD;

module.exports = (request, options) => {
  let file = null;
  try {
    file = options.defaultResolver(request, options);
    return file;
  } finally {
    appendFileSync(resolve(record, "resolutions.jsonl"), JSON.stringify({
      basedir: options.basedir, request, conditions: options.conditions ?? null, file,
    }) + "\n");
  }
};
