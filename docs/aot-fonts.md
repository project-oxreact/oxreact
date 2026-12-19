<!-- SPDX-License-Identifier: MIT -->
# Diagnosing desktop font differences

The virtual list uses `system-ui, -apple-system, sans-serif`. In CI run
50489802904 the 640 × 580 viewport checkpoint differed from Chromium by
15,221 pixels on macOS arm64 and 14,101 pixels on Windows x64. Both compact
modes gave the same counts. Across all seven virtual-list images on each
platform, V8 and compact had zero pixels over the channel tolerance. The
reports contain runner-local image paths. Without the images, the shared
renderer and the browser's font selection both need investigation.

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
   use light automatic hinting in `crates/oxreact-text/src/outline.rs`.
   The shared `crates/oxreact-gpu/shaders/text_coverage.wgsl` implements
   Linux grayscale preblend on all desktops.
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
to hinting on Linux. The other two platforms require their own measurements.
