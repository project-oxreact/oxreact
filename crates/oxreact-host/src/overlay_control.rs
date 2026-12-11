// SPDX-License-Identifier: MIT
//! The developer overlays of one window as the host drives them: the shared
//! mask, and the frame demand that makes the window draw the change.

use std::sync::Arc;

use oxreact_types::render::{DebugOverlayState, DebugOverlays, FrameDemand};

#[derive(Clone, Debug)]
pub(crate) struct OverlayControl {
    state: Arc<DebugOverlayState>,
    demand: FrameDemand,
}

impl OverlayControl {
    pub fn new(state: Arc<DebugOverlayState>, demand: FrameDemand) -> Self {
        Self { state, demand }
    }

    pub fn get(&self) -> DebugOverlays {
        self.state.get()
    }

    /// Sets the mask and asks for a frame so the change shows without input.
    pub fn set(&self, mask: DebugOverlays) -> DebugOverlays {
        if self.state.set(mask) {
            self.demand.request_frame();
        }
        mask
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    #[test]
    fn a_change_asks_for_one_frame_and_a_repeat_asks_for_none() {
        let frames = Arc::new(AtomicU32::new(0));
        let count = Arc::clone(&frames);
        let demand = FrameDemand::new(move || {
            count.fetch_add(1, Ordering::SeqCst);
        });
        let control = OverlayControl::new(Arc::default(), demand.clone());
        assert_eq!(control.set(DebugOverlays::TILES), DebugOverlays::TILES);
        assert_eq!(frames.load(Ordering::SeqCst), 1);
        demand.begin_tick();
        control.set(DebugOverlays::TILES);
        assert_eq!(
            frames.load(Ordering::SeqCst),
            1,
            "the same mask is no change"
        );
        assert_eq!(control.set(DebugOverlays::NONE), DebugOverlays::NONE);
        assert_eq!(frames.load(Ordering::SeqCst), 2);
        assert_eq!(control.get(), DebugOverlays::NONE);
    }
}
