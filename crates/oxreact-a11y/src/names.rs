// SPDX-License-Identifier: MIT
//! Name and description sources share ID lookup, but have different precedence.

use std::collections::{BTreeMap, BTreeSet};

use oxreact_mirror::Document;
use oxreact_types::{NodeId, a11y::accesskit::Role};
use style::{
    selector_parser::PseudoElement,
    values::{
        generics::counters::{Content, ContentItem},
        specified::box_::DisplayOutside,
    },
};

use crate::{excluded, roles};

pub(crate) struct Names<'a> {
    doc: &'a Document,
    ids: BTreeMap<NodeId, BTreeMap<&'a str, NodeId>>,
    labels: BTreeMap<NodeId, Vec<NodeId>>,
    pub base_href: Option<&'a str>,
    pub owned: BTreeMap<NodeId, Vec<NodeId>>,
    pub transferred: BTreeSet<NodeId>,
    pub title: String,
    pub modal: Option<NodeId>,
}

pub(crate) fn normalize(value: &str) -> String {
    value.split_ascii_whitespace().collect::<Vec<_>>().join(" ")
}

fn labelable(doc: &Document, id: NodeId) -> bool {
    match doc.html_element(id) {
        Some("input") => !doc
            .attribute_str(id, "type")
            .is_some_and(|v| v.eq_ignore_ascii_case("hidden")),
        Some("button" | "textarea" | "select" | "meter" | "output" | "progress") => true,
        _ => false,
    }
}

pub(crate) fn pseudo_text(doc: &Document, id: NodeId, pseudo: PseudoElement) -> String {
    let Some(css) = doc.pseudo_style(id, pseudo) else {
        return String::new();
    };
    let Content::Items(items) = css.get_content() else {
        return String::new();
    };
    if css.get_display().is_none() {
        return String::new();
    }
    // CSS content after the slash is the alternative text for the pseudo.
    let items = if items.alt_start < items.items.len() {
        &items.items[items.alt_start..]
    } else {
        &items.items[..]
    };
    items
        .iter()
        .filter_map(|item| match item {
            ContentItem::String(s) => Some(&**s),
            ContentItem::OpenQuote => Some("“"),
            ContentItem::CloseQuote => Some("”"),
            _ => None,
        })
        .collect()
}

// Sparse candidates arrive in mirror-ID order. Resolve ambiguities with one
// preorder walk, including each connected shadow tree in its own DOM order.
fn tree_ranks(doc: &Document) -> BTreeMap<NodeId, usize> {
    let mut ranks = BTreeMap::new();
    let mut pending = vec![doc.root()];
    while let Some(id) = pending.pop() {
        ranks.insert(id, ranks.len());
        pending.extend(doc.children(id).unwrap_or_default().iter().rev().copied());
        pending.extend(doc.shadow_root(id));
    }
    ranks
}

