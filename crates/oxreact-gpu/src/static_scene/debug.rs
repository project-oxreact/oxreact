// SPDX-License-Identifier: MIT
//! Developer overlays drawn over the finished scene.
//!
//! They are display items like any other, so they go through the ordinary
//! raster path into a transparent target that is then composited the way the
//! drag image is. The retained tiles never see them.

use std::sync::Arc;

use oxreact_paint::{
    BorderSide, BorderStyle, CommittedFrame, DisplayItem, Frame, ItemId, LayerKind, PaintColor,
    Primitive, PropertyRefs, RoundedRect,
};
use oxreact_types::{Rect, fragment::FragmentId, render::DebugOverlays};

use super::tiles::{PixelRect, TILE_SIZE};

/// What a tile did this frame, for the `tiles` overlay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TileMark {
    Rasterized,
    Shifted,
}

const TILE_LINE: [f32; 4] = [0.45, 0.45, 0.45, 0.85];
const RASTERIZED: [f32; 4] = [1.0, 0.0, 0.0, 0.25];
const SHIFTED: [f32; 4] = [1.0, 0.85, 0.0, 0.25];
const SCROLL_LAYER: [f32; 4] = [0.15, 0.4, 1.0, 0.9];
const EFFECT_LAYER: [f32; 4] = [0.6, 0.2, 0.9, 0.9];
const FLASH: [f32; 3] = [1.0, 0.0, 0.0];
const ATLAS_TRACK: [f32; 4] = [0.1, 0.1, 0.1, 0.9];
const ATLAS_USED: [f32; 4] = [0.2, 0.75, 0.3, 1.0];
const ATLAS_FULL: [f32; 4] = [0.9, 0.2, 0.2, 1.0];

/// Item slots of the synthetic list, away from the page's.
const SLOT: u32 = 1 << 29;

fn fill(rect: Rect, color: [f32; 4]) -> Primitive {
    Primitive::RoundedRect {
        shape: RoundedRect::new(rect, Default::default()),
        color: PaintColor::srgb(color),
    }
}

fn outline(rect: Rect, width: f32, color: [f32; 4]) -> Primitive {
    let side = BorderSide {
        width,
        style: BorderStyle::Solid,
        color: PaintColor::srgb(color),
        current_color: false,
    };
    Primitive::Border {
        shape: RoundedRect::new(rect, Default::default()),
        sides: [side; 4],
    }
}

/// The overlay items that are not part of the page's layout: flashes, layer
/// rects and the tile grid. Rects are window CSS pixels.
pub(super) fn synthetic_items(
    frame: &CommittedFrame,
    tiles: &[(PixelRect, TileMark)],
    atlas: &[super::atlas::Panel],
) -> Vec<DisplayItem> {
    let Some(view) = frame.debug.as_deref() else {
        return Vec::new();
    };
    let scale = frame.viewport.scale as f32;
    let mut items = Vec::new();
    let mut push = |rect: Rect, primitive: Primitive| {
        if rect.size.width > 0.0 && rect.size.height > 0.0 {
            items.push(DisplayItem {
                document: oxreact_types::DocumentId::ROOT,
                id: ItemId(FragmentId(0), SLOT + items.len() as u32),
                bounds: rect,
                properties: PropertyRefs::default(),
                primitive,
            });
        }
    };
    if view.mask.contains(DebugOverlays::TILES) {
        for (area, mark) in tiles {
            let rect = Rect::new(
                area[0] as f32 / scale,
                area[1] as f32 / scale,
                area[2] as f32 / scale,
                area[3] as f32 / scale,
            );
            let color = match mark {
                TileMark::Rasterized => RASTERIZED,
                TileMark::Shifted => SHIFTED,
            };
            push(rect, fill(rect, color));
        }
        let [width, height] = frame.viewport.device;
        let line = 1.0 / scale;
        for x in (TILE_SIZE..width).step_by(TILE_SIZE as usize) {
            let rect = Rect::new(x as f32 / scale, 0.0, line, height as f32 / scale);
            push(rect, fill(rect, TILE_LINE));
        }
        for y in (TILE_SIZE..height).step_by(TILE_SIZE as usize) {
            let rect = Rect::new(0.0, y as f32 / scale, width as f32 / scale, line);
            push(rect, fill(rect, TILE_LINE));
        }
    }
    for panel in atlas {
        let css = |area: PixelRect| {
            Rect::new(
                area[0] as f32 / scale,
                area[1] as f32 / scale,
                area[2] as f32 / scale,
                area[3] as f32 / scale,
            )
        };
        let track = css(panel.bar);
        push(track, fill(track, ATLAS_TRACK));
        let used = Rect::new(
            track.origin.x,
            track.origin.y,
            track.size.width * panel.used,
            track.size.height,
        );
        push(
            used,
            fill(
                used,
                if panel.used > 0.9 {
                    ATLAS_FULL
                } else {
                    ATLAS_USED
                },
            ),
        );
    }
    for (rect, alpha) in view.flashes.iter() {
        if *alpha > 0.0 {
            push(*rect, fill(*rect, [FLASH[0], FLASH[1], FLASH[2], *alpha]));
        }
    }
    for (rect, kind) in view.layers.iter() {
        let color = match kind {
            LayerKind::Scroll => SCROLL_LAYER,
            LayerKind::Effect => EFFECT_LAYER,
        };
        push(*rect, outline(*rect, 2.0, color));
    }
    items
}

