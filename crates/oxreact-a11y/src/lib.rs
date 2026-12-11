// SPDX-License-Identifier: MIT
//! Build the document's AccessKit subtree from the mirror and finalized layout.

mod roles;

use oxreact_mirror::Document;
use oxreact_types::{
    DocumentId, NodeId, Rect,
    a11y::{
        A11yNode, A11yNodeIds, AccessibleDocument,
        accesskit::{self as ax, Action, Node, Role, Toggled},
    },
    engine::EngineError,
    journal::ElementState,
};

fn attr_true(doc: &Document, id: NodeId, name: &str) -> bool {
    doc.attribute_str(id, name)
        .is_some_and(|v| v.eq_ignore_ascii_case("true"))
}

fn excluded(doc: &Document, id: NodeId) -> bool {
    matches!(
        doc.html_element(id),
        Some("head" | "script" | "style" | "template")
    ) || doc.attribute_str(id, "inert").is_some()
        || attr_true(doc, id, "aria-hidden")
        || doc
            .computed_style(id)
            .is_some_and(|css| css.get_display().is_none())
        || doc.html_element(id) == Some("input")
            && doc
                .attribute_str(id, "type")
                .is_some_and(|v| v.eq_ignore_ascii_case("hidden"))
}

fn content(doc: &Document, id: NodeId) -> String {
    let mut text = String::new();
    let mut stack = vec![id];
    while let Some(next) = stack.pop() {
        if excluded(doc, next) {
            continue;
        }
        if doc.is_text(next) {
            text.push_str(&String::from_utf16_lossy(
                doc.text(next).unwrap_or_default(),
            ));
        } else {
            stack.extend(doc.flat_children(next).iter().rev().copied());
        }
    }
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn properties(doc: &Document, id: NodeId, role: Role, base: &url::Url) -> Node {
    let attr = |name| doc.attribute_str(id, name);
    let tag = doc.html_element(id);
    let state = doc.control_state(id);
    let has = |bit: ElementState| state.bits() & bit.bits() != 0;
    let mut node = Node::new(role);
    let name = attr("aria-label")
        .filter(|v| !v.trim().is_empty())
        .map(str::to_owned)
        .or_else(|| {
            (role == Role::Image)
                .then(|| attr("alt").map(str::to_owned))
                .flatten()
        })
        .or_else(|| {
            roles::name_from_content(role)
                .then(|| content(doc, id))
                .filter(|v| !v.is_empty())
        })
        .or_else(|| {
            attr("title")
                .or_else(|| attr("placeholder"))
                .map(str::to_owned)
        });
    if let Some(name) = name {
        node.set_label(name);
    }
    if let Some(value) = attr("aria-description") {
        node.set_description(value);
    }
    if let Some(value) = attr("id") {
        node.set_author_id(value);
    }
    if let Some(value) = attr("placeholder") {
        node.set_placeholder(value);
    }
    let disabled = has(ElementState::DISABLED) || attr_true(doc, id, "aria-disabled");
    if disabled {
        node.set_disabled();
    }
    if !disabled && roles::focusable(doc, id) {
        node.add_action(Action::Focus);
    }
    if !disabled
        && matches!(
            role,
            Role::Button
                | Role::Link
                | Role::CheckBox
                | Role::RadioButton
                | Role::Switch
                | Role::ListBoxOption
                | Role::MenuItem
                | Role::Tab
        )
    {
        node.add_action(Action::Click);
    }
    if matches!(
        role,
        Role::CheckBox
            | Role::RadioButton
            | Role::Switch
            | Role::MenuItemCheckBox
            | Role::MenuItemRadio
    ) {
        node.set_toggled(match attr("aria-checked") {
            Some("mixed") => Toggled::Mixed,
            Some("true") => Toggled::True,
            Some("false") => Toggled::False,
            _ if has(ElementState::INDETERMINATE) => Toggled::Mixed,
            _ => has(ElementState::CHECKED).into(),
        });
    }
    if role == Role::Button
        && let Some(v) = attr("aria-pressed")
    {
        node.set_toggled(match v {
            "mixed" => Toggled::Mixed,
            "true" => Toggled::True,
            _ => Toggled::False,
        });
    }
    if matches!(attr("aria-selected"), Some("true" | "false")) || tag == Some("option") {
        node.set_selected(
            attr("aria-selected").map_or(has(ElementState::SELECTED), |v| v == "true"),
        );
    }
    if let Some(v @ ("true" | "false")) = attr("aria-expanded") {
        node.set_expanded(v == "true");
    }
    if attr_true(doc, id, "aria-modal") {
        node.set_modal();
    }
    if attr("required").is_some() || attr_true(doc, id, "aria-required") {
        node.set_required();
    }
    let readonly = has(ElementState::READ_ONLY) || attr_true(doc, id, "aria-readonly");
    if readonly {
        node.set_read_only();
    }
    if role == Role::Heading {
        let level = attr("aria-level")
            .and_then(|n| n.parse::<usize>().ok())
            .filter(|n| *n > 0)
            .or_else(|| tag.and_then(|t| t.strip_prefix('h')?.parse().ok()))
            .unwrap_or(2);
        node.set_level(level - 1);
    }
    if role == Role::Link
        && let Some(url) = attr("href").and_then(|href| base.join(href).ok())
    {
        node.set_url(url.as_str());
    }
    if matches!(
        role,
        Role::TextInput
            | Role::SearchInput
            | Role::PasswordInput
            | Role::EmailInput
            | Role::PhoneNumberInput
            | Role::UrlInput
            | Role::MultilineTextInput
    ) {
        let value = doc
            .live_value(id)
            .map(String::from_utf16_lossy)
            .unwrap_or_else(|| {
                if tag == Some("textarea") {
                    content(doc, id)
                } else {
                    attr("value").unwrap_or_default().to_owned()
                }
            });
        node.set_value(if role == Role::PasswordInput {
            "•".repeat(value.encode_utf16().count())
        } else {
            value
        });
        if !disabled && !readonly {
            node.add_action(Action::SetValue);
        }
    }
    node
}

/// Compute a full snapshot in composed-tree order. Keeping the traversal
/// iterative also handles deeply nested generated application markup.
pub fn build(
    doc: &Document,
    document: DocumentId,
    ids: &mut A11yNodeIds,
    base: &url::Url,
    mut bounds: impl FnMut(NodeId) -> Rect,
) -> Result<AccessibleDocument, EngineError> {
    let mut allocate = |node| {
        ids.id_for(A11yNode::Dom(document.node(node)))
            .ok_or_else(|| EngineError::Resource("accessibility node IDs exhausted".into()))
    };
    let root = allocate(doc.root())?;
    let mut nodes = vec![(root, Node::new(Role::RootWebArea))];
    let mut stack: Vec<_> = doc
        .flat_children(doc.root())
        .iter()
        .rev()
        .map(|&id| (id, 0, true))
        .collect();
    let mut focus = None;
    while let Some((id, parent, parent_visible)) = stack.pop() {
        if excluded(doc, id) {
            continue;
        }
        let visible = doc.computed_style(id).map_or(parent_visible, |css| {
            *css.get_visibility() == style::computed_values::visibility::T::Visible
        });
        let mut children_parent = parent;
        let role = roles::role(doc, id);
        let node = if !visible {
            None
        } else if doc.is_text(id) {
            let value = String::from_utf16_lossy(doc.text(id).unwrap_or_default());
            (!value.trim().is_empty()).then(|| {
                let mut node = Node::new(Role::Label);
                node.set_value(value);
                node
            })
        } else if doc.html_element(id).is_some() || doc.is_svg_root(id) {
            Some(properties(doc, id, role, base))
        } else {
            None
        };
        if let Some(mut node) = node {
            let ax = allocate(id)?;
            let rect = bounds(id);
            node.set_bounds(ax::Rect::new(
                rect.origin.x.into(),
                rect.origin.y.into(),
                rect.max_x().into(),
                rect.max_y().into(),
            ));
            if doc.focused() == Some(id) {
                focus = Some(ax);
            }
            nodes[parent].1.push_child(ax);
            children_parent = nodes.len();
            nodes.push((ax, node));
        }
        if !matches!(doc.html_element(id), Some("textarea" | "input")) {
            stack.extend(
                doc.flat_children(id)
                    .iter()
                    .rev()
                    .map(|&c| (c, children_parent, visible)),
            );
        }
    }
    Ok(AccessibleDocument { root, focus, nodes })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn interactive_and_heading_names_can_come_from_content() {
        for role in [Role::Button, Role::Heading, Role::Link] {
            assert!(roles::name_from_content(role));
        }
        for role in [Role::TextInput, Role::PasswordInput] {
            assert!(!roles::name_from_content(role));
        }
    }
}
