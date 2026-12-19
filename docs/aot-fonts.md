<!-- SPDX-License-Identifier: MIT -->
# Diagnosing desktop font differences

The virtual list uses `system-ui, -apple-system, sans-serif`. In CI run
50489802904 the 640 × 580 viewport checkpoint differed from Chromium by
15,221 pixels on macOS arm64 and 14,101 pixels on Windows x64. Both compact
modes gave the same counts. Across all seven virtual-list images on each
platform, V8 and compact had zero pixels over the channel tolerance. The
reports from that run contain runner-local image paths. A later macOS
run saved the actual screenshots and font measurements described below.

## Check Linux font selection

The AOT Fontconfig rules run before the system configuration expands generic
names. On Ubuntu 24.04, expanding `sans-serif` first puts other names at the
head of the list, so a later `qual="first"` rule misses it. The policy
prefers Liberation Sans when the leading family is `sans-serif`, `sans` or
`system-ui`. Headless Chromium requests its default UI face without a
family name, so the policy covers that case too. Explicit leading family
names, serif and monospace keep their normal system choices.

On Linux with Fontconfig tools and Liberation Sans installed, each query
below should print `Liberation Sans 1`. The 1 means slight hinting.
Use explicit family patterns because a bare `system-ui` query to
`fc-match` parses as the name `system`.

```sh
export FONTCONFIG_FILE="$PWD/tests/aot/platform/fonts-linux.conf"
for pattern in ':family=sans-serif' ':family=system-ui' ''; do
  fc-match -f '%{family} %{hintstyle}\n' "$pattern"
done
node scripts/with-timeout.mjs 30 node --test tests/aot/platform/fontconfig.test.mjs
```

The test substitutes competing aliases in a temporary Fontconfig root.
It can detect an ordering regression even on a desktop that already uses
Liberation Sans.

## Reproduce on the affected desktop

Use the same revision, pinned Chromium, adapter, display and fonts as the
failing job. On Linux use the job's `FONTCONFIG_FILE`, normally the absolute
path to `tests/aot/platform/fonts-linux.conf`, with Liberation Sans and
DejaVu Sans installed. Installing Liberation Sans on another OS does not
select it as that OS's UI font.

From the repository root, with npm dependencies and the AOT developer
binaries already built, run these commands separately. The first test is
opt-in because it requires installed desktop fonts.

```sh
node scripts/with-timeout.mjs 600 cargo test --locked -j2 -p oxreact-text --test system_ui -- --ignored --nocapture
node scripts/with-timeout.mjs 180 node tests/aot/platform/font-probe.mjs
```

The probe accepts an optional output parent directory. The defaults for
`OXREACT_BIN`, `OXREACT_RUNTIME_BIN` and `OXREACT_COMPACT_BIN` search
`target/dist` then `target/debug`. Set these paths explicitly to reproduce
a particular build. Keep `OXREACT_GPU_ADAPTER` consistent across runs.
The compact binary needs headless test control and source execution.

Save the Rust output and the complete directory printed by the probe
under `target/aot/font-probe/`. It contains the isolated input and pack,
three unmodified PNGs, failing diff images and `font-probe.json`. A completed
probe exits 1 if any full image fails the interaction trace comparator
(channel delta 8, differing fraction 0.005). Keep failures for diagnosis.
The sheet has a different text density from the app. Only the complete
interaction traces establish app parity.

## Read the evidence

Each row index refers to the same sample in `rows`, `samples.<engine>`
and `comparisons.<pair>.diffPixelsByRow`. Rows contain five sizes and
weights used in the list. The numbers are zero-based.

| Rows | Font and contrast | What to compare |
| --- | --- | --- |
| 0–4 | `system-ui` | Chromium's rendered PostScript names against the Rust shaping test |
| 5–9 | Original app stack | Whether adding fallbacks changes the face or advance |
| 10–14 | `sans-serif` | Whether a generic fallback explains an unexpected width |
| 15–19 | Bundled Liberation Sans, dark on light | Rasterization with the same font files |
| 20–24 | Same files, light on dark | Whether reversing contrast changes relative ink coverage |

1. Compare the actual glyph faces, normalized axes and synthetic styling.
   Oxreact maps `system-ui` to Parley's `GenericFamily::SystemUi`. Fontique
   0.13.0 queries Fontconfig on Linux, lists System Font and .SF NS on
   macOS, and lists Segoe UI on Windows. The Rust probe shows the face
   selected for the sample, including any fallback. A differing name alone
   can also indicate an alias. Check the advances too.
2. Compare DOM box `width`, `height`, position and Canvas `advance` separately.
   If the bundled rows agree in width while system rows diverge, inspect
   face selection, weights, variations and shaping before adjusting paint.
