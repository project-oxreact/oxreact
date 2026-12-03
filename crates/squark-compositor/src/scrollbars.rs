// SPDX-License-Identifier: MIT
use std::{collections::BTreeMap, time::Instant};

use squark_paint::{AnimationSample, ScrollNode};
use squark_types::{
    NodeId, Point,
    fragment::{ScrollbarPart, ScrollbarPartState},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScrollbarTarget {
    pub owner: NodeId,
    /// Horizontal, vertical, or corner, in paint slot order.
    pub slot: usize,
    pub part: ScrollbarPart,
}

#[derive(Debug)]
struct Overlay {
    offset: Point,
    last_visible: Option<Instant>,
    last_sample: Instant,
    expansion: f32,
    engaged: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Scrollbars {
    overlays: BTreeMap<NodeId, Overlay>,
    pub(crate) hover: Option<ScrollbarTarget>,
    pub(crate) pressed: Option<ScrollbarTarget>,
}

impl Scrollbars {
    pub(crate) fn sample(&mut self, nodes: &mut [ScrollNode], now: Instant) -> AnimationSample {
        let mut sample = AnimationSample::default();
        self.overlays.retain(|owner, _| {
            nodes
                .iter()
                .any(|n| n.overlay_scrollbars && n.owner == *owner)
        });
        for node in nodes.iter_mut().skip(1) {
            let target = self
                .pressed
                .or(self.hover)
                .filter(|t| t.owner == node.owner);
            let (opacity, expansion) = if node.overlay_scrollbars {
                let overlay = self.overlays.entry(node.owner).or_insert(Overlay {
                    offset: Point::default(),
                    last_visible: None,
                    last_sample: now,
                    expansion: 0.,
                    engaged: false,
                });
                if overlay.offset != node.initial_offset || target.is_some() || overlay.engaged {
                    overlay.last_visible = Some(now);
                }
                overlay.engaged = target.is_some();
                overlay.offset = node.initial_offset;
                let elapsed = now
                    .saturating_duration_since(overlay.last_sample)
                    .as_secs_f32();
                overlay.last_sample = now;
                let goal = if target.is_some() { 1.0 } else { 0.0 };
                overlay.expansion +=
                    (goal - overlay.expansion).clamp(-elapsed / 0.12, elapsed / 0.12);
                let opacity = overlay.last_visible.map_or(0., |last| {
                    let age = now.saturating_duration_since(last).as_secs_f32();
                    (1. - (age - 0.5) / 0.25).clamp(0., 1.)
                });
                sample.running |= overlay.expansion != goal || (opacity > 0. && target.is_none());
                (opacity, overlay.expansion)
            } else {
                (0., 0.)
            };
            for (slot, current) in node.scrollbar_interaction.iter_mut().enumerate() {
                let mut next = squark_paint::ScrollbarInteraction {
                    overlay_opacity: opacity,
                    expansion,
                    ..Default::default()
                };
                if let Some(target) = target.filter(|t| t.slot == slot) {
                    next.part = Some(target.part);
                    next.state = if self.pressed == Some(target) {
                        ScrollbarPartState::Pressed
                    } else {
                        ScrollbarPartState::Hover
                    };
                }
                sample.changed |= *current != next;
                *current = next;
            }
        }
        sample
    }
}
