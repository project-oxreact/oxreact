# Oxreact patches to crash-context 0.8.1

Compared with the published crates.io archive.

| File | Change |
| --- | --- |
| `src/mac/ipc.rs` | Give publication acknowledgements a distinct ID and check the exact inline size and descriptor flags. Pair each bootstrap and service send reference with a release, and destroy the locally allocated acknowledgement receive right, including on partial setup. Test malformed envelopes and 32 client attachment cycles. |

The fork adds this inventory and omits `.cargo-ok`, `.cargo_vcs_info.json`, `CHANGELOG.md`, `Cargo.lock`, `Cargo.toml.orig`, `release.toml`.
