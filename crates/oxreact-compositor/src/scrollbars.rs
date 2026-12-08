// SPDX-License-Identifier: MIT
use std::{collections::BTreeMap, time::Instant};

use oxreact_paint::{AnimationSample, ScrollNode};
use oxreact_types::{
    DocumentNode,
    fragment::{ScrollbarPart, ScrollbarPartState},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScrollbarTarget {
    pub owner: DocumentNode,
    /// Horizontal, vertical, or corner, in paint slot order.
    pub slot: usize,
    pub part: ScrollbarPart,
}

#[derive(Debug)]
struct Overlay {
    offset: f32,
    last_visible: Option<Instant>,
    last_sample: Instant,
    expansion: f32,
    engaged: bool,
}

#[derive(Debug, Default)]
pub(crate) struct Scrollbars {
    overlays: BTreeMap<(DocumentNode, usize), Overlay>,
    pub(crate) hover: Option<ScrollbarTarget>,
    pub(crate) pressed: Option<ScrollbarTarget>,
}

impl Scrollbars {
    pub(crate) fn sample(&mut self, nodes: &mut [ScrollNode], now: Instant) -> AnimationSample {
        let mut sample = AnimationSample::default();
        self.overlays.retain(|(owner, _), _| {
            nodes
                .iter()
                .any(|n| n.overlay_scrollbars && n.owner == *owner)
        });
        for node in nodes.iter_mut().skip(1) {
            let target = self
                .pressed
                .or(self.hover)
                .filter(|t| t.owner == node.owner);
            for (slot, current) in node.scrollbar_interaction.iter_mut().enumerate() {
                let target = target.filter(|t| t.slot == slot);
                let mut next = oxreact_paint::ScrollbarInteraction::default();
                if node.overlay_scrollbars && slot < 2 {
                    let offset = [node.initial_offset.x, node.initial_offset.y][slot];
                    let overlay = self.overlays.entry((node.owner, slot)).or_insert(Overlay {
                        offset: 0.,
                        last_visible: None,
                        last_sample: now,
                        expansion: 0.,
                        engaged: false,
                    });
                    let engaged = target.is_some();
                    if overlay.offset != offset || engaged || overlay.engaged {
                        overlay.last_visible = Some(now);
                    }
                    let elapsed = now
                        .saturating_duration_since(overlay.last_sample)
                        .as_secs_f32();
                    overlay.offset = offset;
                    overlay.last_sample = now;
                    let goal = if engaged { 1. } else { 0. };
                    if overlay.engaged == engaged {
                        overlay.expansion +=
                            (goal - overlay.expansion).clamp(-elapsed / 0.12, elapsed / 0.12);
                    }
                    overlay.engaged = engaged;
                    next.expansion = overlay.expansion;
                    next.overlay_opacity = overlay.last_visible.map_or(0., |last| {
                        let age = now.saturating_duration_since(last).as_secs_f32();
                        (1. - (age - 0.5) / 0.25).clamp(0., 1.)
                    });
                    sample.running |=
                        overlay.expansion != goal || (next.overlay_opacity > 0. && !engaged);
                }
                if let Some(target) = target {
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
