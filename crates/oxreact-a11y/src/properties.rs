// SPDX-License-Identifier: MIT

use oxreact_mirror::Document;
use oxreact_types::{
    NodeId,
    a11y::accesskit::{Action, Invalid, Live, Node, Role},
    journal::ElementState,
};

use crate::{attr_true, names::control_value};

pub fn apply(doc: &Document, id: NodeId, node: &mut Node) {
    let attr = |name| doc.attribute_str(id, name);
    let role = node.role();
    let tag = doc.html_element(id);
    let number = |name| {
        attr(name)
            .and_then(|v| v.parse::<f64>().ok())
            .filter(|v| v.is_finite())
    };
    let integer = |name| {
        attr(name)
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|&v| v > 0)
    };
    if let Some(s) = attr("aria-roledescription") {
        node.set_role_description(s);
    }
    if let Some(s) = attr("lang").filter(|v| !v.is_empty()) {
        node.set_language(s);
    }
    if let Some(v) =
        attr("aria-invalid").filter(|v| !v.is_empty() && !v.eq_ignore_ascii_case("false"))
    {
        node.set_invalid(match v {
            "grammar" => Invalid::Grammar,
            "spelling" => Invalid::Spelling,
            _ => Invalid::True,
        });
    } else if attr("aria-invalid").is_none()
        && doc.control_state(id).bits() & ElementState::INVALID.bits() != 0
    {
        node.set_invalid(Invalid::True);
    }
    let live = match attr("aria-live") {
        Some("polite") => Some(Live::Polite),
        Some("assertive") => Some(Live::Assertive),
        Some("off") => Some(Live::Off),
        _ => match role {
            Role::Status | Role::Log => Some(Live::Polite),
            Role::Alert => Some(Live::Assertive),
            _ => None,
        },
    };
    if let Some(live) = live {
        node.set_live(live);
    }
    if attr("aria-atomic").map_or(matches!(role, Role::Status | Role::Alert), |v| v == "true") {
        node.set_live_atomic();
    }
    if attr_true(doc, id, "aria-busy") {
        node.set_busy();
    }
    if attr_true(doc, id, "aria-multiselectable")
        || tag == Some("select") && attr("multiple").is_some()
    {
        node.set_multiselectable();
    }
    if role != Role::Heading
        && let Some(level) = integer("aria-level")
    {
        node.set_level(level - 1);
    }
    for (name, setter) in [
        ("aria-rowcount", Node::set_row_count as fn(&mut Node, usize)),
        ("aria-colcount", Node::set_column_count),
    ] {
        if let Some(value) = integer(name) {
            setter(node, value);
        }
    }
    if let Some(value) = integer("aria-rowindex") {
        node.set_row_index(value - 1);
    }
    if let Some(value) = integer("aria-colindex") {
        node.set_column_index(value - 1);
    }
    if let Some(value) = integer("aria-rowspan").or_else(|| integer("rowspan")) {
        node.set_row_span(value);
    }
    if let Some(value) = integer("aria-colspan").or_else(|| integer("colspan")) {
        node.set_column_span(value);
    }
    if let Some(value) = integer("aria-posinset") {
        node.set_position_in_set(value - 1);
    }
    if matches!(
        role,
        Role::Slider | Role::SpinButton | Role::ProgressIndicator | Role::Meter
    ) {
        let range = tag == Some("input") && role == Role::Slider;
        let min = number("aria-valuemin")
            .or_else(|| number("min"))
            .or(range.then_some(0.));
        let max = number("aria-valuemax")
            .or_else(|| number("max"))
            .or(range.then_some(100.));
        if let Some(n) = min {
            node.set_min_numeric_value(n);
        }
        if let Some(n) = max {
            node.set_max_numeric_value(n);
        }
        let value = number("aria-valuenow")
            .or_else(|| control_value(doc, id).parse().ok())
            .filter(|n| n.is_finite())
            .or_else(|| {
                range.then(|| {
                    let min = min.unwrap_or(0.);
                    min + (max.unwrap_or(100.) - min).max(0.) / 2.
                })
            });
        if let Some(mut n) = value {
            if range {
                n = n.min(max.unwrap_or(100.)).max(min.unwrap_or(0.));
            }
            node.set_numeric_value(n);
        }
        if let Some(v) = attr("aria-valuetext") {
            node.set_value(v);
        }
        if let Some(n) = number("step").filter(|n| *n > 0.) {
            node.set_numeric_value_step(n);
        }
        if !node.is_disabled()
            && !node.is_read_only()
            && matches!(role, Role::Slider | Role::SpinButton)
        {
            node.add_action(Action::Increment);
            node.add_action(Action::Decrement);
            if tag == Some("input") && matches!(attr("type"), Some("range" | "number")) {
                node.add_action(Action::SetValue);
            }
        }
    }
}

/// ARIA relevant inherits until shadowed. Keep the nearest explicit value
/// even outside a live region so a descendant live root can inherit it.
#[derive(Clone, Copy, Default)]
pub(crate) struct LiveContext<'a> {
    relevant: Option<&'a str>,
    live: bool,
}

impl<'a> LiveContext<'a> {
    pub fn child(self, doc: &'a Document, id: NodeId, role: Role) -> Self {
        let live = match doc.attribute_str(id, "aria-live") {
            Some("off") => false,
            Some("polite" | "assertive") => true,
            _ => self.live || matches!(role, Role::Status | Role::Alert | Role::Log),
        };
        Self {
            relevant: doc.attribute_str(id, "aria-relevant").or(self.relevant),
            live,
        }
    }

    pub fn relevant(self) -> Option<&'a str> {
        self.live
            .then_some(self.relevant.unwrap_or("additions text"))
    }
}
