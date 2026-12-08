# Scrollbar and gutter WPT

Run `node tests/wpt/scrollbars/run.mjs --engine chromium` or use
`--engine native` with the built CLI and runtime. Both lanes enable visible
classic scrollbars at 800 × 600 CSS pixels. The upstream sizing and mismatch
assertions require a nonzero gutter. On macOS these two test processes select
classic bars independently of the user’s system preference. Use `--filter` for a substring of the
upstream path and `--out` for the screenshot and JSON directory.

The manifest covers testharness and rendering cases from `css/css-scrollbars`
and the gutter cases from `css/css-overflow` at the WPT revision in NOTICE.
No manual or tentative rendering pages occur in those selections at this
revision. It excludes crash-only pages. Each renderer captures both sides of
a reference pair. Dynamic pages receive TestRendered and finish reftest-wait
before capture. Only upstream fuzzy metadata allows a pixel difference.

The summary preserves observed subtest and comparison outcomes. A missing
body load handler is reported as NO_SUBTESTS; the page did not exercise its
assertions. Each known failure has a prerequisite in prerequisites.json.
The command fails for unexpected results. Both lanes render the iframe viewport pairs,
including their match and mismatch references.

Run the paired pointer checks with
`OXREACT_GPU_TESTS=1 node --test tests/reftests/src/scrollbar-input.test.mjs`.
