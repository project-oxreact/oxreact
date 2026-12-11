// SPDX-License-Identifier: MIT
use super::{Document, ElementState, Names, NodeId, Role, excluded, roles};
use std::collections::BTreeMap;

pub(super) fn target(doc: &Document, names: &Names, id: NodeId) -> Option<NodeId> {
    let target = doc.attribute_str(id, "popovertarget")?;
    let kind = doc.attribute_str(id, "type").unwrap_or_default();
    let submits = match doc.html_element(id)? {
        "button" => !kind.eq_ignore_ascii_case("button") && !kind.eq_ignore_ascii_case("reset"),
        "input" if kind.eq_ignore_ascii_case("button") || kind.eq_ignore_ascii_case("reset") => {
            false
        }
        "input" if kind.eq_ignore_ascii_case("image") || kind.eq_ignore_ascii_case("submit") => {
            true
        }
        _ => return None,
    };
    if doc.control_state(id).bits() & ElementState::DISABLED.bits() != 0
        || doc.attribute_str(id, "disabled").is_some()
    {
        return None;
    }
    if submits {
        let is_form = |n| doc.html_element(n) == Some("form");
        let has_form = match doc.attribute_str(id, "form") {
            Some(form) => names.by_id(id, form).is_some_and(is_form),
            None => std::iter::successors(doc.parent(id), |&n| doc.parent(n)).any(is_form),
        };
        if has_form {
            return None;
        }
    }
    let target = names.by_id(id, target)?;
    (doc.html_element(target).is_some()
        && doc.attribute_str(target, "popover").is_some()
        && !std::iter::successors(Some(id), |&n| doc.composed_parent(n)).any(|n| n == target))
    .then_some(target)
}

pub(super) fn needs_details(
    doc: &Document,
    id: NodeId,
    target: NodeId,
    hints: &mut BTreeMap<NodeId, bool>,
) -> bool {
    // Blink omits the link if the next DOM element after the invoker's
    // subtree is the popover. Text and comments do not intervene.
    let next = std::iter::successors(Some(id), |&n| doc.parent(n))
        .find_map(|n| doc.next_element_sibling(n));
    if next == Some(target) {
        return false;
    }
    if !doc
        .attribute_str(target, "popover")
        .is_some_and(|v| v.eq_ignore_ascii_case("hint"))
    {
        return true;
    }
    // A plain hint supplies text. Rich hints remain navigable destinations.
    *hints.entry(target).or_insert_with(|| {
        let mut stack = vec![target];
        while let Some(n) = stack.pop() {
            if excluded(doc, n) {
                continue;
            }
            if !matches!(
                roles::role(doc, n),
                Role::GenericContainer
                    | Role::Group
                    | Role::Unknown
                    | Role::Label
                    | Role::Paragraph
                    | Role::Image
                    | Role::Canvas
                    | Role::Tooltip
                    | Role::SvgRoot
            ) {
                return true;
            }
            stack.extend(doc.flat_children(n).iter().copied());
        }
        false
    })
}
