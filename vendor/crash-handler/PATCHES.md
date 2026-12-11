# Oxreact patches to crash-handler 0.8.1

Compared with the published crates.io archive.

| File | Change |
| --- | --- |
| `Cargo.toml` | Enable rustix thread operations on Linux and Android and register the standalone macOS port-lifecycle test. |
| `src/linux.rs` | Expose attachment with an initial positive helper PID and reject values that would sign-extend to a ptrace sentinel. Route subsequent ptracer updates and simulated delivery through the registration gate. |
| `src/linux/state.rs` | Publish the owner TID before taking the handler mutex, use a futex for other owners and clear ownership after unlocking. Reentry by the owner follows the default disposition. Publish the configured ptracer with its callback. Save the previous alternate stack and the entire guarded allocation, and restore it on the installing thread. Include the same-owner admission test. |
| `src/mac.rs` | Use the ordinary registration teardown entry point on drop and explicit detach. |
| `src/mac/state.rs` | Keep the callback on its exception thread. Restore the old registration before releasing the slot and joining the retiring thread. Use nonblocking admission for simulated exceptions and SIGABRT, send a valid shutdown message, and forward fatal kernel exceptions after capture. Destroy the owned exception port and release previous-port send references. Test transition fallback. |
| `src/windows/state.rs` | Gate SEH, CRT and simulated dispatch while installing or removing filters. Serialize callbacks and let nested dispatch on the same thread take its native fallback, including during temporary filter changes. Test admission under registration and during reentry. |
| `tests/foreign_task.rs` | Reuse the port enumeration and recording callback shared with the lifecycle test. |
| `tests/mac_ports.rs` | Check a warmed-up task has the same number of Mach port names after 32 install/drop cycles. |
| `tests/mach_port_probe.rs` | Shared test helpers extracted from the upstream foreign-task test to inspect port names and dead rights in the current task. |

The fork adds this inventory and omits `.cargo-ok`, `.cargo_vcs_info.json`, `CHANGELOG.md`, `Cargo.lock`, `Cargo.toml.orig`, `release.toml`.
