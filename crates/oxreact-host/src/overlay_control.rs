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

/// The chord keys whose press the host took, until each one's release. A key
/// the page never saw go down must not have its release delivered, and with
/// the modifiers held a second digit can go down before the first comes up.
#[derive(Debug, Default)]
pub(crate) struct ChordKeys(Vec<KeyCode>);

impl ChordKeys {
    /// A key press. Returns the chord when it is one, and remembers the key
    /// so its release is swallowed too. While an input method is composing,
    /// the digit belongs to it and to the page, so nothing is a chord.
    pub(crate) fn press(
        &mut self,
        modifiers: ModifiersState,
        key: PhysicalKey,
        composing: bool,
    ) -> Option<Chord> {
        if composing {
            return None;
        }
        let chord = overlay_chord(modifiers, key)?;
        if let PhysicalKey::Code(code) = key
            && !self.0.contains(&code)
        {
            self.0.push(code);
        }
        Some(chord)
    }

    /// A key release. True when this key's press was swallowed, so its
    /// release is too.
    pub(crate) fn release(&mut self, key: PhysicalKey) -> bool {
        let PhysicalKey::Code(code) = key else {
            return false;
        };
        let Some(at) = self.0.iter().position(|held| *held == code) else {
            return false;
        };
        self.0.swap_remove(at);
        true
    }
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
    fn every_swallowed_key_is_tracked_until_its_own_release() {
        let mut keys = ChordKeys::default();
        let one = PhysicalKey::Code(KeyCode::Digit1);
        let two = PhysicalKey::Code(KeyCode::Digit2);
        assert!(keys.press(ALL_THREE, one, false).is_some());
        assert!(
            keys.press(ALL_THREE, two, false).is_some(),
            "overlapping chord"
        );
        assert!(keys.press(ALL_THREE, two, false).is_some(), "key repeat");
        assert!(
            keys.release(one),
            "1's release was swallowed with its press"
        );
        assert!(keys.release(two));
        assert!(!keys.release(two), "a release is swallowed once");
        assert!(!keys.release(one));
    }

    #[test]
    fn a_digit_pressed_while_composing_is_not_the_chord() {
        let mut keys = ChordKeys::default();
        let two = PhysicalKey::Code(KeyCode::Digit2);
        assert_eq!(keys.press(ALL_THREE, two, true), None);
        assert!(!keys.release(two), "the page saw this key go down");
        // A key already swallowed when composition starts still has its
        // release swallowed.
        assert!(keys.press(ALL_THREE, two, false).is_some());
        assert_eq!(keys.press(ALL_THREE, two, true), None);
        assert!(keys.release(two));
    }

    #[test]
    fn a_release_of_a_key_that_was_not_swallowed_goes_to_the_page() {
        let mut keys = ChordKeys::default();
        let one = PhysicalKey::Code(KeyCode::Digit1);
        // Without the modifiers the press is the page's, so the release is.
        assert!(keys.press(ModifiersState::empty(), one, false).is_none());
        assert!(!keys.release(one));
        assert!(!keys.release(PhysicalKey::Code(KeyCode::KeyA)));
    }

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
