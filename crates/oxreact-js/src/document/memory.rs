// SPDX-License-Identifier: MIT

use oxreact_types::host::{WindowVisibility, WindowVisibilityUpdate};
use std::time::{Duration, Instant};

/// The platform can post delayed V8 work without waking the document channel.
pub(super) struct IdlePumps {
    deadlines: std::array::IntoIter<Instant, 2>,
}

impl IdlePumps {
    pub(super) fn after(turn: Instant) -> Self {
        Self {
            deadlines: [1, 9].map(|s| turn + Duration::from_secs(s)).into_iter(),
        }
    }

    pub(super) fn wait(&self, now: Instant) -> Option<Duration> {
        self.deadlines
            .as_slice()
            .first()
            .map(|at| at.saturating_duration_since(now))
    }

    pub(super) fn take_due(&mut self, now: Instant) -> bool {
        let remaining = self.deadlines.len();
        // Coalesce missed deadlines after system suspend.
        while self.wait(now) == Some(Duration::ZERO) {
            self.deadlines.next();
        }
        self.deadlines.len() != remaining
    }
}

pub(super) fn visibility_pressure(
    current: &mut WindowVisibilityUpdate,
    update: WindowVisibilityUpdate,
) -> Option<v8::MemoryPressureLevel> {
    use WindowVisibility::{Hidden, Occluded, Visible};
    let previous = current.visibility;
    current.receive(update);
    match (previous, current.visibility) {
        (Visible, Hidden | Occluded) => Some(v8::MemoryPressureLevel::Moderate),
        (Hidden | Occluded, Visible) => Some(v8::MemoryPressureLevel::None),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quiet_pumps_stop_and_overdue_deadlines_coalesce() {
        let start = Instant::now();
        let at = |s| start + Duration::from_secs(s);
        let mut pumps = IdlePumps::after(start);
        assert_eq!(pumps.wait(start), Some(Duration::from_secs(1)));
        assert!(!pumps.take_due(start));
        assert!(pumps.take_due(at(1)));
        assert_eq!(pumps.wait(at(1)), Some(Duration::from_secs(8)));
        assert!(!pumps.take_due(at(8)));
        assert!(pumps.take_due(at(9)));
        assert_eq!(pumps.wait(at(20)), None);

        let mut pumps = IdlePumps::after(at(8));
        assert_eq!(pumps.wait(at(8)), Some(Duration::from_secs(1)));
        assert!(pumps.take_due(at(20)));
        assert!(!pumps.take_due(at(20)));
        assert_eq!(pumps.wait(at(20)), None);
    }

    #[test]
    fn only_new_background_transitions_change_pressure() {
        use WindowVisibility::{Hidden, Occluded, Visible};
        use v8::MemoryPressureLevel::{Moderate, None as Clear};
        let mut current = WindowVisibilityUpdate::default();
        let mut receive = |revision, visibility| {
            visibility_pressure(
                &mut current,
                WindowVisibilityUpdate {
                    revision,
                    visibility,
                },
            )
        };
        assert_eq!(receive(1, Visible), None);
        assert_eq!(receive(2, Hidden), Some(Moderate));
        assert_eq!(receive(3, Occluded), None);
        assert_eq!(receive(1, Visible), None);
        assert_eq!(receive(3, Visible), None);
        assert_eq!(receive(4, Visible), Some(Clear));
        assert_eq!(receive(5, Occluded), Some(Moderate));
    }
}
