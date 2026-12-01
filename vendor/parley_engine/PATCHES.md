# Local changes to Parley Engine 0.13.0

The source is from the crates.io release at Parley commit
`32a137efbb228ad0b1c6a46b979dfb55d4584eae`. The local
`macos-legacy-ascent` feature adjusts the ascent of resolved Times,
Helvetica and Courier faces. Parley's public layout API does not expose
an override for a resolved face's ascent. The feature applies to both
shaped runs and primary-font metrics for spans with no shaped run.

The adjustment follows Chromium 159.0.8154.6's `AscentDescentWithHacks`
in `third_party/blink/renderer/platform/fonts/font_metrics.cc`.
