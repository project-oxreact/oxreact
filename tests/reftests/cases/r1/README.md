<!-- SPDX-License-Identifier: MIT -->
# Reftest Suite R1 (Static HTML/CSS)

169 static HTML/CSS cases (zero JavaScript, zero external network URLs) rendered
against headless Chromium (`/usr/bin/chromium`) with bundled fonts under
`_assets/fonts/` and deterministic images under `_assets/images/`.

| Directory | Count | Coverage |
| --- | ---: | --- |
| `01-inline/` | 23 | Inline-layout cases (with `data-geom` paired geometry baselines in `tests/results/r1/geometry.json`: whitespace across spans, preserved line breaks, nested `inline-block` baselines, `vertical-align`, mixed bidi + inline image, fractional widths, loaded WOFF2 line-break change, flex/grid intrinsic inline sizing, clipping/ellipsis, missing-image fallback) plus font weights, line-height, text-align, spacing, word-break, decorations, transforms, shadows, `font-variation-settings` on a variable font, font-relative units (`ch`, `ex`, `cap`, `ic`, `rch`, `rex`) from the primary font's metrics, synthetic bold and italic for faces that lack them |
| `02-block/` | 22 | Block stacking, `box-sizing`, sibling & parent-child margin collapsing, auto centering, negative margins, percentages, `min/max-*`, `display: none/contents`, `aspect-ratio`, `flow-root`, logical margin/padding, `calc/min/max/clamp`, viewport/`rem` units, lists, `contain` (size, inline-size, layout, paint, strict, content), tables: cell `vertical-align` and row baselines, row and column spans, `inline-table` baselines, automatic, percentage and fixed column widths, anonymous table boxes, and math stacked in inline tables the way KaTeX does |
| `03-flex/` | 16 | Row/column/reverse, `flex-grow`, `flex-shrink`/`flex-basis`, `flex-wrap`/`align-content`, `justify-content`, `align-items`/`align-self`, `gap`, `order`, auto margins, `inline-flex`, nested dashboard, `min-width: 0` truncation, `aspect-ratio`, baseline alignment |
| `04-grid/` | 14 | Fixed tracks, `fr`, `repeat()`/`minmax()`, `row-gap`/`column-gap`, line placement & spans, `grid-template-areas`, `grid-auto-flow` (`column`/`dense`), implicit `grid-auto-rows`, alignment, `place-self`/auto margins, `inline-grid`, `%`/`calc()`, z-index overlap, `auto-fill` |
| `05-position/` | 15 | `relative`, `absolute` containing blocks/`inset`/auto-center/`%`/shrink-to-fit, `fixed` viewport & transformed CB, `sticky`, `z-index`, `isolation: isolate`, stacking contexts (`opacity`, `transform`, negative `z-index`, `auto` vs `0`), absolute inside flex/grid |
| `06-backgrounds/` | 12 | Solid hex/rgb/hsl/alpha, `background-clip`, linear/radial/conic/repeating gradients, multi-layer backgrounds, `repeat`/`position`/`size`, `oklch()`/`color-mix()`, `currentColor` |
| `07-borders/` | 12 | Per-side borders & CSS triangles, `dashed`/`dotted`/`double`, `border-radius` (uniform, per-corner, elliptical, pill, thick borders, bg clip), `outline`/`outline-offset`, `box-shadow` (outset, spread rings, inset, layered elevation, rounded) |
| `08-effects/` | 15 | Group vs per-child `opacity`, `visibility`, `filter` (`invert` + `hue-rotate`, `blur`, `brightness`, `contrast`, `drop-shadow`, `grayscale`, `sepia`), `mix-blend-mode`, 2D/3D `transform` & `transform-origin`, `overflow: hidden` rect & rounded, `clip-path`, layered alpha compositing, `backdrop-filter` |
| `09-content/` | 16 | Inline SVG shapes/paths/dashes/`viewBox`, `data:image/png;base64` & `data:image/svg+xml` URLs, `<img>` intrinsic sizing & `object-fit`, `@font-face` WOFF2 + TTF, `@font-face` faces matched by weight, style and `local()` and split by `unicode-range`, `::before`/`::after`, `:nth-child`/`:not`/`:is`/`:where`/`:has`, `@media`, `<link rel="stylesheet">` cascade, `appearance: none` controls, root full-height layout |
| `10-excalidraw/` | 16 | Excalidraw v0.18.1 CSS patterns found by auditing its stylesheets: `:root`/`.theme--dark` CSS vars, dark-mode `invert(93%) hue-rotate(180deg)`, `.visually-hidden` legacy `clip: rect(1px,1px,1px,1px)`, `env(safe-area-inset-*)`, `.Island` floating toolbar, swatch grid, data-PNG checkerboard, data-SVG select chevron, modal backdrop, tooltip `::before` arrow, `[data-state]`/`[aria-selected]` selectors, `[dir="rtl"]`, SVG `stroke: currentColor`, Assistant WOFF2 UI typography, clipped sidebar, full workspace shell |
| `11-avif/` | 8 | AVIF in `<img>` and `background-image`, `image-set()` selecting an AVIF at 2x, alpha over dark and light backdrops, `irot`/`imir` orientation, data-URI AVIF, an animated AVIF's first frame, monochrome and 12-bit AVIF, and 10-bit 4:2:2 |

## Running

```bash
# Regenerate Chromium expected PNGs and inline geometry baselines
timeout 180 node tests/reftests/src/cli.mjs --suite r1 --mode chromium

# Compare oxreact screenshot against expected PNGs
timeout 300 node tests/reftests/src/cli.mjs --suite r1 --mode compare
```

## KaTeX

`02-block/22-math-vertical-lists` rebuilds KaTeX's vertical lists with the
bundled fonts, so the suite carries no KaTeX code or fonts. To compare real
KaTeX output, render formulas with KaTeX's own `renderToString` into a page
outside the repository, copy `katex.min.css` and its `fonts/` next to it, and
screenshot that directory with both renderers:

```bash
node -e 'const katex = require("katex"); console.log(`<!DOCTYPE html><link rel="stylesheet" href="katex.min.css">${katex.renderToString("\\sum_{k=1}^{n} k = \\frac{n(n+1)}{2}", { displayMode: true, output: "html" })}`)' > /tmp/katex/index.html
timeout 60 cargo run -p oxreact-cli -- screenshot /tmp/katex --out /tmp/katex-oxreact.png
```

and take the Chromium screenshot of the same page with the pinned Chromium
(`scripts/chromium-path.mjs`), for instance through Playwright as
`src/chromium.mjs` does.
