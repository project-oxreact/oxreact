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

fn set_open(fixture: &mut Fixture, id: u32, open: bool) {
    let bit = ElementState::POPOVER_OPEN.bits();
    fixture
        .journal
        .record(Opcode::SetState, 0, id, if open { bit } else { 0 }, bit)
        .unwrap();
}

#[test]
fn open_popovers_join_the_top_layer_in_the_order_they_opened() {
    let mut fixture = Fixture::new("body { margin: 0 }");
    let first = fixture.element(BODY, "div", &[("popover", "manual")]);
    let second = fixture.element(BODY, "div", &[("popover", "manual")]);
    let third = fixture.element(BODY, "div", &[("popover", "manual")]);
    let ordinary = fixture.element(BODY, "div", &[("style", "position: fixed; z-index: 99999")]);
    // Opened out of document order; the first one is closed and opened again.
    set_open(&mut fixture, third, true);
    set_open(&mut fixture, first, true);
    set_open(&mut fixture, second, true);
    set_open(&mut fixture, first, false);
    set_open(&mut fixture, first, true);
    let tree = layout(&fixture.pack());
    let order = |owner| super::find(&tree, owner).style.stacking.top_layer_order;
    assert_eq!(order(third), Some(0));
    assert_eq!(order(second), Some(2));
    assert_eq!(
        order(first),
        Some(3),
        "closing and opening again goes on top"
    );
    assert_eq!(order(ordinary), None);
}

#[test]
fn a_closed_popover_has_no_top_layer_place() {
    let mut fixture = Fixture::new("body { margin: 0 } [popover] { display: block }");
    let popover = fixture.element(BODY, "div", &[("popover", "manual")]);
    set_open(&mut fixture, popover, true);
    set_open(&mut fixture, popover, false);
    let tree = layout(&fixture.pack());
    assert_eq!(
        super::find(&tree, popover).style.stacking.top_layer_order,
        None
    );
}