3. For matching advances compare `inkBounds` (inclusive, relative to the
   row), `inkPixels` (sum of absolute red-channel changes from the background
   divided by 255), raw images and diff counts. Bounds moving with a stable
   box can indicate baseline placement or hinting. Similar outlines with
   different darkness warrant checking coverage. Ordinary TrueType outlines
   use light automatic hinting in `crates/oxreact-text/src/outline.rs`
   on Linux. macOS first tries Core Graphics for ordinary grayscale
   glyphs. The shared `crates/oxreact-gpu/shaders/text_coverage.wgsl`
   uses the platform's compile-time preblend parameters.
4. Keep the raw screenshots and diffs from both app trace modes alongside
   the probe. If isolated samples match, inspect the list's actual row
   origins, clipping, scrolling and scrollbar edges. Re-run both full
   trace modes after any renderer change.

On Linux with the AOT Fontconfig file, the 25 rows had identical advances,
ink bounds, positions and heights across all three engines. Browser inline
widths differed by less than 1/64 CSS pixel. V8 and compact produced identical
RGBA values. The isolated sheet still failed against Chromium at 1,174 of
204,800 pixels (0.573%). Changing only `hintslight` to `hintnone` in a
temporary copy of the Fontconfig file left both native images unchanged.
Chromium used the same faces and advances but changed 15 rows' ink bounds,
and the pixel difference grew to 6,911 (3.375%). This isolates a sensitivity
to hinting on Linux. Each desktop needs its own measurements.

## macOS arm64 measurements

At revision `87fe3c6` the pinned Chromium 159.0.8154.6 used `.SFNS-Regular`
and `.SFNS-Bold` for the list and for the first ten probe rows. The
five samples starting with `system-ui` rendered identically with and
without the fallback list. Across all 25 rows the maximum absolute
difference in Canvas advances was 0.0018 CSS pixels. Inline widths
differed by at most 0.0152 CSS pixels. The two Oxreact engines produced
identical RGBA bytes on the probe sheet.

| 13px regular sample | Chromium ink pixels | Oxreact ink pixels | Pixels over the channel threshold |
| --- | ---: | ---: | ---: |
| System UI in the app stack | 508 | 444 | 746 |
| Helvetica | 519 | 448 | 751 |
| Bundled Liberation Sans | 492 | 422 | 773 |
| Bundled Liberation Sans with reversed contrast | 615 | 461 | 828 |

