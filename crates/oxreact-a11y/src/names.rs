// SPDX-License-Identifier: MIT
//! Name and description sources share ID lookup, but have different precedence.

use std::collections::BTreeMap;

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
    pub title: String,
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

impl<'a> Names<'a> {
    pub fn index(doc: &'a Document, mut visit: impl FnMut(NodeId)) -> Self {
        let mut index = Self {
            doc,
            ids: BTreeMap::new(),
            labels: BTreeMap::new(),
            title: String::new(),
        };
        let mut labels = Vec::new();
        let mut stack = vec![(doc.root(), doc.root())];
        while let Some((id, scope)) = stack.pop() {
            visit(id);
            if let Some(value) = doc.attribute_str(id, "id").filter(|s| !s.is_empty()) {
                index
                    .ids
                    .entry(scope)
                    .or_default()
                    .entry(value)
                    .or_insert(id);
            }
            match doc.html_element(id) {
                Some("label") => labels.push(id),
                Some("title") if scope == doc.root() && index.title.is_empty() => {
                    index.title = normalize(&raw_text(doc, id))
                }
                _ => {}
            }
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
        index
    }

    fn by_id(&self, owner: NodeId, id: &str) -> Option<NodeId> {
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
    fn reference(&self, id: NodeId) -> String {
        let doc = self.doc;
        if let Some(label) = doc
            .attribute_str(id, "aria-label")
            .filter(|v| !v.trim().is_empty())
        {
            return normalize(label);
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

    fn contents(&self, root: NodeId, skip: Option<NodeId>, include_hidden: bool) -> String {
        enum Visit {
            Enter(NodeId),
            Exit(NodeId, bool),
        }
        let doc = self.doc;
        let mut result = String::new();
        let mut stack = vec![Visit::Enter(root)];
        while let Some(visit) = stack.pop() {
            let id = match visit {
                Visit::Exit(id, block) => {
                    result.push_str(&pseudo_text(doc, id, PseudoElement::After));
                    if block {
                        result.push(' ');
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
                    result.push_str(&String::from_utf16_lossy(doc.text(id).unwrap_or_default()));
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
                        Some("input" | "textarea") => Some(control_value(doc, id)),
                        Some("br") => Some(" ".into()),
                        _ => None,
                    });
                if let Some(s) = replacement {
                    result.push(' ');
                    result.push_str(&s);
                    result.push(' ');
                    continue;
                }
            }
            let block = doc
                .computed_style(id)
                .is_some_and(|c| c.get_display().outside() == DisplayOutside::Block);
            if block {
                result.push(' ');
            }
            result.push_str(&pseudo_text(doc, id, PseudoElement::Before));
            stack.push(Visit::Exit(id, block));
            stack.extend(doc.flat_children(id).iter().rev().map(|&c| Visit::Enter(c)));
        }
        normalize(&result)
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
                        .map(|&n| self.reference(n))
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
                    .map(|&n| self.reference(n))
                    .collect::<Vec<_>>()
                    .join(" "),
            );
        }
        let attr = |name| self.doc.attribute_str(id, name);
        normalize(
            attr("aria-description")
                .or_else(|| if used_title { None } else { attr("title") })
                .unwrap_or_default(),
        )
    }
}

fn raw_text(doc: &Document, id: NodeId) -> String {
    let mut out = String::new();
    let mut stack = vec![id];
    while let Some(id) = stack.pop() {
        if doc.is_text(id) {
            out.push_str(&String::from_utf16_lossy(doc.text(id).unwrap_or_default()));
        } else {
            stack.extend(doc.children(id).unwrap_or_default().iter().rev().copied());
        }
    }
    out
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
