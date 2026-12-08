// SPDX-License-Identifier: MIT
//! Per-window scrollbar grabs and repeats, driven by presented geometry.
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use oxreact_compositor::{ScrollOffsets, ScrollbarTarget};
use oxreact_paint::{HitSnapshot, ScrollAxis, ScrollbarHit};
use oxreact_types::{
    Point,
    fragment::ScrollbarPart as Part,
    host::{Input, InputTask, PointerKind, PointerType},
};

#[derive(Clone, Copy)]
enum Action {
    Thumb { grab: f32 },
    Step { direction: f32, page: bool },
    Inert,
}

struct Capture {
    pointer: i32,
    target: ScrollbarTarget,
    action: Action,
    repeat_at: Instant,
    remainder: f32,
}

pub(crate) struct ScrollbarInput {
    scroll: Arc<ScrollOffsets>,
    capture: Option<Capture>,
    hover: Option<ScrollbarTarget>,
    point: Option<Point>,
}

fn target(hit: &ScrollbarHit<'_>) -> Option<ScrollbarTarget> {
    Some(ScrollbarTarget {
        owner: hit.node.owner,
        slot: hit.axis.map_or(2, |axis| axis as usize),
        part: hit.part?,
    })
}

fn position(axis: ScrollAxis, point: Point) -> f32 {
    match axis {
        ScrollAxis::Horizontal => point.x,
        ScrollAxis::Vertical => point.y,
    }
}

impl Action {
    fn press(hit: &ScrollbarHit<'_>, jump: bool) -> Self {
        let (Some(axis), Some(g)) = (hit.axis, &hit.geometry) else {
            return Self::Inert;
        };
        if axis.length(g.thumb) <= 0. {
            return Self::Inert;
        }
        let at = position(axis, hit.local);
        match hit.part {
            Some(Part::Thumb) => Self::Thumb {
                grab: at - axis.start(g.thumb),
            },
            Some(Part::Track) if jump => Self::Thumb {
                grab: (axis.length(g.thumb) / 2.).floor(),
            },
            Some(Part::Track) => Self::Step {
                direction: (at - axis.start(g.thumb)).signum(),
                page: true,
            },
            Some(Part::StartDecrement | Part::EndDecrement) => Self::Step {
                direction: -1.,
                page: false,
            },
            Some(Part::StartIncrement | Part::EndIncrement) => Self::Step {
                direction: 1.,
                page: false,
            },
            _ => Self::Inert,
        }
    }

    fn can_step(self, hit: &ScrollbarHit<'_>) -> bool {
        let (Self::Step { direction, page }, Some(axis), Some(g)) = (self, hit.axis, &hit.geometry)
        else {
            return false;
        };
        let [min, max] = hit.node.offset_limits()[axis as usize];
        let offset = position(axis, hit.node.initial_offset);
        let pointer = position(axis, hit.local);
        if direction > 0. {
            offset < max && (!page || pointer >= axis.start(g.thumb) + axis.length(g.thumb))
        } else {
            offset > min && (!page || pointer < axis.start(g.thumb))
        }
    }

    fn apply(self, hit: &ScrollbarHit<'_>, scroll: &ScrollOffsets) {
        let (Some(axis), Some(g)) = (hit.axis, &hit.geometry) else {
            return;
        };
        match self {
            Self::Thumb { grab } => {
                let offset =
                    g.drag_offset(position(axis, hit.local), grab.min(axis.length(g.thumb)));
                scroll.scrollbar(hit.node, axis, offset.round(), false);
            }
            Self::Step { direction, page } => {
                if self.can_step(hit) {
                    scroll.scrollbar(
                        hit.node,
                        axis,
                        direction * step_distance(hit, axis, page),
                        true,
                    );
                }
            }
            Self::Inert => {}
        }
    }
}

fn step_distance(hit: &ScrollbarHit<'_>, axis: ScrollAxis, page: bool) -> f32 {
    if page {
        (axis.length(hit.node.scrollport) * 0.875).floor().max(1.)
    } else {
        40.
    }
}

impl ScrollbarInput {
    pub(crate) fn new(scroll: Arc<ScrollOffsets>) -> Self {
        Self {
            scroll,
            capture: None,
            hover: None,
            point: None,
        }
    }

    pub(crate) fn targets(&self) -> (Option<ScrollbarTarget>, Option<ScrollbarTarget>) {
        (self.hover, self.capture.as_ref().map(|c| c.target))
    }

