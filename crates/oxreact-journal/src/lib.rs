// SPDX-License-Identifier: MIT
//! Version 1 journal validation and encoding for runtime flushes and packs.

#![forbid(unsafe_code)]

mod batch;
mod decoder;
mod tap;
/// UIIR shadow matching (roadmap M6). Off unless the `uiir` feature is
/// enabled and a caller opts in with [`uiir::ShadowMode::Compare`].
#[cfg(feature = "uiir")]
pub mod uiir;
mod writer;

pub use batch::{BatchError, StringTable, StringTableError, Utf16};
#[cfg(feature = "uiir")]
pub use decoder::DecoderSnapshot;
pub use decoder::{Atom, BatchDecoder, DecodedBatch, JournalError, RecordError};
pub use tap::{
    Asset, Batch as TapBatch, Event as TapEvent, Frame as TapFrame, Header as TapHeader,
    JournalTap, Media as TapMedia, Scroll as TapScroll, TAP_MAGIC, TAP_VERSION, TapError,
    TapReader, TapRecorder, TapWriter, flags as tap_flags,
};
pub use writer::{BatchWriter, Operand, WriteError};
