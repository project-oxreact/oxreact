// SPDX-License-Identifier: MIT
//! Build the document's AccessKit subtree from the mirror and finalized layout.

mod cache;
mod collections;
pub use cache::ProjectionCache;
/// Accessible alternative for a generated CSS box in the finalized layout.
pub fn generated_text(doc: &Document, id: NodeId, before: bool) -> String {
    use style::selector_parser::PseudoElement;
    names::pseudo_text(
        doc,
        id,
        if before {
            PseudoElement::Before
        } else {
            PseudoElement::After
        },
    )
}
mod names;
mod popover;
mod properties;
mod roles;
use names::Names;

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
    ) || matches!(doc.svg_element(id), Some("title" | "desc"))
        || doc.attribute_str(id, "inert").is_some()
        || (attr_true(doc, id, "aria-hidden")
            && !doc.focused().is_some_and(|focused| {
                std::iter::successors(Some(focused), |&n| doc.flat_parent(n)).any(|n| n == id)
            }))
        || doc
            .computed_style(id)
            .is_some_and(|css| css.get_display().is_none())
        || doc.html_element(id) == Some("input")
            && doc
                .attribute_str(id, "type")
                .is_some_and(|v| v.eq_ignore_ascii_case("hidden"))
}

fn properties(
    doc: &Document,
    id: NodeId,
    role: Role,
    base: &url::Url,
    inherited_disabled: bool,
) -> Node {
    let attr = |name| doc.attribute_str(id, name);
    let tag = doc.html_element(id);
    let state = doc.control_state(id);
    let has = |bit: ElementState| state.bits() & bit.bits() != 0;
    let mut node = Node::new(role);
    if let Some(value) = attr("id") {
        node.set_author_id(value);
    }
    if let Some(value) = attr("placeholder") {
        node.set_placeholder(value);
    }
    let disabled = has(ElementState::DISABLED)
        || attr_true(doc, id, "aria-disabled")
        || inherited_disabled && roles::focusable(doc, id);
    if disabled {
        node.set_disabled();
    }
    if !disabled && roles::focusable(doc, id) {
        node.add_action(Action::Focus);
        if doc.focused() == Some(id) {
            node.add_action(Action::Blur);
        }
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
                | Role::MenuItemCheckBox
                | Role::MenuItemRadio
                | Role::DisclosureTriangle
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
    if matches!(role, Role::Dialog | Role::AlertDialog)
        && (attr_true(doc, id, "aria-modal") || has(ElementState::MODAL))
    {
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
            .filter(|v| !v.is_empty())
            .map(|v| v.trim().parse::<i32>().unwrap_or(0).max(1) as usize)
            .filter(|n| *n <= 9)
            .or(match tag {
                Some("h1") => Some(1),
                Some("h2") => Some(2),
                Some("h3") => Some(3),
                Some("h4") => Some(4),
                Some("h5") => Some(5),
                Some("h6") => Some(6),
                _ => None,
            })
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
        if matches!(tag, Some("input" | "textarea")) {
            node.set_value(names::control_value(doc, id));
        }
        if !disabled && !readonly && matches!(tag, Some("input" | "textarea")) {
            node.add_action(Action::SetValue);
        }
    }
    if !disabled
        && !readonly
        && has(ElementState::EDITABLE)
        && !doc
            .flat_parent(id)
            .is_some_and(|p| doc.control_state(p).bits() & ElementState::EDITABLE.bits() != 0)
    {
        node.add_action(Action::ReplaceSelectedText);
    }
    if tag == Some("summary")
        && let Some(parent) = doc.flat_parent(id)
        && doc.html_element(parent) == Some("details")
        && doc
            .flat_children(parent)
            .iter()
            .copied()
            .find(|&n| doc.html_element(n) == Some("summary"))
            == Some(id)
    {
        node.set_expanded(doc.attribute_str(parent, "open").is_some());
    }
    if tag != Some("select")
        && !disabled
        && let Some(expanded) = node.is_expanded()
    {
        node.add_action(if expanded {
            Action::Collapse
        } else {
            Action::Expand
        });
    }
    if !disabled && tag.is_some() {
        node.add_action(Action::ShowContextMenu);
    }
    properties::apply(doc, id, &mut node);
    node
}

/// Compute a full snapshot in composed-tree order. Keeping the traversal
/// iterative also handles deeply nested generated application markup.
pub fn build(
    doc: &Document,
    document: DocumentId,
    ids: &mut A11yNodeIds,
    base: &url::Url,
    mut cache: Option<&mut ProjectionCache>,
    mut bounds: impl FnMut(NodeId) -> Rect,
) -> Result<AccessibleDocument, EngineError> {
    let mut allocate = |node| {
        ids.id_for(A11yNode::Dom(document.node(node)))
            .ok_or_else(|| EngineError::Resource("accessibility node IDs exhausted".into()))
    };
    let root = allocate(doc.root())?;
    let scan_start = cache
        .as_ref()
        .is_some_and(|c| c.measure_timings)
        .then(std::time::Instant::now);
    let initial = cache
        .as_deref_mut()
        .is_some_and(|cache| cache.refresh_styles(doc));
    let sparse = cache.is_some() && !initial;
    let mut names = Names::index(doc, sparse, |id| {
        if initial && let Some(cache) = cache.as_deref_mut() {
            cache.sample_style(doc, id);
        }
    });
    if let Some(cache) = cache.as_deref_mut() {
        cache.invalidate(doc);
    }
    if let Some(start) = scan_start {
        eprintln!(
            "oxreact-accessibility index_and_invalidation_us={}",
            start.elapsed().as_micros()
        );
    }
    let effective_base = names.base_href.and_then(|href| base.join(href).ok());
    let base = effective_base.as_ref().unwrap_or(base);
    let mut web = Node::new(Role::RootWebArea);
    if !names.title.is_empty() {
        web.set_label(names.title.clone());
    }
    let mut nodes = vec![(root, web)];
    let mut exposed = std::collections::BTreeMap::new();
    let roots = match names.modal {
        Some(id)
            if std::iter::successors(doc.flat_parent(id), |&n| doc.flat_parent(n)).any(|n| {
                doc.computed_style(n)
                    .is_some_and(|s| s.get_display().is_none())
            }) =>
        {
            vec![]
        }
        Some(id) => vec![id],
        None => doc.flat_children(doc.root()).into_owned(),
    };
    let aria_disabled = |id| match doc.attribute_str(id, "aria-disabled") {
        Some(v) if v.eq_ignore_ascii_case("true") => Some(true),
        Some(v) if v.eq_ignore_ascii_case("false") => Some(false),
        _ => None,
    };
    let modal_disabled = names
        .modal
        .and_then(|id| {
            std::iter::successors(doc.flat_parent(id), |&p| doc.flat_parent(p))
                .find_map(aria_disabled)
        })
        .unwrap_or(false);
    let mut stack: Vec<_> = roots
        .iter()
        .rev()
        .map(|&id| {
            (
                id,
                0,
                true,
                modal_disabled,
                properties::LiveContext::default(),
            )
        })
        .collect();
    let mut name_updates = Vec::new();
    let mut focus = None;
    let mut live_relevant = std::collections::BTreeMap::new();
    while let Some((id, parent, parent_visible, inherited_disabled, live)) = stack.pop() {
        if excluded(doc, id) {
            continue;
        }
        let visible = doc.computed_style(id).map_or(parent_visible, |css| {
            *css.get_visibility() == style::computed_values::visibility::T::Visible
        });
        let disabled = aria_disabled(id).unwrap_or(inherited_disabled);
        let mut children_parent = parent;
        let role = roles::role(doc, id);
        let live = live.child(doc, id, role);
        let node = if !visible || role == Role::Unknown {
            None
        } else if doc.is_text(id) {
            let value = String::from_utf16_lossy(doc.text(id).unwrap_or_default());
            (!value.trim().is_empty()).then(|| {
                let mut node = Node::new(Role::Label);
                node.set_value(value);
                node
            })
        } else if doc.html_element(id).is_some() || doc.is_svg_root(id) {
            Some(if let Some(cache) = cache.as_deref_mut() {
                if cache
                    .properties
                    .get(&id)
                    .is_some_and(|node| node.role() != role)
                {
                    cache.properties.remove(&id);
                }
                cache
                    .properties
                    .entry(id)
                    .or_insert_with(|| {
                        name_updates.push((nodes.len(), id));
                        properties(doc, id, role, base, disabled)
                    })
                    .clone()
            } else {
                name_updates.push((nodes.len(), id));
                properties(doc, id, role, base, disabled)
            })
        } else {
            None
        };
        if let Some(mut node) = node {
            let ax = allocate(id)?;
            if let Some(v) = live.relevant() {
                live_relevant.insert(ax, v.to_owned());
            }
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
            exposed.insert(id, (ax, children_parent));
            nodes.push((ax, node));
        }
        if !matches!(doc.html_element(id), Some("textarea" | "input")) {
            stack.extend(
                doc.flat_children(id)
                    .iter()
                    .rev()
                    .map(|&c| (c, children_parent, visible, disabled, live)),
            );
        }
    }
    let mut parents: std::collections::BTreeMap<_, _> = nodes
        .iter()
        .enumerate()
        .flat_map(|(index, (_, node))| node.children().iter().map(move |&child| (child, index)))
        .collect();
    let mut claimed = std::collections::BTreeSet::new();
    let mut appended = std::collections::BTreeMap::<usize, Vec<ax::NodeId>>::new();
    let mut order: Vec<_> = exposed
        .iter()
        .map(|(&id, &(_, index))| (index, id))
        .collect();
    order.sort_unstable();
    let mut hint_content = std::collections::BTreeMap::new();
    for &(index, id) in &order {
        let resolve = |target: NodeId| exposed.get(&target).map(|&(ax, _)| ax);
        let targets = |attr| {
            names
                .targets(id, attr)
                .into_iter()
                .filter_map(resolve)
                .collect::<Vec<_>>()
        };
        let labels = if doc.attribute_str(id, "aria-labelledby").is_some() {
            targets("aria-labelledby")
        } else {
            names
                .labels(id)
                .iter()
                .copied()
                .filter_map(resolve)
                .collect()
        };
        if !labels.is_empty() {
            nodes[index].1.set_labelled_by(labels);
        }
        let described = targets("aria-describedby");
        if !described.is_empty() {
            nodes[index].1.set_described_by(described);
        }
        let mut details = targets("aria-details");
        if let Some(target) = popover::target(doc, &names, id) {
            let open = doc.control_state(target).bits() & ElementState::POPOVER_OPEN.bits() != 0;
            let node = &mut nodes[index].1;
            node.set_expanded(open);
            node.remove_action(Action::Expand);
            node.remove_action(Action::Collapse);
            let action = doc
                .attribute_str(id, "popovertargetaction")
                .unwrap_or_default();
            if !node.is_disabled()
                && !action.eq_ignore_ascii_case(if open { "show" } else { "hide" })
            {
                node.add_action(if open {
                    Action::Collapse
                } else {
                    Action::Expand
                });
            }
            if open
                && doc.attribute_str(id, "aria-details").is_none()
                && let Some(ax) = resolve(target)
                && popover::needs_details(doc, id, target, &mut hint_content)
            {
                details.push(ax);
            }
        }
        if !details.is_empty() {
            nodes[index].1.set_details(details);
        }
        let controls = targets("aria-controls");
        if !controls.is_empty() {
            nodes[index].1.set_controls(controls);
        }
        if let Some(target) = targets("aria-activedescendant").first() {
            nodes[index].1.set_active_descendant(*target);
        }
        // Native text fields own only their editor runs, even when empty.
        if doc.is_text_control(id) {
            continue;
        }
        for target in names.targets(id, "aria-owns") {
            let Some(owned) = resolve(target) else {
                continue;
            };
            let Some(&old_parent) = parents.get(&owned) else {
                continue;
            };
            if claimed.contains(&owned)
                || std::iter::successors(Some(index), |&p| parents.get(&nodes[p].0).copied())
                    .any(|p| nodes[p].0 == owned)
            {
                continue;
            }
            claimed.insert(owned);
            names.owned.entry(id).or_default().push(target);
            names.transferred.insert(target);
            appended.entry(old_parent).or_default();
            appended.entry(index).or_default().push(owned);
            parents.insert(owned, index);
        }
    }
    // Validate against the current parent graph above, then rewrite each original
    // sibling list once. Listed native children follow all unlisted children.
    for (index, tail) in appended {
        let parent = &mut nodes[index].1;
        #[cfg(test)]
        tests::SIBLING_VISITS.set(tests::SIBLING_VISITS.get() + parent.children().len());
        let children = parent
            .children()
            .iter()
            .filter(|id| !claimed.contains(id))
            .copied()
            .chain(tail)
            .collect::<Vec<_>>();
        parent.set_children(children);
    }
    for (index, id) in name_updates {
        let node = &mut nodes[index].1;
        let (name, used_title) = names.name(id, node.role());
        let description = names.description(id, used_title);
        if !name.is_empty() {
            node.set_label(name.as_str());
        }
        if !description.is_empty() {
            node.set_description(description.as_str());
        }
        if let Some(cache) = cache.as_deref_mut() {
            let cached = cache
                .properties
                .get_mut(&id)
                .expect("newly projected element");
            if !name.is_empty() {
                cached.set_label(name);
            }
            if !description.is_empty() {
                cached.set_description(description);
            }
            for source in names
                .labels(id)
                .iter()
                .copied()
                .chain(names.targets(id, "aria-labelledby"))
                .chain(names.targets(id, "aria-describedby"))
                .chain(names.owned.get(&id).into_iter().flatten().copied())
            {
                cache.dependents.entry(source).or_default().insert(id);
            }
        }
    }
    // Native selects expose their displayed option label, including the
    // initial default selection before the first live form-state journal.
    let mut options = std::collections::BTreeMap::<_, Vec<usize>>::new();
    for &(index, id) in &order {
        if doc.html_element(id) == Some("option")
            && let Some(select) =
                std::iter::successors(doc.flat_parent(id), |&n| doc.flat_parent(n))
                    .find(|&n| doc.html_element(n) == Some("select"))
        {
            options.entry(select).or_default().push(index);
        }
    }
    for (select, options) in options {
        let Some(&(_, index)) = exposed.get(&select) else {
            continue;
        };
        if nodes[index].1.role() != Role::ComboBox {
            continue;
        }
        let chosen = options
            .iter()
            .copied()
            .rfind(|&i| nodes[i].1.is_selected() == Some(true))
            .or_else(|| {
                doc.live_value(select)
                    .is_none()
                    .then(|| options.iter().copied().find(|&i| !nodes[i].1.is_disabled()))
                    .flatten()
            });
        for i in options {
            nodes[i].1.set_selected(chosen == Some(i));
        }
        let value = chosen
            .and_then(|i| nodes[i].1.label())
            .unwrap_or_default()
            .to_owned();
        nodes[index].1.set_value(value);
    }
    // Resolve required ARIA contexts after ownership has established the
    // accessible parent. Generic wrappers are transparent to this lookup.
    for (&id, &(ax_id, index)) in &exposed {
        let role = nodes[index].1.role();
        if !matches!(role, Role::ListItem | Role::ListBoxOption | Role::TreeItem)
            || doc.attribute_str(id, "role").is_none()
            || matches!(
                (doc.html_element(id), role),
                (Some("li"), Role::ListItem) | (Some("option"), Role::ListBoxOption)
            )
        {
            continue;
        }
        let context = std::iter::successors(parents.get(&ax_id).copied(), |&p| {
            parents.get(&nodes[p].0).copied()
        })
        .map(|p| nodes[p].1.role())
        .find(|&r| r != Role::GenericContainer);
        let native_list = role == Role::ListItem
            && std::iter::successors(doc.flat_parent(id), |&n| doc.flat_parent(n))
                .take_while(|&p| {
                    matches!(roles::role(doc, p), Role::GenericContainer | Role::Unknown)
                })
                .any(|p| matches!(doc.html_element(p), Some("ul" | "ol" | "menu")));
        if native_list
            || matches!(
                (role, context),
                (_, Some(Role::Group))
                    | (Role::ListItem, Some(Role::List))
                    | (Role::ListBoxOption, Some(Role::ListBox))
                    | (Role::TreeItem, Some(Role::Tree))
            )
        {
            continue;
        }
        let node = &mut nodes[index].1;
        node.set_role(Role::GenericContainer);
        node.remove_action(Action::Click);
        let (label, _) = names.name(id, Role::GenericContainer);
        if label.is_empty() {
            node.clear_label();
        } else {
            node.set_label(label);
        }
    }
    collections::apply(&mut nodes, |ax_id| {
        let A11yNode::Dom(item) = ids.resolve(ax::TreeId::ROOT, ax_id)? else {
            return None;
        };
        doc.attribute_str(item.node, "aria-setsize")?
            .trim()
            .parse()
            .ok()
    });
    Ok(AccessibleDocument {
        root,
        focus,
        nodes,
        live_relevant,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    thread_local! {
        pub(super) static SIBLING_VISITS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    }

    #[test]
    fn wide_ownership_visits_each_original_sibling_once() {
        use oxreact_journal::{BatchDecoder, BatchWriter};
        use oxreact_types::journal::{AtomKind, Opcode};
        const COUNT: u32 = 512;
        let root = NodeId::from_raw(1);
        let mut doc = Document::new(root, style::context::QuirksMode::NoQuirks).unwrap();
        let mut writer = BatchWriter::new();
        let mut atom = |kind, text: &str| {
            writer
                .intern(kind, &text.encode_utf16().collect::<Vec<_>>())
                .unwrap()
        };
        let ns = atom(AtomKind::Namespace, "http://www.w3.org/1999/xhtml");
        let tag = atom(AtomKind::Tag, "div");
        let id = atom(AtomKind::Attribute, "id");
        let owns = atom(AtomKind::Attribute, "aria-owns");
        writer.record(Opcode::CreateElement, 0, 2, tag, ns).unwrap();
        writer.record(Opcode::Insert, 0, 1, 2, 0).unwrap();
        let mut claims = Vec::new();
        for child in 3..COUNT + 3 {
            let name = format!("child{child}");
            writer
                .record(Opcode::CreateElement, 0, child, tag, ns)
                .unwrap();
            writer
                .record(Opcode::SetAttr, 0, child, id, name.as_str())
                .unwrap();
            writer.record(Opcode::Insert, 0, 2, child, 0).unwrap();
            claims.push(name);
        }
        claims.reverse();
        writer
            .record(Opcode::SetAttr, 0, 2, owns, claims.join(" ").as_str())
            .unwrap();
        let mut decoder = BatchDecoder::new(root).unwrap();
        for batch in writer.finish() {
            doc.apply_journal(&mut decoder, &batch).unwrap();
        }
        SIBLING_VISITS.set(0);
        let mut ids = A11yNodeIds::default();
        let tree = build(
            &doc,
            DocumentId::ROOT,
            &mut ids,
            &"https://app.test/".parse().unwrap(),
            None,
            |_| Rect::default(),
        )
        .unwrap();
        let children = tree.nodes[1].1.children();
        let expected: Vec<_> = (3..COUNT + 3)
            .rev()
            .map(|id| {
                ids.id_for(A11yNode::Dom(DocumentId::ROOT.node(NodeId::from_raw(id))))
                    .unwrap()
            })
            .collect();
        assert_eq!(children, expected);
        assert_eq!(SIBLING_VISITS.get(), COUNT as usize);
    }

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
