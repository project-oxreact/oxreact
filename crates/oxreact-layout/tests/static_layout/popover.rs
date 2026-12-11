// SPDX-License-Identifier: MIT
//! Popovers: the user agent stylesheet hides a closed popover and centers an
//! open one, and the top layer puts open popovers above everything else.

use oxreact_types::journal::{ElementState, Opcode};

use super::{BODY, Fixture, layout};

/// A page with one popover and one ordinary box, the popover open or not.
fn page(open: bool) -> (oxreact_assets::Pack, u32) {
    let mut fixture = Fixture::new("body { margin: 0 } #box { width: 50px; height: 40px }");
    let popover = fixture.element(BODY, "div", &[("id", "pop"), ("popover", "manual")]);
    fixture.text(popover, "hello");
    if open {
        fixture
            .journal
            .record(
                Opcode::SetState,
                0,
                popover,
                ElementState::POPOVER_OPEN.bits(),
                ElementState::POPOVER_OPEN.bits(),
            )
            .unwrap();
    }
    fixture.element(BODY, "div", &[("id", "box")]);
    (fixture.pack(), popover)
}

#[test]
fn a_closed_popover_is_not_rendered() {
    let (pack, popover) = page(false);
    let tree = layout(&pack);
    assert!(
        tree.nodes
            .values()
            .all(|fragment| fragment.owner.raw() != popover),
        "a closed popover has no box"
    );
}

#[test]
fn an_open_popover_is_a_fixed_box_centered_in_the_viewport() {
    let (pack, popover) = page(true);
    let tree = layout(&pack);
    let fragment = super::find(&tree, popover);
    let viewport = super::VIEWPORT;
    let rect = fragment.border_box;
    // Border and padding are around the text, and the box is shrink-to-fit.
    assert!(rect.size.width > 0.0 && rect.size.width < 200.0, "{rect:?}");
    assert!(
        rect.size.height > 0.0 && rect.size.height < 100.0,
        "{rect:?}"
    );
    let left = rect.origin.x;
    let right = viewport.width - rect.max_x();
    let top = rect.origin.y;
    let bottom = viewport.height - rect.max_y();
    assert!((left - right).abs() < 1.0, "centered across: {rect:?}");
    assert!((top - bottom).abs() < 1.0, "centered down: {rect:?}");
    let border = fragment.border;
    assert_eq!(border.left, 3.0, "`border: solid` is medium wide");
}
