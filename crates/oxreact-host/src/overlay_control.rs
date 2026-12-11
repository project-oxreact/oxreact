// SPDX-License-Identifier: MIT
//! The developer overlays of one window as the host drives them: the shared
//! mask, and the frame demand that makes the window draw the change.

use std::sync::Arc;

use oxreact_types::render::{DebugOverlayState, DebugOverlays, FrameDemand};
use winit::keyboard::{KeyCode, ModifiersState, PhysicalKey};

/// What the overlay chord asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Chord {
    /// Flip one overlay.
    Toggle(DebugOverlays),
    /// Turn every overlay off.
    Clear,
}

/// Ctrl+Alt+Shift (Control+Option+Shift on macOS) with a digit: 1 to 7 flip
/// the overlays in the order [`DebugOverlays::NAMED`] lists them, 0 clears
/// them. It matches the physical key, so keyboard layouts do not matter, and
/// nothing else may be held: Super or Windows with the three is not the
/// chord. On layouts where AltGr is Ctrl+Alt, AltGr+Shift+digit is the chord
/// too, which the developer hooks documentation says.
pub(crate) fn overlay_chord(modifiers: ModifiersState, key: PhysicalKey) -> Option<Chord> {
    if !(modifiers.control_key()
        && modifiers.alt_key()
        && modifiers.shift_key()
        && !modifiers.super_key())
    {
        return None;
    }
    let PhysicalKey::Code(code) = key else {
        return None;
    };
    let index = match code {
        KeyCode::Digit0 => return Some(Chord::Clear),
        KeyCode::Digit1 => 0,
        KeyCode::Digit2 => 1,
        KeyCode::Digit3 => 2,
        KeyCode::Digit4 => 3,
        KeyCode::Digit5 => 4,
        KeyCode::Digit6 => 5,
        KeyCode::Digit7 => 6,
        _ => return None,
    };
    Some(Chord::Toggle(DebugOverlays::NAMED[index].1))
}

#[derive(Clone, Debug)]
pub(crate) struct OverlayControl {
    state: Arc<DebugOverlayState>,
    demand: FrameDemand,
    chord: bool,
}

impl OverlayControl {
    pub fn new(state: Arc<DebugOverlayState>, demand: FrameDemand) -> Self {
        Self {
            state,
            demand,
            chord: false,
        }
    }

    /// Lets the window's keyboard chord change the overlays. Only a runtime
    /// whose developer hooks are not disabled does.
    pub fn with_chord(mut self, enabled: bool) -> Self {
        self.chord = enabled;
        self
    }

    pub fn chord_enabled(&self) -> bool {
        self.chord
    }

    /// Flips the named overlays and returns the new mask.
    pub fn toggle(&self, overlays: DebugOverlays) -> DebugOverlays {
        let mask = self.state.toggle(overlays);
        self.demand.request_frame();
        mask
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

    fn chord(modifiers: ModifiersState, code: KeyCode) -> Option<Chord> {
        overlay_chord(modifiers, PhysicalKey::Code(code))
    }

    const ALL_THREE: ModifiersState = ModifiersState::CONTROL
        .union(ModifiersState::ALT)
        .union(ModifiersState::SHIFT);

    #[test]
    fn digits_one_to_seven_toggle_the_overlays_in_order_and_zero_clears() {
        let digits = [
            KeyCode::Digit1,
            KeyCode::Digit2,
            KeyCode::Digit3,
            KeyCode::Digit4,
            KeyCode::Digit5,
            KeyCode::Digit6,
            KeyCode::Digit7,
        ];
        for (digit, (_, overlay)) in digits.into_iter().zip(DebugOverlays::NAMED) {
            assert_eq!(chord(ALL_THREE, digit), Some(Chord::Toggle(overlay)));
        }
        assert_eq!(chord(ALL_THREE, KeyCode::Digit0), Some(Chord::Clear));
        for other in [
            KeyCode::Digit8,
            KeyCode::Digit9,
            KeyCode::KeyA,
            KeyCode::Numpad1,
        ] {
            assert_eq!(chord(ALL_THREE, other), None, "{other:?}");
        }
        assert_eq!(
            overlay_chord(
                ALL_THREE,
                PhysicalKey::Unidentified(winit::keyboard::NativeKeyCode::Unidentified)
            ),
            None
        );
    }

    #[test]
    fn near_misses_are_not_the_chord() {
        let key = KeyCode::Digit1;
        for modifiers in [
            ModifiersState::empty(),
            ModifiersState::CONTROL,
            ModifiersState::CONTROL.union(ModifiersState::SHIFT),
            ModifiersState::CONTROL.union(ModifiersState::ALT),
            ModifiersState::ALT.union(ModifiersState::SHIFT),
            ModifiersState::SHIFT,
            ALL_THREE.union(ModifiersState::SUPER),
        ] {
            assert_eq!(chord(modifiers, key), None, "{modifiers:?}");
        }
    }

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
        assert_eq!(
            control.toggle(DebugOverlays::LAYOUT),
            DebugOverlays::TILES.union(DebugOverlays::LAYOUT)
        );
        assert_eq!(frames.load(Ordering::SeqCst), 2);
        assert_eq!(control.set(DebugOverlays::NONE), DebugOverlays::NONE);
        assert!(!control.chord_enabled());
        assert!(control.with_chord(true).chord_enabled());
    }
}
