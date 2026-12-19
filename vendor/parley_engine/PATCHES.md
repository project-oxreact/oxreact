# Local changes to Parley Engine 0.13.0

The source is from the crates.io release at Parley commit
`32a137efbb228ad0b1c6a46b979dfb55d4584eae`. The local
`macos-legacy-ascent` feature adjusts the ascent of resolved Times,
Helvetica and Courier faces. Parley's public layout API does not expose
an override for a resolved face's ascent. The feature applies to both
shaped runs and primary-font metrics for spans with no shaped run.

The adjustment follows Chromium 159.0.8154.6's `AscentDescentWithHacks`
in `third_party/blink/renderer/platform/fonts/font_metrics.cc`.

The local `windows-line-metrics` feature in `Cargo.toml` and
`src/shape/shaped_text.rs` handles static Windows faces that include
the entire positive `hhea` line gap in their OS/2 Windows ascent and
descent. It redistributes that gap only if the two totals agree. Fonts
with `USE_TYPO_METRICS`, variable fonts and missing or invalid metrics
keep the original values. The same calculation is available to the
Canvas and form control code in `oxreact-text`.

On Windows x64, Chromium 159.0.8154.6 reports an ascent of 11 and a
descent of 3 for 12px Consolas. The face has 2048 units per em. Its
Windows ascent and descent are 1884 and 514, which sum to the same
2398 units as the `hhea` ascent, descent and gap (1521, 527 and 350).
Using the `hhea` ascent directly gives 9px and displaces the baseline
in mixed-font lines. Both primary and shaped runs need the correction.
