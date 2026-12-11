# Oxreact patches to minidump-writer 0.13.0

Compared with the published crates.io archive.

| File | Change |
| --- | --- |
| `Cargo.toml` | Add nix ptrace and signal support on Linux. |
| `src/dir_section.rs` | Check the sticky serialization error before flushing a stream. |
| `src/linux/minidump_writer/mod.rs` | Omit LinuxCmdLine and LinuxEnviron from collection. Offer kernel-owned stops using PTRACE_SEIZE and PTRACE_INTERRUPT, keep a supplied request thread running, and resume only threads held by this mode. Suspend the enumerated threads before reading mappings. Stream optional files in 8 KiB pieces with rollback on read errors and propagate the final budget check. |
| `src/linux/minidump_writer/thread_list_stream.rs` | Read stack data into the bounded output, retaining only its readable prefix. Roll back skipped stacks and sanitize in place. |
| `src/linux/process_inspection/mod.rs` | Bound each procfs reader, including inputs used by parsers before serialization. |
| `src/mac/streams/thread_list.rs` | Reserve the final range before reading a stack and copy Mach data in 64 KiB pieces. Roll back unreadable stacks and propagate allocation failure. |
| `src/mac/task_dumper.rs` | Check typed read lengths and reserve the destination fallibly before requesting Mach memory. |
| `src/mem_writer.rs` | Enforce a sticky 64 MiB serialization ceiling, check arithmetic and reserve growth fallibly. Provide bounded stack/output ranges and rollback. Test over-budget output and a short readable prefix inside a large mapping. |
| `tests/linux_minidump_writer.rs` | Require both dedicated private streams to be absent in the two dump round trips. Test tracer death without destructors and verify the request thread stays live during capture. |

The fork adds this inventory and omits `.cargo-ok`, `.cargo/android-runner.sh`, `.cargo/config.toml`, `.cargo_vcs_info.json`, `.github/CODEOWNERS`, `.github/workflows/audit.yml`, `.github/workflows/ci.yml`, `.gitignore`, `CHANGELOG.md`, `Cargo.lock`, `Cargo.toml.orig`, `deny.toml`, `release.toml`.
