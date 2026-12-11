// SPDX-License-Identifier: MIT
//! The `layout` and `layout-all` developer overlays, as display items.
//!
//! They are built next to the page's display list but never enter it: the
//! frame carries them separately, composited over the finished scene, so they
//! cannot change hit testing, damage or the cached tiles. Each item reuses the
//! property refs of the fragment it describes, so a box scrolls, transforms
//! and clips with its element.

use oxreact_types::{NodeId, Rect, render::DebugOverlays};

use crate::{Frame, project_bounds, world_transforms};

use crate::{
    BorderSide, BorderStyle, DisplayItem, ItemId, PaintColor, Primitive, RoundedRect,
    input::{FragmentKind, MirrorRead},
    stacking::PaintFragment,
};

// Chrome's box model colours: content blue, padding green, border yellow,
// margin orange.
const CONTENT: [f32; 4] = [111.0 / 255.0, 168.0 / 255.0, 220.0 / 255.0, 0.66];
const PADDING: [f32; 4] = [147.0 / 255.0, 196.0 / 255.0, 125.0 / 255.0, 0.55];
const BORDER: [f32; 4] = [1.0, 229.0 / 255.0, 153.0 / 255.0, 0.66];
const MARGIN: [f32; 4] = [246.0 / 255.0, 178.0 / 255.0, 107.0 / 255.0, 0.66];
const OUTLINE: [f32; 4] = [0.85, 0.25, 0.85, 0.8];