impl<'a> Names<'a> {
    pub fn index(doc: &'a Document, sparse: bool, mut visit: impl FnMut(NodeId)) -> Self {
        let mut index = Self {
            doc,
            ids: BTreeMap::new(),
            labels: BTreeMap::new(),
            base_href: None,
            owned: BTreeMap::new(),
            transferred: BTreeSet::new(),
            title: String::new(),
            modal: None,
        };
        let ranks = std::cell::OnceCell::new();
        let rank = |id: &NodeId| ranks.get_or_init(|| tree_ranks(doc))[id];
        let mut labels = Vec::new();
        let mut head_candidates = Vec::new();

        let mut record = |id, scope| {
            if let Some(value) = doc.attribute_str(id, "id").filter(|s| !s.is_empty()) {
                let ids = index.ids.entry(scope).or_default();
                ids.entry(value)
                    .and_modify(|existing| {
                        if sparse && rank(&id) < rank(existing) {
                            *existing = id;
                        }
                    })
                    .or_insert(id);
            }
            match doc.html_element(id) {
                Some("base") if scope == doc.root() && doc.attribute_str(id, "href").is_some() => {
                    head_candidates.push(id)
                }
                Some("label") => labels.push(id),
                Some("title") if scope == doc.root() => head_candidates.push(id),
                Some("dialog")
                    if doc.control_state(id).bits()
                        & oxreact_types::journal::ElementState::TOPMOST_MODAL.bits()
                        != 0 =>
                {
                    index.modal = Some(id)
                }
                _ => {}
            }
        };
        if let Some(candidates) = doc.accessibility_name_candidates().filter(|_| sparse) {
            for &id in candidates {
                if doc.is_connected(id) {
                    record(id, doc.containing_shadow_root(id).unwrap_or(doc.root()));
                }
            }
        } else {
            let mut stack = vec![(doc.root(), doc.root())];
            while let Some((id, scope)) = stack.pop() {
                visit(id);
                record(id, scope);
                stack.extend(
                    doc.children(id)
                        .unwrap_or_default()
                        .iter()
                        .rev()
                        .map(|&c| (c, scope)),
                );
                if let Some(shadow) = doc.shadow_root(id) {
                    stack.push((shadow, shadow));
                }
            }
        }
        if sparse && head_candidates.len() > 1 {
            head_candidates.sort_by_cached_key(rank);
        }
        index.base_href = head_candidates
            .iter()
            .copied()
            .find(|&id| doc.html_element(id) == Some("base"))
            .and_then(|id| doc.attribute_str(id, "href"));
        index.title = head_candidates
            .into_iter()
            .filter(|&id| doc.html_element(id) == Some("title"))
            .map(|id| normalize(&raw_text(doc, id)))
            .find(|s| !s.is_empty())
            .unwrap_or_default();
        for label in labels {
            let control = if let Some(target) = doc.attribute_str(label, "for") {
                index.by_id(label, target).filter(|&id| labelable(doc, id))
            } else {
                let mut nodes = doc.children(label).unwrap_or_default().to_vec();
                nodes.reverse();
                std::iter::from_fn(|| {
                    let id = nodes.pop()?;
                    nodes.extend(doc.children(id).unwrap_or_default().iter().rev().copied());
                    Some(id)
                })
                .find(|&id| labelable(doc, id))
            };
            if let Some(control) = control {
                index.labels.entry(control).or_default().push(label);
            }
        }
        if sparse {
            for labels in index.labels.values_mut().filter(|ids| ids.len() > 1) {
                labels.sort_by_cached_key(rank);
            }
        }
        index
    }

    pub(crate) fn by_id(&self, owner: NodeId, id: &str) -> Option<NodeId> {
        let scope = self
            .doc
            .containing_shadow_root(owner)
            .unwrap_or(self.doc.root());
        self.ids.get(&scope)?.get(id).copied()
    }

    pub fn targets(&self, owner: NodeId, attr: &str) -> Vec<NodeId> {
        self.doc
            .attribute_str(owner, attr)
            .unwrap_or_default()
            .split_ascii_whitespace()
            .filter_map(|name| self.by_id(owner, name))
            .collect()
    }

    pub fn labels(&self, id: NodeId) -> &[NodeId] {
        self.labels.get(&id).map_or(&[], Vec::as_slice)
    }

    fn hidden(&self, id: NodeId) -> bool {
        let doc = self.doc;
        std::iter::successors(Some(id), |&n| doc.flat_parent(n)).any(|n| excluded(doc, n))
            || doc.computed_style(id).is_some_and(|css| {
                *css.get_visibility() != style::computed_values::visibility::T::Visible
            })
    }

    /// Compute a referenced alternative without following a second labelledby.
    /// A directly referenced hidden root permits its hidden descendants.
    fn reference(&self, owner: NodeId, id: NodeId) -> String {
        let doc = self.doc;
        let embedded = self.embedded_value(id);
        if owner != id
            && let Some(value) = embedded.as_ref().filter(|s| !s.is_empty())
        {
            return normalize(value);
        }
        if let Some(label) = doc
            .attribute_str(id, "aria-label")
            .filter(|v| !v.trim().is_empty())
        {
            return normalize(label);
        }
        if let Some(value) = embedded.filter(|s| !s.is_empty()) {
            return normalize(&value);
        }
        if doc.html_element(id) == Some("img")
            && let Some(alt) = doc.attribute_str(id, "alt")
        {
            return normalize(alt);
        }
        let text = self.contents(id, None, self.hidden(id));
        if text.is_empty() {
            normalize(doc.attribute_str(id, "title").unwrap_or_default())
        } else {
            text
        }
    }

    fn svg_text(&self, id: NodeId, tag: &str) -> Option<String> {
        self.doc
            .children(id)?
            .iter()
            .find(|&&n| self.doc.svg_element(n) == Some(tag))
            .map(|&n| raw_text(self.doc, n))
    }

