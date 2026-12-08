// SPDX-License-Identifier: MIT
//! When a window's render thread gives GPU memory back.
//!
//! A window that has drawn nothing for a while keeps its tile cache and Vello's
//! pooled buffers, which are the largest GPU allocations after the document's
//! own bitmaps. The render thread measures its own idleness: the time since it
//! last drew the scene. Frame ticks do not count, since an app can keep a rAF
//! loop running that changes nothing on screen.
//! A window the system reports hidden or occluded gives the tiles back at once
//! and Vello after a short wait, since nothing can be seen to need them.

use std::time::{Duration, Instant};

use oxreact_gpu::Trim;
use oxreact_types::host::WindowVisibility;

/// Nothing drawn for this long before the renderer is trimmed. Dropping Vello
/// costs a pipeline compile on the next vector draw, so the delay is long.
pub(crate) const IDLE_TRIM_DELAY: Duration = Duration::from_secs(60);

/// How long a hidden or occluded window waits before Vello is dropped. Short
/// enough to matter, long enough that switching away and straight back costs
/// nothing.
pub(crate) const HIDDEN_TRIM_DELAY: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub(crate) struct IdleTrim {
    delay: Duration,
    hidden_delay: Duration,
    last_activity: Instant,
    /// When the window stopped being visible, while it is not.
    hidden_since: Option<Instant>,
    trimmed: bool,
}

impl IdleTrim {
    pub(crate) fn new(now: Instant) -> Self {
        Self::with_delay(now, IDLE_TRIM_DELAY)
    }

    fn with_delay(now: Instant, delay: Duration) -> Self {
        Self {
            delay,
            hidden_delay: HIDDEN_TRIM_DELAY.min(delay),
            last_activity: now,
            hidden_since: None,
            trimmed: false,
        }
    }

    /// The window's visibility changed. Returns what to give back at once:
    /// the tiles, on the change from visible to hidden or occluded.
    pub(crate) fn visibility(
        &mut self,
        now: Instant,
        visibility: WindowVisibility,
    ) -> Option<Trim> {
        match visibility {
            WindowVisibility::Visible => {
                self.hidden_since = None;
                self.activity(now);
                None
            }
            WindowVisibility::Hidden | WindowVisibility::Occluded => {
                if self.hidden_since.is_some() {
                    return None;
                }
                self.hidden_since = Some(now);
                Some(Trim::Tiles)
            }
        }
    }

    /// The render thread handled a frame tick. Only one that drew the scene
    /// again counts as activity.
    pub(crate) fn frame(&mut self, now: Instant, drew: bool) {
        if drew {
            self.activity(now);
        }
    }

    fn activity(&mut self, now: Instant) {
        self.last_activity = now;
        self.trimmed = false;
    }

    /// When the thread must wake to trim, or `None` once it has trimmed and
    /// nothing has happened since.
    pub(crate) fn deadline(&self) -> Option<Instant> {
        let idle = self.last_activity + self.delay;
        (!self.trimmed).then(|| {
            self.hidden_since
                .map_or(idle, |since| idle.min(since + self.hidden_delay))
        })
    }

    /// Whether to trim now. Reports true once per idle period.
    pub(crate) fn due(&mut self, now: Instant) -> bool {
        if self.deadline().is_some_and(|deadline| now >= deadline) {
            self.trimmed = true;
            true
        } else {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(start: Instant, seconds: u64) -> Instant {
        start + Duration::from_secs(seconds)
    }

    #[test]
    fn trims_once_after_the_delay_and_not_again_while_idle() {
        let start = Instant::now();
        let mut idle = IdleTrim::with_delay(start, Duration::from_secs(60));
        assert_eq!(idle.deadline(), Some(at(start, 60)));
        assert!(!idle.due(at(start, 59)));
        assert!(idle.due(at(start, 60)));
        assert_eq!(idle.deadline(), None);
        assert!(!idle.due(at(start, 600)));
    }

    #[test]
    fn a_window_that_turns_hidden_gives_tiles_now_and_vello_soon() {
        let start = Instant::now();
        let mut idle = IdleTrim::with_delay(start, Duration::from_secs(60));
        idle.activity(at(start, 10));
        assert_eq!(
            idle.visibility(at(start, 20), WindowVisibility::Occluded),
            Some(Trim::Tiles)
        );
        // Becoming hidden as well changes nothing.
        assert_eq!(
            idle.visibility(at(start, 22), WindowVisibility::Hidden),
            None
        );
        assert_eq!(idle.deadline(), Some(at(start, 25)));
        assert!(!idle.due(at(start, 24)));
        assert!(idle.due(at(start, 25)));
        assert_eq!(idle.deadline(), None);
    }

    #[test]
    fn showing_the_window_again_cancels_the_pending_trim_and_restarts_the_idle_clock() {
        let start = Instant::now();
        let mut idle = IdleTrim::with_delay(start, Duration::from_secs(60));
        idle.visibility(at(start, 20), WindowVisibility::Hidden);
        assert_eq!(
            idle.visibility(at(start, 23), WindowVisibility::Visible),
            None
        );
        assert_eq!(idle.deadline(), Some(at(start, 83)));
        assert!(!idle.due(at(start, 30)));
        // The next hide starts its own wait.
        assert_eq!(
            idle.visibility(at(start, 40), WindowVisibility::Occluded),
            Some(Trim::Tiles)
        );
        assert_eq!(idle.deadline(), Some(at(start, 45)));
    }

    #[test]
    fn a_drawn_frame_postpones_the_trim_and_rearms_it() {
        let start = Instant::now();
        let mut idle = IdleTrim::with_delay(start, Duration::from_secs(60));
        idle.activity(at(start, 50));
        assert!(!idle.due(at(start, 100)));
        assert_eq!(idle.deadline(), Some(at(start, 110)));
        assert!(idle.due(at(start, 110)));
        idle.activity(at(start, 200));
        assert_eq!(idle.deadline(), Some(at(start, 260)));
        assert!(idle.due(at(start, 261)));
    }

    #[test]
    fn ticks_that_draw_nothing_do_not_postpone_the_trim() {
        let start = Instant::now();
        let mut trim = IdleTrim::new(start);
        for second in 1..60 {
            trim.frame(at(start, second), false);
            assert!(!trim.due(at(start, second)));
        }
        assert!(trim.due(at(start, 60)));
        // Nor do they arm it again.
        trim.frame(at(start, 61), false);
        assert_eq!(trim.deadline(), None);
    }
}