#[cfg(test)]
thread_local! {
    /// Fragments `build` has looked at on this thread, for the tests.
    pub(crate) static VISITED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Item slots of the overlay list start here, away from the page's own.
const SLOT: u32 = 1 << 30;

fn boxes(kind: FragmentKind) -> bool {
    matches!(
        kind,
        FragmentKind::Box
            | FragmentKind::Replaced
            | FragmentKind::EmbeddedDocument
            | FragmentKind::Before
            | FragmentKind::After
            | FragmentKind::Marker
    )
}

fn ring(rect: Rect, widths: [f32; 4], color: [f32; 4]) -> Primitive {
    let side = |width: f32| BorderSide {
        width: width.max(0.0),
        style: BorderStyle::Solid,
        color: PaintColor::srgb(color),
        current_color: false,
    };
    let [top, right, bottom, left] = widths;
    Primitive::Border {
        shape: RoundedRect::new(rect, Default::default()),
        sides: [side(top), side(right), side(bottom), side(left)],
    }
}

fn grow(rect: Rect, [top, right, bottom, left]: [f32; 4]) -> Rect {
    Rect::new(
        rect.origin.x - left,
        rect.origin.y - top,
        (rect.size.width + left + right).max(0.0),
        (rect.size.height + top + bottom).max(0.0),
    )
}

fn shrink(rect: Rect, [top, right, bottom, left]: [f32; 4]) -> Rect {
    Rect::new(
        rect.origin.x + left,
        rect.origin.y + top,
        (rect.size.width - left - right).max(0.0),
        (rect.size.height - top - bottom).max(0.0),
    )
}

/// The element the pointer is over: the hovered fragment owner that no other
/// hovered owner has as its parent. The chain follows the mirror's event
/// parents, which cross shadow boundaries (a shadow root's child leads to the
/// root, and the root to its host); the walk skips the non-element nodes on
/// the way. Searching the fragments instead of child links is what lets it
/// find an element inside a shadow tree that its host's child links do not
/// reach.
fn deepest_hovered(fragments: &[PaintFragment<'_>], mirror: &dyn MirrorRead) -> Option<NodeId> {
    let hovered: Vec<NodeId> = fragments
        .iter()
        .map(|paint| paint.fragment.owner)
        .filter(|&owner| mirror.is_hovered(owner))
        .collect();
    let element_parent = |mut id: NodeId| {
        while let Some(parent) = mirror.parent(id) {
            if mirror.is_element(parent) {
                return Some(parent);
            }
            id = parent;
        }
        None
    };
    let parents: std::collections::BTreeSet<NodeId> = hovered
        .iter()
        .filter_map(|&id| element_parent(id))
        .collect();
    hovered.into_iter().rev().find(|id| !parents.contains(id))
}

/// Appends the overlay items for one document. `fragments` is the document's
/// prepared paint list.
pub(crate) fn build(
    mask: DebugOverlays,
    document: oxreact_types::DocumentId,
    fragments: &[PaintFragment<'_>],
    mirror: &dyn MirrorRead,
    out: &mut Vec<DisplayItem>,
) {
    // The other overlays are not display items of this list. With neither
    // layout overlay on, a full paint must not walk the fragments for them.
    if !mask.intersects(DebugOverlays::LAYOUT.union(DebugOverlays::LAYOUT_ALL)) {
        return;
    }
    let hovered = mask
        .contains(DebugOverlays::LAYOUT)
        .then(|| deepest_hovered(fragments, mirror))
        .flatten();
    let mut slot = SLOT;
    let mut push = |paint: &PaintFragment<'_>, bounds: Rect, primitive: Primitive| {
        if bounds.size.width > 0.0 && bounds.size.height > 0.0 {
            out.push(DisplayItem {
                document,
                id: ItemId(paint.fragment.id, slot),
                bounds,
                properties: paint.decoration,
                primitive,
            });
        }
        slot += 1;
    };
    for paint in fragments {
        #[cfg(test)]
        VISITED.with(|visited| visited.set(visited.get() + 1));
        let fragment = paint.fragment;
        if !boxes(fragment.kind) {
            continue;
        }
        if mask.contains(DebugOverlays::LAYOUT_ALL) {
            let rect = fragment.border_box;
            push(paint, rect, ring(rect, [1.0; 4], OUTLINE));
        }
        if hovered == Some(fragment.owner) {
            let border_box = fragment.border_box;
            let margin_box = grow(border_box, fragment.margin);
            let padding_box = shrink(border_box, fragment.border);
            let content_box = shrink(padding_box, fragment.padding);
            // Outside in, so the inner rings sit on top of nothing and the
            // four regions tile without overlapping.
            push(paint, margin_box, ring(margin_box, fragment.margin, MARGIN));
            push(paint, border_box, ring(border_box, fragment.border, BORDER));
            push(
                paint,
                padding_box,
                ring(padding_box, fragment.padding, PADDING),
            );
            push(
                paint,
                content_box,
                Primitive::RoundedRect {
                    shape: RoundedRect::new(content_box, Default::default()),
                    color: PaintColor::srgb(CONTENT),
                },
            );
        }
    }
}

/// What the render thread tells the renderer to draw for the `paint-flash`,
/// `layers`, `tiles`, `overdraw` and `atlas` overlays. Rects are in window CSS
/// pixels. The page never sees it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DebugView {
    pub mask: DebugOverlays,
    /// Rects the last frames damaged and the opacity each is drawn with, which
    /// fades to zero.
    pub flashes: Box<[(Rect, f32)]>,
    pub layers: Box<[(Rect, LayerKind)]>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LayerKind {
    /// A scroll frame's scrollport.
    Scroll,
    /// An effect group that is drawn into its own offscreen surface.
    Effect,
}

/// The scroll frames and the offscreen effect groups of a frame, projected
/// into window space with the scroll offsets and animations it currently has.
pub fn layers(frame: &Frame) -> Vec<(Rect, LayerKind)> {
    let trees = &frame.property_trees;
    let world = world_transforms(trees);
    let mut layers = Vec::new();
    // Index 0 of each tree is the window itself.
    for scroll in trees.scrolls.iter().skip(1) {
        if let Some(rect) = world
            .get(scroll.space.0 as usize)
            .and_then(|matrix| project_bounds(scroll.scrollport, *matrix))
        {
            layers.push((rect, LayerKind::Scroll));
        }
    }
    for effect in trees.effects.iter().skip(1) {
        let offscreen = effect.opacity < 1.0
            || !effect.filters.is_empty()
            || !effect.backdrop.is_empty()
            || effect.blend != crate::input::BlendMode::Normal
            || effect.isolated;
        if !offscreen {
            continue;
        }
        if let Some(rect) = world
            .get(effect.space.0 as usize)
            .and_then(|matrix| project_bounds(effect.bounds.rect, *matrix))
        {
            layers.push((rect, LayerKind::Effect));
        }
    }
    layers
}