/// The display lists to draw, each with the frame's property trees: the
/// page-space `layout` items and the window-space synthetic ones.
pub(super) fn lists(
    frame: &CommittedFrame,
    tiles: &[(PixelRect, TileMark)],
    atlas: &[super::atlas::Panel],
) -> Vec<CommittedFrame> {
    let mut lists = Vec::new();
    // The items are what the last paint produced. The render thread's view
    // holds the mask as it is now, and a document that is paused cannot
    // paint a frame without them, so the frame alone cannot say they are off.
    let layout = frame.debug.as_deref().is_some_and(|view| {
        view.mask
            .intersects(DebugOverlays::LAYOUT.union(DebugOverlays::LAYOUT_ALL))
    });
    let page = frame
        .frame
        .overlay_items
        .clone()
        .filter(|items| layout && !items.is_empty());
    let synthetic = synthetic_items(frame, tiles, atlas);
    let synthetic = (!synthetic.is_empty()).then(|| Arc::new(synthetic));
    for items in [page, synthetic].into_iter().flatten() {
        lists.push(CommittedFrame {
            id: frame.id,
            viewport: frame.viewport,
            frame: Frame {
                focus: frame.frame.focus,
                display_list: items,
                property_trees: frame.frame.property_trees.clone(),
                hit_test: Default::default(),
                resource_updates: frame.frame.resource_updates,
                damage: oxreact_paint::Damage::Full,
                ime_area: None,
                overlay_items: None,
            },
            publication: None,
            drag_overlay: None,
            debug: None,
        });
    }
    lists
}

#[cfg(test)]
mod tests {
    use oxreact_types::{Size, render::FrameId};

    use super::*;

    fn outline_item() -> DisplayItem {
        let rect = Rect::new(10.0, 10.0, 40.0, 30.0);
        DisplayItem {
            document: oxreact_types::DocumentId::ROOT,
            id: ItemId(FragmentId(2), 1 << 30),
            bounds: rect,
            properties: PropertyRefs::default(),
            primitive: outline(rect, 1.0, [1.0; 4]),
        }
    }

    /// A committed frame as the last paint left it, carrying a layout
    /// overlay item, with the render thread's live view of the mask.
    fn frame(live: Option<DebugOverlays>) -> CommittedFrame {
        CommittedFrame {
            id: FrameId(1),
            viewport: oxreact_types::render::Viewport {
                css: Size {
                    width: 100.0,
                    height: 100.0,
                },
                device: [100, 100],
                scale: 1.0,
                epoch: 1,
            },
            frame: Frame {
                focus: Default::default(),
                display_list: Default::default(),
                property_trees: oxreact_paint::PropertyTrees {
                    transforms: Arc::from(Vec::new()),
                    clips: Arc::from(Vec::new()),
                    effects: Arc::from(Vec::new()),
                    scrolls: Box::default(),
                    animations: Arc::from(Vec::new()),
                },
                hit_test: Default::default(),
                resource_updates: Default::default(),
                damage: oxreact_paint::Damage::Full,
                ime_area: None,
                overlay_items: Some(Arc::new(vec![outline_item()])),
            },
            publication: None,
            drag_overlay: None,
            debug: live.map(|mask| {
                Arc::new(oxreact_paint::DebugView {
                    mask,
                    ..Default::default()
                })
            }),
        }
    }

    #[test]
    fn layout_items_of_the_last_paint_are_drawn_only_while_a_layout_overlay_is_on() {
        // The mask was cleared while the document could not paint: the frame
        // still has the items, the live view has no mask.
        assert!(lists(&frame(None), &[], &[]).is_empty());
        // Another overlay on, layout off: still none of the page's items.
        assert!(lists(&frame(Some(DebugOverlays::TILES)), &[], &[]).is_empty());
        for layout in [DebugOverlays::LAYOUT, DebugOverlays::LAYOUT_ALL] {
            let drawn = lists(&frame(Some(layout)), &[], &[]);
            assert_eq!(drawn.len(), 1, "{layout:?}");
            assert_eq!(drawn[0].frame.display_list.len(), 1);
        }
    }
}
