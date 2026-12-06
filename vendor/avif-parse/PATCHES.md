<!-- SPDX-License-Identifier: MIT -->
# Vendored avif-parse

This directory starts from the unmodified `avif-parse` 2.1.0 crate published
on crates.io, with checksum
`048e72663e14be27bfd8a9e01e8a0bf27610511ffd5f74c7955f4e4847ce2530`.
It comes from the published source at upstream commit
`73f524130ff0664ab5ab3e0714acec25e6a07059`
(`https://github.com/kornelski/avif-parse`), and remains under the MPL-2.0
licence in `LICENSE`.

The workspace patches it in through `[patch.crates-io]`. The files here stay
under MPL-2.0 and in their original place; each local change is recorded
below.

## Local patches

Each patch replaces an assertion reachable from a malformed container with an
error return, so `read_avif` fails instead of panicking on untrusted input.

### `check_parser_state`: drop the redundant debug assertion

In `src/lib.rs`, `check_parser_state` already returns
`Error::InvalidData("unread box content or bad parser sync")` whenever bytes
remain. The `debug_assert_eq!(0, limit, ...)` fired before that return in
debug builds for corrupt boxes; remove it so the error is returned in every
profile.

### `read_box_header`: reject an offset past the box size

In `src/lib.rs`, replace `assert!(offset <= size)` with
`Error::InvalidData("box header offset past its size")`. A corrupt `uuid` box
can make the computed header offset exceed the declared size.

### `skip_box_content`: reject a size that disagrees with the content

In `src/lib.rs`, replace `assert_eq!(to_skip, src.bytes_left())` with
`Error::InvalidData("box size does not match its content")`. A corrupt box
size must not panic the scanner.

### `pixi`: accept an over-long channel list without an assertion

In `src/lib.rs`, remove `debug_assert_eq!(num_channels, channels.len())`. A
`pixi` box can declare more than the 16 channels the parser stores; reading
the storable prefix and letting `check_parser_state` reject the remainder is
enough, and debug builds no longer panic.

### Bit reader errors are errors, not a bug assertion

In `src/lib.rs`, remove the `debug_assert!` in
`From<bitreader::BitReaderError>` that expected `TooManyBitsForType` never to
occur. Corrupt streams reach it, and returning `InvalidData("truncated bits")`
is the intended behaviour.