The full sheet had 10,887 differing pixels out of 204,800. Matching
advance widths and differences in both contrast directions with the same
bundled font point to rasterization and coverage. Replacing the list's
font would leave the same issue on the bundled fixtures. The
[Skia macOS scaler](https://github.com/google/skia/blob/main/src/ports/SkScalerContext_mac_ct.cpp)
uses Core Graphics to rasterize text and linearizes smoothed masks.
[Skia's macOS typeface](https://github.com/google/skia/blob/main/src/ports/SkTypeface_mac_ct.cpp)
also adjusts text luminance and removes extra contrast for smoothed
glyphs. The Linux mask and preblend configuration differ at both stages.

### Isolated macOS comparison

[Experiment 50517548666](https://github.com/project-oxreact/oxreact/actions/runs/50517548666)
used one pair of macOS binaries and the same Chromium reference. Each row
below reports full-image differences with the existing channel threshold
of 8. The probe includes five samples of each face and contrast condition.
The list column is the 640 × 580 resized viewport.

| Glyph mask and preblend | Probe pixels | List pixels |
| --- | ---: | ---: |
| Light hinting, Linux preblend | 10,887 | 15,221 |
| Unhinted outlines, Linux preblend | 10,957 | Unmeasured |
| Core Graphics without smoothing, raw coverage | 10,171 | Unmeasured |
| Core Graphics with smoothing, raw coverage | 4,497 | 3,146 |
| Smoothed, linearized, 2.0 gamma | 2,304 | 2,236 |
| Smoothed, linearized, 2.2 gamma | 0 | 1,705 |

The 2.2 variant passed all seven list checkpoints. Its sheet still
contained 8,927 pixels with at least one unequal channel. Every such
difference was within tolerance. Both native engines produced identical
RGBA bytes for each list screenshot and the sheet. The isolated job
retained failing controls. It exercised the list in source mode and does
not establish full cross-platform release parity.

The macOS path uses Core Graphics to draw black glyphs on white with
font smoothing and fractional positioning. It squares the sampled
intensity before inversion to undo Core Graphics' 2.0 curve. The atlas
stores this linear coverage so different text colors can reuse the same
mask. As in Skia's macOS smoothed grayscale path, the shader halves the
foreground channels before binning and adds no extra contrast. The 2.2
setting in [Skia's 2.6 fixed-point representation](https://github.com/google/skia/blob/main/src/core/SkScalerContext.h)
is `floor(2.2 × 64) / 64`, or `140/64`. The experiment measured the
effect of both 2.0 and 2.2 with the same masks.

For standalone faces the rasterizer supplies the same bytes used for
shaping. For a collection, Core Graphics cannot select a face index from
a data provider. The rasterizer checks the installed PostScript match
against the selected face's `head`, `maxp` and `cmap` tables. A mismatch
or missing face uses the portable renderer. The per-rasterizer cache
keeps one face keyed by blob identity, face index and normalized axes.
Variable coordinates are mapped back to design units and checked against
the font's normalization. Color glyphs retain their existing path.
Synthetic styling and unsupported sizes or axes also use the existing
outline fallback.

### Explicit WebKit font smoothing on macOS

The shadcn settings page requests `-webkit-font-smoothing: antialiased`
on its body. [Chromium's macOS font settings](https://github.com/chromium/chromium/blob/main/third_party/blink/renderer/platform/fonts/mac/font_platform_data_mac.mm)
disable smoothing in this mode and retain antialiasing. [Skia's Core Text
typeface](https://github.com/google/skia/blob/main/src/ports/SkTypeface_mac_ct.cpp)
distinguishes the ordinary grayscale mask from the smoothed outline.

[Diagnostic run 50529577030](https://github.com/project-oxreact/oxreact/actions/runs/50529577030)
compared three raster settings on the unchanged app. Each number counts
pixels exceeding 8 in any channel of the full 800 × 600 screenshot.
Each screenshot allows 2,400 differing pixels. All three runs matched
all nine DOM checkpoints.

| Raster path | Initial | Dialog | Submitted |
| --- | ---: | ---: | ---: |
| Default smoothed text | 8,680 | 8,644 | 10,352 |
| Grayscale with gamma preblend | 5,526 | 6,327 | 6,923 |
| Direct grayscale alpha | 340 | 384 | 447 |

The diagnostic forced a mode for the entire process. The renderer uses
the inherited CSS value per run. On macOS, `antialiased` selects the
direct grayscale alpha path and `none` selects binary alpha.
`auto` and `subpixel-antialiased` use the existing smoothed masks.
The font instance key includes the effective mode so both kinds of mask
can appear on the same page. Color glyphs retain their own format.
Linux and Windows retain their platform defaults.

### Check the capture surface separately

The same run produced a Chromium `interaction-first-present` screencast
of 800 × 513 on the bytecode comparison. Every RGBA byte matched the
first 513 rows of the 800 × 600 Chromium frame from the source comparison.
The bytecode comparison correctly failed its dimension check. On macOS
the trace runner requests the actual browser content size in DIP before
starting the screencast. It uses the current viewport, so no toolbar
height is assumed. It still compares the first post-input image unmodified.

## Windows x64 measurements

At revision `87fe3c6`, all 25 Canvas advances matched the pinned Chromium
159.0.8154.6. The maximum inline width difference was 0.01514 CSS pixels.
The V8 and compact probes produced identical RGBA bytes. Chromium used
Segoe UI for the system stack, Arial for sans-serif and Liberation Sans
for the bundled samples. Even for that same bundled 13px face, Chromium's
light text on black covered 627 equivalent opaque pixels and Oxreact's
covered 461.

Pairing the dark and light versions of the same glyphs isolates the
transfer curve. In the bundled rows, 2,321 of 2,331 partially covered
Chromium pixel pairs could be reproduced exactly from an eight-bit mask
with the sRGB transfer curve and a contrast coefficient of 1.0. The
previous native path reproduced 2,325 of its 2,325 partial pairs with
gamma 76/64 and contrast 0.2.

### Isolated Windows comparisons

[Rasterizer controls](https://github.com/project-oxreact/oxreact/actions/runs/50518393612)
and the [preblend check](https://github.com/project-oxreact/oxreact/actions/runs/50520707547)
kept the original applications, font data and comparator. Each cell counts
pixels exceeding the channel threshold of 8. The 256 × 800 sheet allows
1,024 such pixels. The 640 × 580 resized list allows 1,856.

| Glyph mask and preblend | Probe pixels | Resized list pixels |
| --- | ---: | ---: |
| Light hinting, original preblend | 11,318 | 14,093 |
| TrueType interpreter, original preblend | 10,337 | 12,359 |
| Unhinted outlines, original preblend | 12,029 | Unmeasured |
| DirectWrite NATURAL, original preblend | 3,178 | 1,901 |
| DirectWrite NATURAL, sRGB and 0.5 contrast | 7,062 | 9,231 |
| DirectWrite NATURAL, sRGB and 1.0 contrast | 490 | 1,771 |

The 490 remaining probe pixels were all in the 11px and 12px Segoe UI
Semibold samples. The [Skia DirectWrite scaler](https://github.com/google/skia/blob/main/src/ports/SkScalerContext_win_dw.cpp)
uses the version 1 OpenType `gasp` table to select symmetric smoothing for
each size. Without a matching range it uses symmetric smoothing for
unhinted outlines or sizes above 20px.

[Windows x64 verification](https://github.com/project-oxreact/oxreact/actions/runs/50522010101)
compared both choices in one pair of dist binaries, using the same sRGB
preblend and 1.0 contrast. Always requesting NATURAL reproduced the 490
probe differences and 1,771 list differences. Following the font's
smoothing instructions reduced these to **0 and 381**. Zero here means
that every channel was within 8 levels of the reference.

For both source and bytecode, Chromium, V8 and compact passed 225 of 225
assertions per engine across four fixtures. All 18 image checkpoints per
pair passed, including the first post-input frame. The accessibility
report passed in each mode with no unsupported checks. This comparison
covers the interaction suite on Windows x64. It does not measure the
full application matrix or establish Windows ARM64 pixel parity.

### Windows font lifetime and fallback

The Windows rasterizer uses WebRender's DirectWrite font context. Each
rasterization task owns one private face at a time, loaded from the bytes
and collection index used for shaping. DirectWrite's shared file loader
uses a separate stream for each buffer. Replacing the face or dropping
the context releases the stream. The renderer checks that the private
buffer remains owned after loading so a failed load cannot silently draw
the same glyph index from WebRender's default Arial face. Native tests
check both stream release and rejection of invalid data.

The renderer requests three samples per pixel with identity transfer and
averages them into a single grayscale coverage value. Both the static
and Canvas shaders apply the transfer curve once for the actual paint
color. The GPU test covers arbitrary intermediate grayscale values from
the portable fallback as well as half coverage.

Color glyphs keep their existing path. Synthetic styles, non-default
variation coordinates, fractional offsets on both axes, and failed loads
use the portable renderer. The same fallback applies outside 1–320
raster pixels per em, for buffers over 16 MiB, or for mask dimensions
over 1,024 pixels. These limits apply to each rasterizer's temporary
allocations. This path adds no process-wide cache of downloaded fonts.

### Windows inline boxes

The [inline geometry probe](https://github.com/project-oxreact/oxreact/actions/runs/50520707547)
isolated two layout differences in Markdown. Segoe UI laid out one link
at 47.49609375 CSS pixels. Chromium returned 47.5 pixels. Rounding the
final inline width up to the next 1/64 pixel matched all 35 nonempty
spans without rounding individual glyph advances.

Consolas at 12 pixels had a 9-pixel ascent from the horizontal header
and an 11-pixel ascent from the Windows metrics. Both sources gave the
same total height after accounting for the line gap. When the positive
gap and the Windows ascent and descent account for the same height,
the Windows layout and Canvas paths use the latter pair. Variable fonts
and fonts selecting typographic metrics retain their own metrics. Numeric
replay matched 17 row heights. The native layout test covers the combined
line and link geometry.

### Installed Windows font weights

The [controlled comparison](https://github.com/project-oxreact/oxreact/actions/runs/50533889736)
reproduced a 16-pixel shift in the settings form. At weight 500,
Chromium reported Segoe UI Semibold through `CSS.getPlatformFontsForNode`.
A 12-pixel sample measured 151.625 CSS pixels wide in Chromium and 147
in compact, which used Segoe UI Regular. Narrower buttons left enough
room for the header description to fit on one line instead of two.

For installed static faces between regular and bold, the Windows text
path picks the closest available weight at the requested width and
slant. A tie favors the heavier face. The transition is at 500 for
Segoe UI Regular and Semibold and at 550 for Arial Regular and Bold.
This applies to shaping and font-relative units. Web faces, variable
weights and runs needing fallback glyphs keep the existing matcher.

The [Windows x64 verification](https://github.com/project-oxreact/oxreact/actions/runs/50535254747)
compared compact and pinned Chromium across eight family lists and
sixteen weights. Inline widths and Canvas advances matched exactly on
all 128 rows. The three shadcn comparisons went from 24,550, 18,401
and 43,256 differing pixels to 1,297, 374 and 1,399. The two virtual
list comparisons stayed at 144 and 182. All five images passed the
existing 2,400-pixel limit and all eleven DOM checkpoints matched.
Workbench passed 20 of 20 DOM checkpoints. Its seven report-only images
each improved by 297 pixels, with four still over their comparison limit.
