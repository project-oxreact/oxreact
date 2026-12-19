<!-- SPDX-License-Identifier: MIT -->
# M1 date and time formatting experiment

**Decision — keep the desktop API off.** The standalone
[QuickJS-ng probe](../tests/aot/intl/) matched 245 of 282 cases in pinned
Chromium. Its stripped Linux executable grew by 536,272 bytes. ICU4X is a
credible source of localized patterns, calendar operations and parts. The
prototype still rejects valid requests and differs on ordinary date and
time styles. Shipping it would change feature detection and break callers
that currently fall back. V8 stays the default. The existing compact realm
still exposes decimal formatting only.

## What runs

Both binaries run the same rquickjs 0.15.0 VM and the compact host's actual
[decimal binding](../crates/oxreact-compact/src/decimal.rs) and
[JS installer](../crates/oxreact-compact/src/decimal.js). The standalone
crate has its own workspace and lockfile. Only its optional `datetime`
feature adds the following path.

1. The [JS constructor](../tests/aot/intl/src/datetime.js) checks locale lists
   and options, selects a field set and creates a bound format function.
   A realm-local WeakMap holds instance state. JavaScript performs numeric
   conversion and Date time clipping, then passes UTC fields to Rust.
2. The [Rust binding](../tests/aot/intl/src/datetime.rs) builds an ICU4X 2.3.0
   fixed Gregorian formatter once per instance. It uses dynamic date and time
   fields with compiled data. No locale-specific output templates or OS
   formatting services are used. A QuickJS function owns the formatter.
   Each call checks the date and time before formatting.
3. `formatToParts` reads ICU4X datetime annotations, preserves literals
   including bidi marks and keeps nested decimal fragments inside their
   enclosing field. The output adapter maps U+202F to U+0020 for both text
   and parts. This change matched the reference in 13 additional cases,
   including English day periods and Russian year suffixes. Comparison
   uses the original reference strings without whitespace normalization.

The probe accepts a small exact list of locale tags, with en-US as the
configured default, Gregorian years 1583–9999 and UTC including several
zero-offset aliases. The year range is a conservative probe policy. Valid
JS dates outside it are recorded as gaps. There is no host timezone or DST
calculation. The experiment supports short through full date styles, short
and medium time styles, combinations, selected component widths and hour
cycles h11, h12 and h23. Locale negotiation, option access order, prototype
behavior, range formatting and full ECMA-402 semantics remain incomplete.

## Compatibility evidence

On Linux x86-64 the same [case script](../tests/aot/intl/cases.js) produced
identical reference rows in Playwright-pinned Chromium 159.0.8154.6,
Node 26.13.1 and the prebuilt Oxreact V8 host running the shell pack.
The prebuilt compact host returned `["object","function","undefined"]`
for the types of Intl, NumberFormat and DateTimeFormat.

| Group | Exact | Total | What the row checks |
| --- | ---: | ---: | --- |
| Locale and mode matrix | 193 | 210 | 15 locales × 14 modes, two instants per row |
| Component selections and UTC aliases | 12 | 12 | Styles, field sets, hour cycle and precedence |
| JS behavior | 7 | 7 | Epoch edges, leap days, coercion, binding, defaults, locale list and current date |
| Invalid input | 33 | 33 | Error class, including user exceptions |
| Valid requests rejected by the probe | 0 | 16 | RangeError where the reference returns a value |
| Missing integration | 0 | 4 | Three missing methods and Date locale formatting |
| **Total** | **245** | **282** | **37 differences** |

A matrix row requires both complete strings and every ordered part to
match, including punctuation and digits. Parts must reconstruct each
string. Inputs include 2024-02-29 17:06:07.890 UTC and 2023-01-03 04:05:06
UTC. The second exposes padding differences. The matrix includes Arabic
digits and directional marks, East Asian patterns and Latin scripts.
Rerunning the candidate under Pacific/Auckland and America/Los_Angeles
preserved the match counts.

All 17 pattern differences are visible in the comparison reports.

- Eight 12-hour overrides lose a leading zero in en-GB, de-DE, fr-FR,
  pt-BR, zh-CN, pl-PL, sv-SE and ru-RU. The en-GB instance returns
  `5:06 pm` where Chromium returns `05:06 pm`.
- Five rows differ in numeric date padding. They cover de-DE and ja-JP
  defaults and the pl-PL default, short and combined styles. For example,
  the default de-DE output is `29.02.2024` against `29.2.2024`.
- Four es-ES rows differ in hour width or combined patterns. The verbose
  case uses `a las` where Chromium uses a comma.

The other 20 differences cover named zones, zone names, long and full
time styles, h24, fractional seconds, eras, calendars, digit selection,
two-digit years, narrow text, day periods, extensions, another locale,
two dates outside the chosen range, `resolvedOptions`, `formatRange`,
`formatRangeToParts` and `Date.prototype.toLocaleDateString`. The last
still uses QuickJS's own behavior. The probe deliberately omits the
three missing methods. A matching error class on an invalid input does
not establish correct validation of every related valid option.

## Incremental cost

