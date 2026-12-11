# Oxreact patches to minidumper 0.11.0

Compared with the published crates.io archive.

| File | Change |
| --- | --- |
| `Cargo.toml` | Add socket2 for macOS and Windows socket deadlines, and nix socket/uio on Linux and Android for single-syscall packet I/O. |
| `src/errors.rs` | Distinguish acknowledgement timeout and failed publication from malformed replies and other I/O errors. |
| `src/ipc.rs` | Add exact stream reading and vectored writing against an absolute expiry, bound private frame payloads to 1 MiB and remove the obsolete single-buffer server receive wrapper. Test split delivery and premature EOF. |
| `src/ipc/client.rs` | Send exact requests and validate complete acknowledgements. Linux and Windows limit sends to three seconds and publications to twelve seconds. Linux keeps an absolute deadline across EINTR and checks packet truncation. The macOS socket connection, single-flight bootstrap lookup, PID frame and registration acknowledgement share a deadline. Decode Mach publication and timeout separately, and validate ping frames. Tests cover stalled, interrupted, delayed, overlong and incomplete operations. |
| `src/ipc/mac.rs` | Use socket2 to connect the Unix stream with a timeout. |
| `src/ipc/server.rs` | Receive complete, length-checked frames. Send the actual publication result in socket and Mach replies. File creation failures invoke the publication callback so the host can publish a minimal report. Pass a 64 MiB estimate to the Linux/Android writer, which can shorten extra thread stacks before the hard ceiling, and request kernel-owned thread stops on Linux. |
| `src/lib.rs` | Add publication status decoding and the server publication callback. Preserve the previous callback through a default implementation. Test outcome decoding. |

The fork adds this inventory and omits `.cargo-ok`, `.cargo_vcs_info.json`, `CHANGELOG.md`, `Cargo.lock`, `Cargo.toml.orig`, `release.toml`.
