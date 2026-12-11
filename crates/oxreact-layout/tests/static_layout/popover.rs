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

/// What `showModal()` journals: the `open` attribute is set separately; the
/// state is these two bits.
fn set_modal(fixture: &mut Fixture, id: u32, open: bool) {
    let bits = ElementState::MODAL.bits() | ElementState::TOPMOST_MODAL.bits();
    fixture
        .journal
        .record(Opcode::SetState, 0, id, if open { bits } else { 0 }, bits)
        .unwrap();
}

#[test]
fn modal_dialogs_and_popovers_share_one_top_layer_order() {
    let mut fixture = Fixture::new("body { margin: 0 }");
    let popover = fixture.element(BODY, "div", &[("popover", "manual")]);
    let dialog = fixture.element(BODY, "dialog", &[("open", "")]);
    let later = fixture.element(BODY, "div", &[("popover", "manual")]);
    set_open(&mut fixture, popover, true);
    set_modal(&mut fixture, dialog, true);
    set_open(&mut fixture, later, true);
    let tree = layout(&fixture.pack());
    let order = |owner| super::find(&tree, owner).style.stacking.top_layer_order;
    assert_eq!(order(popover), Some(0));
    assert_eq!(order(dialog), Some(1), "the modal joined after the popover");
    assert_eq!(order(later), Some(2), "a popover shown over the modal");

    // The modal is not a top layer element once it closes, and an
    // `open` dialog that is not modal never was one.
    let mut fixture = Fixture::new("body { margin: 0 }");
    let plain = fixture.element(BODY, "dialog", &[("open", "")]);
    let closed = fixture.element(BODY, "dialog", &[("open", "")]);
    set_modal(&mut fixture, closed, true);
    set_modal(&mut fixture, closed, false);
    let tree = layout(&fixture.pack());
    assert_eq!(
        super::find(&tree, plain).style.stacking.top_layer_order,
        None
    );
    assert_eq!(
        super::find(&tree, closed).style.stacking.top_layer_order,
        None
    );
}

#[test]
fn a_modal_dialog_is_a_fixed_box_centered_in_the_viewport() {
    let mut fixture = Fixture::new("body { margin: 0 }");
    let dialog = fixture.element(
        BODY,
        "dialog",
        &[
            ("open", ""),
            ("style", "width: 100px; height: 60px; padding: 0; border: 0"),
        ],
    );
    let plain = fixture.element(
        BODY,
        "dialog",
        &[
            ("open", ""),
            ("style", "width: 100px; height: 60px; padding: 0; border: 0"),
        ],
    );
    set_modal(&mut fixture, dialog, true);
    let tree = layout(&fixture.pack());
    let viewport = super::VIEWPORT;
    let rect = super::find(&tree, dialog).border_box;
    assert!(
        (rect.origin.x - (viewport.width - 100.0) / 2.0).abs() < 1.0,
        "{rect:?}"
    );
    assert!(
        (rect.origin.y - (viewport.height - 60.0) / 2.0).abs() < 1.0,
        "{rect:?}"
    );
    // A non-modal open dialog stays in flow, centered across by its auto margins only.
    let flow = super::find(&tree, plain).border_box;
    assert!(flow.origin.y >= 0.0 && flow.origin.y < 100.0, "{flow:?}");
}

#[test]
fn a_dialog_that_is_a_showing_popover_is_rendered_without_the_open_attribute() {
    let mut fixture = Fixture::new("body { margin: 0 }");
    let shown = fixture.element(BODY, "dialog", &[("popover", "manual")]);
    let hidden = fixture.element(BODY, "dialog", &[("popover", "manual")]);
    let plain = fixture.element(BODY, "dialog", &[]);
    set_open(&mut fixture, shown, true);
    let tree = layout(&fixture.pack());
    let rendered = |owner| {
        tree.nodes
            .values()
            .any(|fragment| fragment.owner.raw() == owner)
    };
    assert!(
        rendered(shown),
        "a popover dialog that is showing has a box"
    );
    assert!(!rendered(hidden), "one that is not showing has none");
    assert!(!rendered(plain), "a closed dialog has none");
}
