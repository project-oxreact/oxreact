// SPDX-License-Identifier: MIT

use std::collections::BTreeMap;

use oxreact_types::render::FrameRequest;

#[derive(Default)]
pub(super) struct IdleFrame {
    pub demand: u8,
    pub wheel_scrolled: bool,
    pub input_pending: bool,
    pub scrolled: bool,
    pub boundary_updated: bool,
    pub animating: bool,
    pub scene_changed: bool,
}

impl IdleFrame {
    pub fn needs_tick(&self) -> bool {
        self.wheel_scrolled || self.scrolled || self.boundary_updated || self.animating
    }
}

#[derive(Default)]
pub(super) struct IdleWait {
    pub consecutive: u32,
    best: u32,
    frames: u32,
    resets: u32,
    reasons: BTreeMap<&'static str, u32>,
    blinks: u32,
    scenes_changed: u32,
}

impl IdleWait {
    pub fn observe(&mut self, frame: IdleFrame) {
        self.frames += 1;
        self.blinks += u32::from(frame.demand & FrameRequest::CaretBlink as u8 != 0);
        self.scenes_changed += u32::from(frame.scene_changed);
        if !frame.needs_tick()
            && !frame.input_pending
            && frame.demand & !(FrameRequest::CaretBlink as u8) == 0
        {
            self.consecutive += 1;
            self.best = self.best.max(self.consecutive);
            return;
        }

        self.consecutive = 0;
        self.resets += 1;
        for (name, reason) in [
            ("document.other", FrameRequest::Work),
            ("document.observer", FrameRequest::Observer),
            ("document.invalidation", FrameRequest::Invalidation),
            ("document.scroll", FrameRequest::Scroll),
            ("document.animation", FrameRequest::Animation),
            ("document.rAF", FrameRequest::AnimationFrame),
            ("document.mutation", FrameRequest::Mutation),
        ] {
            if frame.demand & reason as u8 != 0 {
                *self.reasons.entry(name).or_default() += 1;
            }
        }
        for (name, active) in [
            ("wheelScrolled", frame.wheel_scrolled),
            ("inputPending", frame.input_pending),
            ("scrolled", frame.scrolled),
            ("boundaryUpdated", frame.boundary_updated),
            ("animating", frame.animating),
        ] {
            if active {
                *self.reasons.entry(name).or_default() += 1;
            }
        }
    }

    pub fn timeout(&self, goal: u32) -> String {
        format!(
            "timed out waiting for idle frames (best {}/{goal} consecutive, frames={}, resets={}, reset reasons={:?}, caretBlinkFrames={}, changedSceneFrames={})",
            self.best, self.frames, self.resets, self.reasons, self.blinks, self.scenes_changed
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn idle_timeout_counts_overlapping_reasons_and_blink_only_frames() {
        let mut wait = IdleWait::default();
        wait.observe(IdleFrame {
            demand: FrameRequest::CaretBlink as u8,
            scene_changed: true,
            ..Default::default()
        });
        assert_eq!(wait.consecutive, 1);
        wait.observe(IdleFrame {
            demand: FrameRequest::AnimationFrame as u8,
            input_pending: true,
            ..Default::default()
        });
        assert_eq!(wait.consecutive, 0);
        assert_eq!(
            wait.timeout(3),
            r#"timed out waiting for idle frames (best 1/3 consecutive, frames=2, resets=1, reset reasons={"document.rAF": 1, "inputPending": 1}, caretBlinkFrames=1, changedSceneFrames=1)"#
        );
    }
}
