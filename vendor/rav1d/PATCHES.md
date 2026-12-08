<!-- SPDX-License-Identifier: MIT -->
# Vendored rav1d

This directory contains the unmodified `rav1d` 1.1.0 crate published on
crates.io, with checksum
`1932f060d5e7bd49dc9f8b272c1dc5e9ce0ffe141c28be900265d3989b36c9ed`.
It comes from the published source at upstream commit
`782dab2135ea64a057c097088a13eb8ed3cc3320`
(`https://github.com/memorysafety/rav1d`), and remains under the
BSD-2-Clause licence in `COPYING`.

The workspace patches it in through `[patch.crates-io]`, builds it without
the `asm` feature, and keeps every call to its C ABI in the private `ffi`
module of `crates/oxreact-assets/src/avif.rs`.

## Local patches

Each patch below turns a panic reachable from corrupt input into an error
return, and names the upstream commit it is ported from.

### `frame_hdr` may be `None` after `rav1d_decode_frame_exit`

Ported from upstream `6c6f4637` ("frame_hdr may be None after
rav1d_decode_frame_exit"). In `src/decode.rs`, `on_error` unwrapped
`f.frame_hdr` while handling a decode error; a corrupt frame can reach that
path with no frame header, and the panic crossed the `extern "C"` entry point
and aborted the process. Use `is_some_and` so the same condition is skipped
instead.

### Fix ITU-T T.35 `payload_size` underflow

Ported from upstream `9d78516f` ("Fix ITUT T.35 payload_size underflow"),
which closes upstream issue #1476. In `src/obu.rs`, `payload_size` was a
`usize`; subtracting the trailing bits and the country-code fields could
underflow, and the following index used the wrapped value. Use `isize`, as
dav1d does, and index only after the `payload_size <= 0` check.