    /// Return whether the DOM receives this event. Chromium delivers a bar's
    /// down/up to its owner and consumes movement while the widget has capture.
    pub(crate) fn pointer(
        &mut self,
        task: &mut InputTask,
        inside: bool,
        snapshot: &HitSnapshot,
    ) -> bool {
        let Input::Pointer {
            kind,
            device: PointerType::Mouse,
            primary: true,
            id,
            css,
            button,
            buttons,
            scrollbar,
            ..
        } = &mut task.input
        else {
            return true;
        };
        let previous_hover = self.hover;
        self.point = inside.then_some(*css);
        let hit = self.point.and_then(|p| snapshot.scrollbar_at(p));
        self.hover = hit.as_ref().and_then(target);
        if *kind == PointerKind::Cancel {
            self.point = None;
            self.hover = None;
        }
        if self.capture.as_ref().is_some_and(|c| c.pointer == *id) {
            let cap = self.capture.as_mut().unwrap();
            if previous_hover != self.hover {
                cap.repeat_at = cap.repeat_at.max(task.time);
            }
            let captured = snapshot.captured_scrollbar(cap.target.owner, cap.target.slot, *css);
            if let Some(hit) = captured {
                if task.document != hit.node.owner.document {
                    task.related = oxreact_types::NodeId::NONE;
                }
                task.document = hit.node.owner.document;
                task.target = hit.target;
                *scrollbar = true;
                if *kind == PointerKind::Move {
                    if matches!(cap.action, Action::Thumb { .. }) && inside {
                        cap.action.apply(&hit, &self.scroll);
                    }
                    return false;
                }
            }
            if matches!(kind, PointerKind::Cancel) || (*kind == PointerKind::Up && *button == 0) {
                self.capture = None;
            }
            return true;
        }
        if let Some(hit) = hit
            && let Some(target) = target(&hit)
            && *kind == PointerKind::Down
            && *button == 0
            && *buttons == 1
        {
            let jump = if target.part == Part::Track {
                if cfg!(target_os = "macos") {
                    crate::scrollbars::profile().jump_on_track_click ^ task.modifiers.alt
                } else {
                    task.modifiers.shift
                }
            } else {
                false
            };
            let action = Action::press(&hit, jump);
            if target.part != Part::Thumb {
                action.apply(&hit, &self.scroll);
            }
            self.capture = Some(Capture {
                pointer: *id,
                target,
                action,
                repeat_at: task.time + Duration::from_millis(250),
                remainder: 0.,
            });
            if task.document != hit.node.owner.document {
                task.related = oxreact_types::NodeId::NONE;
            }
            task.document = hit.node.owner.document;
            task.target = hit.target;
            *scrollbar = true;
        }
        true
    }

    /// Refresh the hit after a real present, including stationary pointers
    /// under a new layer or a scrollbar removed by layout.
    pub(crate) fn presented(&mut self, snapshot: &HitSnapshot) -> bool {
        let before = self.targets();
        self.hover = self
            .point
            .and_then(|p| snapshot.scrollbar_at(p))
            .as_ref()
            .and_then(target);
        if let Some(capture) = &self.capture
            && snapshot
                .captured_scrollbar(
                    capture.target.owner,
                    capture.target.slot,
                    self.point.unwrap_or_default(),
                )
                .is_none()
        {
            self.capture = None;
        }
        before != self.targets()
    }

    pub(crate) fn repeat(&mut self, snapshot: &HitSnapshot, now: Instant) -> bool {
        let Some(cap) = self.capture.as_mut() else {
            return false;
        };
        let Action::Step { direction, page } = cap.action else {
            return false;
        };
        if self.hover != Some(cap.target) {
            return false;
        }
        let Some(hit) = self.point.and_then(|point| {
            snapshot.captured_scrollbar(cap.target.owner, cap.target.slot, point)
        }) else {
            return false;
        };
        if !cap.action.can_step(&hit) {
            return false;
        }
        if now > cap.repeat_at {
            let axis = hit.axis.expect("step has an axis");
            // After the initial delay Chromium advances twenty steps per
            // second, sampled on each frame. Carry fractional pixels so the
            // speed is independent of refresh rate.
            let elapsed = now.duration_since(cap.repeat_at).as_secs_f32();
            let distance = cap.remainder + step_distance(&hit, axis, page) * 20. * elapsed;
            let pixels = distance.round();
            cap.remainder = distance - pixels;
            let mut delta = direction * pixels;
            if page && let Some(g) = &hit.geometry {
                let edge = if direction > 0. {
                    axis.length(g.thumb)
                } else {
                    0.
                };
                let stop = g.drag_offset(position(axis, hit.local), edge);
                let remaining = stop - position(axis, hit.node.initial_offset);
                delta = direction * delta.abs().min(remaining.abs().ceil());
            }
            self.scroll.scrollbar(hit.node, axis, delta, true);
            cap.repeat_at = now;
        }
        true
    }
}