    fn embedded_value(&self, id: NodeId) -> Option<String> {
        let doc = self.doc;
        match (doc.html_element(id), roles::role(doc, id)) {
            (
                Some("textarea" | "input"),
                Role::TextInput
                | Role::MultilineTextInput
                | Role::PasswordInput
                | Role::SearchInput
                | Role::EmailInput
                | Role::PhoneNumberInput
                | Role::UrlInput,
            ) => Some(control_value(doc, id)),
            (_, Role::Slider | Role::SpinButton) => Some(
                doc.attribute_str(id, "aria-valuetext")
                    .or_else(|| doc.attribute_str(id, "aria-valuenow"))
                    .map_or_else(|| control_value(doc, id), str::to_owned),
            ),
            (Some("select"), role) => {
                use oxreact_types::journal::ElementState;
                let mut stack = doc.flat_children(id).into_owned();
                stack.reverse();
                let mut selected = Vec::new();
                let mut first = None;
                while let Some(n) = stack.pop() {
                    match doc.html_element(n) {
                        Some("option") => {
                            let bits = doc.control_state(n).bits();
                            if bits & ElementState::DISABLED.bits() == 0 {
                                first.get_or_insert(n);
                            }
                            if bits & ElementState::SELECTED.bits() != 0 {
                                selected.push(n);
                            }
                        }
                        Some("select") => {}
                        _ => stack.extend(doc.flat_children(n).iter().rev().copied()),
                    }
                }
                if role == Role::ComboBox && selected.is_empty() && doc.live_value(id).is_none() {
                    selected.extend(first);
                }
                Some(
                    selected
                        .into_iter()
                        .map(|n| {
                            doc.attribute_str(n, "label")
                                .map_or_else(|| raw_text(doc, n), str::to_owned)
                        })
                        .collect::<Vec<_>>()
                        .join(" "),
                )
            }
            _ => None,
        }
    }

    fn inline_context(&self, id: NodeId) -> Option<NodeId> {
        use style::values::specified::box_::DisplayInside;
        std::iter::successors(Some(id), |&id| self.doc.flat_parent(id)).find(|&id| {
            self.doc.computed_style(id).is_some_and(|style| {
                let display = style.get_display();
                display.outside() == DisplayOutside::Block
                    || !matches!(
                        display.inside(),
                        DisplayInside::Flow | DisplayInside::Contents | DisplayInside::None
                    )
            })
        })
    }

    fn contents(&self, root: NodeId, skip: Option<NodeId>, include_hidden: bool) -> String {
        enum Visit {
            Enter(NodeId),
            Space,
            Exit(NodeId, bool),
        }
        let doc = self.doc;
        let mut result = Vec::new();
        let mut stack = vec![Visit::Enter(root)];
        while let Some(visit) = stack.pop() {
            let id = match visit {
                Visit::Space => {
                    result.push(u16::from(b' '));
                    continue;
                }
                Visit::Exit(id, block) => {
                    result.extend(pseudo_text(doc, id, PseudoElement::After).encode_utf16());
                    if block {
                        result.push(u16::from(b' '));
                    }
                    continue;
                }
                Visit::Enter(id) => id,
            };
            if Some(id) == skip || !include_hidden && excluded(doc, id) {
                continue;
            }
            if doc.is_text(id) {
                if include_hidden || !doc.flat_parent(id).is_some_and(|n| self.hidden(n)) {
                    result.extend_from_slice(doc.text(id).unwrap_or_default());
                }
                continue;
            }
            if id != root {
                let replacement = doc
                    .attribute_str(id, "aria-label")
                    .filter(|s| !s.trim().is_empty())
                    .map(str::to_owned)
                    .or_else(|| match doc.html_element(id) {
                        Some("img") => doc.attribute_str(id, "alt").map(str::to_owned),
                        Some("input" | "textarea" | "select") => self.embedded_value(id),
                        _ if doc.is_svg_root(id) => self.svg_text(id, "title"),
                        Some("br") => Some(" ".into()),
                        _ => None,
                    });
                if let Some(s) = replacement {
                    result.push(u16::from(b' '));
                    result.extend(s.encode_utf16());
                    result.push(u16::from(b' '));
                    continue;
                }
            }
            let block = doc
                .computed_style(id)
                .is_some_and(|c| c.get_display().outside() == DisplayOutside::Block);
            if block {
                result.push(u16::from(b' '));
            }
            result.extend(pseudo_text(doc, id, PseudoElement::Before).encode_utf16());
            stack.push(Visit::Exit(id, block));
            let children = doc.flat_children(id);
            if let Some(owned) = self.owned.get(&id) {
                // Inline text still shares its original formatting context after reparenting.
                for (i, &child) in owned.iter().enumerate().rev() {
                    stack.push(Visit::Enter(child));
                    let previous = if i > 0 { owned[i - 1] } else { id };
                    if self.inline_context(previous) != self.inline_context(child) {
                        stack.push(Visit::Space);
                    }
                }
            }
            stack.extend(
                children
                    .iter()
                    .rev()
                    .filter(|c| !self.transferred.contains(c))
                    .map(|&c| Visit::Enter(c)),
            );
        }
        normalize(&String::from_utf16_lossy(&result))
    }

