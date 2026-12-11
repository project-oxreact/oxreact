// SPDX-License-Identifier: MIT
//! Document-thread CSS paint and CPU hit testing.

pub mod display_items;

mod animation;
mod damage;
mod debug_overlay;
mod drag_image;
mod frame;
mod gradient;
mod hit;
mod properties;
mod scrollbar;
mod shared;
mod stacking;

mod input;

#[cfg(test)]
mod tests;

pub use animation::{AnimationSample, AnimationTarget};
pub use damage::{frame_damage, project_bounds};
pub use debug_overlay::{DebugView, LayerKind, layers};
pub use drag_image::{
    DRAG_IMAGE_ALPHA, DragImage, DragOverlay, build_drag_image, build_drag_image_clipped,
};
pub use frame::*;
pub use gradient::resolve_gradient;
pub use hit::*;
pub use properties::*;
pub use scrollbar::{
    Scrollbar, ScrollbarArrow, ScrollbarGeometry, ScrollbarInteraction, ScrollbarMark,
};
pub use shared::{
    SelectionPaint, build_frame, build_frame_for_document, build_hit_test,
    build_hit_test_for_document, build_window_frame, build_window_frame_with_overlays,
    resolve_length, resolve_position,
};
