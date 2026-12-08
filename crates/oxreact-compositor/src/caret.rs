// SPDX-License-Identifier: MIT
use std::time::{Duration, Instant};

use oxreact_types::{DocumentId, fragment::InsertionCaret};

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct BlinkClock {
    start: Option<((DocumentId, InsertionCaret), Instant)>,
    pub(super) deadline: Option<Instant>,
}

impl BlinkClock {
    pub(super) fn sample(
        &mut self,
        caret: Option<(DocumentId, InsertionCaret)>,
        now: Instant,
    ) -> bool {
        let Some(key) = caret else {
            *self = Self::default();
            return false;
        };
        let start = match self.start {
            Some((previous, start)) if previous == key => start,
            _ => {
                self.start = Some((key, now));
                now
            }
        };
        let elapsed = now.saturating_duration_since(start);
        // One second per on/off cycle. Keep the original phase across a late
        // frame without replaying missed transitions.
        let nanos = elapsed.subsec_nanos();
        const HALF: u32 = 500_000_000;
        self.deadline = Some(now + Duration::from_nanos((HALF - nanos % HALF).into()));
        nanos < HALF
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxreact_types::{NodeId, fragment::FragmentId};

    #[test]
    fn late_frames_keep_phase_and_focus_edit_or_movement_restarts_it() {
        let start = Instant::now();
        let at = |ms| start + Duration::from_millis(ms);
        let mut clock = BlinkClock::default();
        let mut key = (
            DocumentId::ROOT,
            InsertionCaret {
                fragment: FragmentId(4),
                host: NodeId::from_raw(2),
                focus: (NodeId::from_raw(3), 1),
                upstream: false,
                edit_revision: 0,
            },
        );
        assert!(clock.sample(Some(key), start));
        assert_eq!(clock.deadline, Some(at(500)));
        assert!(!clock.sample(Some(key), at(2750)));
        assert_eq!(clock.deadline, Some(at(3000)));
        key.1.edit_revision += 1;
        assert!(clock.sample(Some(key), at(2751)));
        assert_eq!(clock.deadline, Some(at(3251)));
        key.1.focus.1 += 1;
        assert!(clock.sample(Some(key), at(3151)));
        assert_eq!(clock.deadline, Some(at(3651)));
        key.0 = DocumentId(42);
        assert!(clock.sample(Some(key), at(3651)));
        assert_eq!(clock.deadline, Some(at(4151)));
        assert!(!clock.sample(None, at(3700)));
        assert!(clock.deadline.is_none());
        assert!(clock.sample(Some(key), at(3900)));
    }
}
