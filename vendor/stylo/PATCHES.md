<!-- SPDX-License-Identifier: MIT -->
# Local Stylo patches

This directory contains the published `stylo` 0.24.0 crate from Servo
Stylo commit `32359dc3f17780ee269980cb7a3a7f8597a1dc0e`. It remains under
MPL-2.0. See LICENSE for the full licence text.

## Parse SVG pointer-events keywords in Servo builds

Upstream candidate. In `values/specified/ui.rs`, remove the Gecko-only
guards on `PointerEvents` variants for the SVG keywords. Chromium accepts
these values on HTML as well as SVG and preserves them in computed style.
For example, a `var()` that resolves to `all` must override an inherited
`none`. The embedding renderer remains responsible for hit-test semantics.

## Keep computed font sizes unquantized in Servo builds

In `values/specified/font.rs`, `FontSize::to_computed_value_against` calls
`quantize_font_size` only in Gecko builds. Gecko snaps a computed font size
to whole app units (1/60 px); Chromium keeps the float. KaTeX sizes its
formulas at 1.21em, so under a 14px paragraph Chromium computes 16.94px
where the snapped size is 16.9333px, and every em length below it, such as
KaTeX's fractional `vertical-align`, differed from Chromium's.

## Cascade WebKit font smoothing in Servo builds

In `properties/longhands.toml` and `values/specified/font.rs`, expose
`-webkit-font-smoothing` as an inherited paint property to Servo with
the WebKit keywords `auto`, `none`, `antialiased` and
`subpixel-antialiased`. Gecko retains its original property and keywords.
The embedding renderer selects the platform glyph masks.

## Parse scrollbar-gutter in Servo builds

In `properties/longhands.toml`, expose the existing ScrollbarGutter type to
Servo's cascade. The embedding layout engine consumes the computed value.

## Cascade WebKit scrollbar pseudo-elements in Servo builds

`servo/selector_parser.rs` parses the scrollbar, thumb, track, corner and
button as lazy pseudos. Scrollbar selectors can qualify a part by its axis,
button position or interaction state. In `stylist.rs`, the embedding can
supply those states while resolving the part. Only the pseudo-element's
compound uses the supplied state. The originating element and its
ancestors match through the ordinary selector engine, with normal
stylesheet scope, declaration ordering and inheritance.

## Resolve viewport units against unconditional root gutters

In `device/servo.rs`, the embedder can set the space reserved by the root
element's scrollbar policy. Viewport unit resolution deducts this space.
Media queries continue to use the device's full CSS viewport.

## Use pregenerated Servo properties in runtime source distributions

When `properties/pregenerated/properties.rs` is present, `build.rs` copies
the Servo generator outputs into Cargo's output directory. The release archive
supplies the Rust properties and their HTML and JSON descriptions so that
compiling an app runtime does not require a Python interpreter. A checkout
generates the same files with the upstream Python script.

## Accept AVIF and SVG in `image-set()` type hints

In `device/servo.rs`, `is_supported_mime_type` reports `image/avif` and
`image/svg+xml` as supported. The embedding's image decoder handles both, so
an `image-set()` item guarded by `type("image/avif")` or
`type("image/svg+xml")` must not be discarded during computed-value
selection.