The pair used rustc 1.98.1 on x86_64-unknown-linux-gnu, release opt-level
3, thin LTO, one codegen unit, symbols stripped and the repository's safe
identical-code folding flag. Both include the same stdin runner, JS engine
and decimal support. Sizes are bytes.

| Measurement | Control | With datetime | Added |
| --- | ---: | ---: | ---: |
| Native .text | 1,416,718 | 1,541,838 | 125,120 |
| .rodata | 149,760 | 401,696 | 251,936 |
| .data.rel.ro | 42,880 | 122,048 | 79,168 |
| .data | 2,584 | 2,584 | 0 |
| Other file bytes | 238,962 | 319,010 | 80,048 |
| **Whole stripped file** | **1,850,904** | **2,387,176** | **536,272** |
| Whole file gzip level 9 | 901,580 | 1,060,864 | 159,284 |

The 331,104-byte initialized data delta includes compiled locale data,
tables and embedded JS. Section sizes cannot isolate CLDR alone. Other
bytes include relocations, unwind information, headers and padding.
Both ELF images depend on the same libc, libm and libgcc_s. The compressed
row is a separate measurement. This standalone pair excludes desktop
subsystems, which may already share code or data. The measured delta
cannot be added directly to an installed app budget. Broader calendars,
IANA data and full formatting support require another measurement.

A [timing diagnostic](../tests/aot/intl/timing.js) alternated order for
seven batches in one candidate realm. With de-DE long date and medium
time in UTC, median cost per call was 0.8 µs for cached format (20,000
calls per batch), 2.2 µs for parts and 5.8 µs for construction plus
format (5,000 each). Batched Date.now measurements include JS conversion
and binding costs. They measure this probe alone. Application startup and
relative performance against V8 remain separate questions.

Linux ran the tests and measurements. Cross-target release checks passed
for aarch64-apple-darwin and x86_64-pc-windows-gnu with Zig 0.17.1 as the
C compiler for rquickjs-sys. These compile checks exclude final linking
and native execution. Windows MSVC, native macOS and Windows behavior,
size and performance still require local platform runs.

## Reproduce

Run from the repo root with Python 3.10+, llvm-size, the pinned Rust
toolchain, installed JS dependencies and the pinned Playwright Chromium.
Set `LLVM_SIZE` to select a different llvm-size executable. On Windows
use the Python launcher and the local executable suffix. The binary reads
trusted local test source on stdin. It is a test tool and has no pack or
bytecode loader.

```sh
d=tests/aot/intl
p="$PWD/target/aot/gates/intl"
export CARGO_TARGET_DIR="$p/target" CARGO_BUILD_JOBS=2 TZ=UTC LANG=en_US.UTF-8
timeout 120 cargo fetch --locked --manifest-path "$d/Cargo.toml"
timeout 180 cargo test -j2 --locked --offline --release --manifest-path "$d/Cargo.toml"
timeout 180 cargo test -j2 --locked --offline --release --manifest-path "$d/Cargo.toml" --features datetime
timeout 660 python3 -B "$d/measure.py"
timeout 35 node "$d/reference.mjs" chromium
timeout 30 python3 -B "$d/compare.py" chromium
timeout 15 "$p/datetime" < "$d/timing.js" > "$p/timing.json"
# This currently exits 1 because the candidate fails compatibility.
timeout 30 python3 -B "$d/compare.py" chromium --strict
```

For additional references, run `reference.mjs node` or
`reference.mjs oxreact <V8-runtime> <shell-pack>` with Node, then pass
the same reference name to `compare.py`. The Oxreact driver requires
headless test-control support and a usable graphics adapter.
`measure.py` writes section listings, hashes, dependency license metadata
and `size.json` under the scratch directory. Each reference run writes
its own raw JSON. The comparison writes `compare-<reference>.json` with
both sides of every difference. Its default regression check requires
the reviewed case inventory, failure IDs and rejection categories.
Use `--strict` for the compatibility decision.

## Integration requirements

1. Keep the isolated experiment out of capability reporting. A complete
   binding would install beside the decimal binding during realm creation,
   with the same locale and timezone policy in documents, related realms
   and workers. Keep formatter ownership local, release it with the bound
   function and budget native allocations separately from the JS heap.
2. Implement ECMA-402 locale matching, Unicode extension handling,
   observable conversions, component matching, resolved options, ranges
   and Date methods. Resolve the padding and pattern differences with a
   data-driven matcher. Avoid locale-specific patches. Add calendar,
   numbering system, timezone and DST coverage with a defined data update
   policy, then run the relevant Test262 and pinned Chromium comparisons.
3. Pin and review ICU4X, CLDR and timezone data together on upgrades.
   The standalone Cargo metadata uses MIT, Apache-2.0, Unicode-3.0 and
   Zlib, including dual-license expressions. Recheck notices and license
   gates before any production dependency change. The control adds no
   date/time crate. The feature adds 11 packages to this resolved graph.
4. Repeat paired stripped builds with the real desktop host on each
   supported target. Include shipped data and helpers in installed and
   compressed totals. Require semantic parity, teardown checks and
   startup, interaction and memory evidence before considering promotion.
