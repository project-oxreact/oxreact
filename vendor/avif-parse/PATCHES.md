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
