// SPDX-License-Identifier: MIT
//! Library interface for `oxreact-cli`: HTML -> `document.bin` compilation, `.oxpak`
//! packing, appended-binary assembly, and pack inspection.

pub mod aot;
mod aot_catalog;
#[cfg(target_os = "linux")]
mod appimage;
pub mod build;
pub mod bundle;
pub mod config;
pub mod dev;
pub mod distribution;
mod dmg;
pub mod error;
pub mod html;
pub mod icon;
pub mod inspect;
pub mod installer;
pub mod journal;
pub mod native;
mod nsis;
pub mod pack;
pub mod pe_icon;
pub mod react_devtools;
pub mod replay;
mod runtime_hooks;
pub mod screenshot;
pub mod update;
