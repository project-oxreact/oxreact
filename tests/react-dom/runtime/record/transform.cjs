// SPDX-License-Identifier: MIT
// React's own Jest preprocessor, unchanged, with each result appended to
// the record so the runtime lane loads the exact code Jest ran.

const { appendFileSync } = require("node:fs");
const { resolve } = require("node:path");

const source = resolve(process.env.OXREACT_REACT_SOURCE);
const preprocessor = require(resolve(source, "scripts/jest/preprocessor.js"));
const record = process.env.OXREACT_REACT_RECORD;

module.exports = {
  process(text, file, options) {
    const result = preprocessor.process(text, file, options);
    // Jest 26's transformers return the code itself, later ones { code }.
    const code = typeof result === "string" ? result : result.code;
    appendFileSync(resolve(record, "transforms.jsonl"), JSON.stringify({ file, code }) + "\n");
    return result;
  },
};
