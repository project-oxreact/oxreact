// SPDX-License-Identifier: MIT
//! When a window's render thread gives GPU memory back.
//!
//! A window that has drawn nothing for a while keeps its tile cache and Vello's
//! pooled buffers, which are the largest GPU allocations after the document's
//! own bitmaps. The render thread measures its own idleness: the time since it
//! last processed a frame tick, whether or not the tick presented anything.

use std::time::{Duration, Instant};

/// No frame tick for this long before the renderer is trimmed. Dropping Vello
/// costs a pipeline compile on the next vector draw, so the delay is long.
pub(crate) const IDLE_TRIM_DELAY: Duration = Duration::from_secs(60);

#[derive(Debug)]
pub(crate) struct IdleTrim {
    delay: Duration,
    last_activity: Instant,
    trimmed: bool,
}

impl IdleTrim {
    pub(crate) fn new(now: Instant) -> Self {
        Self::with_delay(now, IDLE_TRIM_DELAY)
    }

    fn with_delay(now: Instant, delay: Duration) -> Self {
        Self {
            delay,
            last_activity: now,
            trimmed: false,
        }
    }

    /// The render thread processed a frame tick.
    pub(crate) fn activity(&mut self, now: Instant) {
        self.last_activity = now;
        self.trimmed = false;
    }

    /// When the thread must wake to trim, or `None` once it has trimmed and
    /// nothing has happened since.
    pub(crate) fn deadline(&self) -> Option<Instant> {
        (!self.trimmed).then(|| self.last_activity + self.delay)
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
    fn a_frame_tick_postpones_the_trim_and_rearms_it() {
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
}
