// SPDX-License-Identifier: MIT
//! The VM-free native host (feature `native`): a compiled root rendered by
//! Oxreact's shared style, layout, paint, compositor and GPU crates, with a
//! native input controller in place of the JavaScript DOM's. Nothing here
//! links a JavaScript engine, React or @oxreact/dom.

pub mod headless;
pub mod host;
pub mod scene;
pub mod ua;
pub mod window;

pub use host::{PROGRAM_PATH, RootHost, pack_program};