    pub fn name(&self, id: NodeId, role: Role) -> (String, bool) {
        let doc = self.doc;
        let attr = |name| doc.attribute_str(id, name);
        let refs = self.targets(id, "aria-labelledby");
        if !refs.is_empty() {
            return (
                normalize(
                    &refs
                        .iter()
                        .map(|&n| self.reference(id, n))
                        .collect::<Vec<_>>()
                        .join(" "),
                ),
                false,
            );
        }
        if let Some(v) = attr("aria-label").filter(|v| !v.trim().is_empty()) {
            return (normalize(v), false);
        }
        if let Some(labels) = self.labels.get(&id) {
            let label = normalize(
                &labels
                    .iter()
                    .map(|&n| self.contents(n, Some(id), self.hidden(n)))
                    .collect::<Vec<_>>()
                    .join(" "),
            );
            if !label.is_empty() {
                return (label, false);
            }
        }
        let native = match doc.html_element(id) {
            _ if doc.is_svg_root(id) => self.svg_text(id, "title"),
            Some("option") => attr("label").map(str::to_owned),
            Some("img" | "area") => attr("alt").map(str::to_owned),
            Some("input") => match attr("type")
                .unwrap_or_default()
                .to_ascii_lowercase()
                .as_str()
            {
                "image" => attr("alt").map(str::to_owned),
                "button" | "reset" | "submit" => Some(
                    doc.live_value(id)
                        .map(String::from_utf16_lossy)
                        .or_else(|| attr("value").map(str::to_owned))
                        .unwrap_or_else(|| {
                            match attr("type") {
                                Some("submit") => "Submit",
                                Some("reset") => "Reset",
                                _ => "",
                            }
                            .into()
                        }),
                ),
                _ => None,
            },
            Some(tag @ ("fieldset" | "table" | "figure")) => {
                let child = match tag {
                    "fieldset" => "legend",
                    "table" => "caption",
                    _ => "figcaption",
                };
                doc.children(id)
                    .unwrap_or_default()
                    .iter()
                    .find(|&&n| doc.html_element(n) == Some(child))
                    .map(|&n| self.contents(n, None, false))
            }
            _ => None,
        };
        if let Some(v) = native {
            return (normalize(&v), false);
        }
        if roles::name_from_content(role) {
            let v = self.contents(id, None, false);
            if !v.is_empty() {
                return (v, false);
            }
        }
        if let Some(title) = attr("title").filter(|v| !v.is_empty()) {
            return (normalize(title), true);
        }
        let placeholder = if matches!(doc.html_element(id), Some("input" | "textarea")) {
            attr("placeholder")
        } else {
            None
        };
        (normalize(placeholder.unwrap_or_default()), false)
    }

    pub fn description(&self, id: NodeId, used_title: bool) -> String {
        let refs = self.targets(id, "aria-describedby");
        if !refs.is_empty() {
            return normalize(
                &refs
                    .iter()
                    .map(|&n| self.reference(id, n))
                    .collect::<Vec<_>>()
                    .join(" "),
            );
        }
        let attr = |name| self.doc.attribute_str(id, name);
        if attr("aria-description").is_none()
            && self.doc.is_svg_root(id)
            && let Some(desc) = self.svg_text(id, "desc")
        {
            return normalize(&desc);
        }
        normalize(
            attr("aria-description")
                .or_else(|| if used_title { None } else { attr("title") })
                .unwrap_or_default(),
        )
    }
}

fn raw_text(doc: &Document, id: NodeId) -> String {
    let mut out = Vec::new();
    let mut stack = vec![id];
    while let Some(id) = stack.pop() {
        if doc.is_text(id) {
            out.extend_from_slice(doc.text(id).unwrap_or_default());
        } else {
            stack.extend(doc.children(id).unwrap_or_default().iter().rev().copied());
        }
    }
    String::from_utf16_lossy(&out)
}

pub(crate) fn control_value(doc: &Document, id: NodeId) -> String {
    let value = doc
        .live_value(id)
        .map(String::from_utf16_lossy)
        .unwrap_or_else(|| {
            if doc.html_element(id) == Some("textarea") {
                raw_text(doc, id)
            } else {
                doc.attribute_str(id, "value")
                    .unwrap_or_default()
                    .to_owned()
            }
        });
    if doc
        .attribute_str(id, "type")
        .is_some_and(|v| v.eq_ignore_ascii_case("password"))
    {
        "•".repeat(value.encode_utf16().count())
    } else {
        value
    }
}
