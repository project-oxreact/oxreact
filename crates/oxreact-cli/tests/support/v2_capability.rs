// SPDX-License-Identifier: MIT
//! runtime_hooks.rs places the v2 reader capability after its record and
//! names it through `super::v2`. The real module needs the rest of the pack
//! types, so the probes that compile runtime_hooks.rs on their own include
//! this instead; the runtime_hooks test checks these bytes against
//! oxreact_types::pack::v2::CAPABILITY.

pub const CAPABILITY: &[u8; 8] = b"OXPKv2OK";
