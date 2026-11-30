// SPDX-License-Identifier: MIT
//! The CSS half of the support table (`docs/support.md`): every property
//! Stylo's Servo build knows, classified by the tables the dev-build warnings
//! use, the at-rules Stylo keeps and the selectors it drops. The committed
//! `support_table.json` must match; the page generator in
//! `tests/support-table` renders it.
//!
//! After changing what layout, paint or Stylo support, run
//! `SQUARK_UPDATE_GOLDEN=1 cargo test -p squark-style --test support_table`
//! and then `npm run generate --workspace @strange-quark/support-table`.

use std::path::Path;

use serde_json::{Value, json};
use squark_style::support::{
    AtRuleSupport, Gap, PropertyKind, PropertySupport, Support, Values, at_rules, properties,
};
use squark_style::{Consumer, support::DROPPED_SELECTORS, support::GAPS};

fn consumer(consumer: Consumer) -> &'static str {
    match consumer {
        Consumer::Style => "style",
        Consumer::Layout => "layout",
        Consumer::Paint => "paint",
    }
}

/// A JSON object with its fields in the order given, whatever map order
/// serde_json was built with.
fn object(fields: &[(&str, String)]) -> String {
    let fields: Vec<String> = fields
        .iter()
        .map(|(key, value)| format!("{}:{value}", json!(key)))
        .collect();
    format!("{{{}}}", fields.join(","))
}

fn gap(gap: &Gap) -> String {
    let (rule, values): (&str, &[&str]) = match gap.values {
        Values::All => ("all", &[]),
        Values::Keywords(values) => ("keywords", values),
        Values::Except(values) => ("except", values),
        Values::Containing(values) => ("containing", values),
    };
    object(&[
        ("consumer", json!(consumer(gap.consumer)).to_string()),
        ("values", json!(rule).to_string()),
        ("list", json!(values).to_string()),
    ])
}

fn property(property: &PropertySupport) -> String {
    let mut fields = vec![("name", json!(property.name).to_string())];
    match property.kind {
        PropertyKind::Longhand => fields.push(("kind", json!("longhand").to_string())),
        PropertyKind::Shorthand => fields.push(("kind", json!("shorthand").to_string())),
        PropertyKind::Alias(of) => {
            fields.push(("kind", json!("alias").to_string()));
            fields.push(("of", json!(of).to_string()));
        }
    }
    match &property.support {
        Support::Supported => fields.push(("support", json!("supported").to_string())),
        Support::Exceptions(gaps) => {
            fields.push(("support", json!("exceptions").to_string()));
            let gaps: Vec<String> = gaps.iter().map(gap).collect();
            fields.push(("gaps", format!("[{}]", gaps.join(","))));
        }
        Support::Ignored(by) => {
            fields.push(("support", json!("ignored").to_string()));
            fields.push(("by", json!(consumer(*by)).to_string()));
        }
        Support::Dropped => fields.push(("support", json!("dropped").to_string())),
    }
    if !property.no_ops.is_empty() {
        fields.push(("noOps", json!(property.no_ops).to_string()));
    }
    fields.push(("cssSupports", json!(property.css_supports).to_string()));
    object(&fields)
}

fn at_rule(rule: &AtRuleSupport) -> String {
    object(&[
        ("name", json!(rule.name).to_string()),
        ("kept", json!(rule.kept).to_string()),
        ("example", json!(rule.example).to_string()),
    ])
}

/// One entry per line, so a change to one property is a one-line diff.
fn lines(entries: impl IntoIterator<Item = String>) -> String {
    let entries: Vec<String> = entries
        .into_iter()
        .map(|entry| format!("    {entry}"))
        .collect();
    format!("[\n{}\n  ]", entries.join(",\n"))
}

fn table() -> String {
    let properties = properties();
    let known: Vec<&str> = properties.iter().map(|property| property.name).collect();
    // Names the warnings judge that Stylo's Servo build never parses.
    let mut unknown: Vec<&str> = GAPS
        .iter()
        .flat_map(|gap| gap.properties.iter().copied())
        .filter(|name| !known.contains(name))
        .collect();
    unknown.sort_unstable();
    unknown.dedup();
    format!(
        "{{\n  \"properties\": {},\n  \"atRules\": {},\n  \"droppedSelectors\": {},\n  \"unknownGapProperties\": {}\n}}\n",
        lines(properties.iter().map(property)),
        lines(at_rules().iter().map(at_rule)),
        json!(DROPPED_SELECTORS),
        json!(unknown),
    )
}

#[test]
fn committed_table_matches_the_code() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support_table.json");
    let actual = table();
    if std::env::var_os("SQUARK_UPDATE_GOLDEN").is_some() {
        std::fs::write(&path, &actual).expect("write the support table");
        return;
    }
    let expected = std::fs::read_to_string(&path).unwrap_or_default();
    assert!(
        actual == expected.replace("\r\n", "\n"),
        "{} is out of date with the CSS support code. Run \
         `SQUARK_UPDATE_GOLDEN=1 cargo test -p squark-style --test support_table`, then \
         `npm run generate --workspace @strange-quark/support-table`, and commit both.",
        path.display()
    );
}

#[test]
fn table_is_valid_json() {
    let table: Value = serde_json::from_str(&table()).expect("valid JSON");
    let properties = table["properties"].as_array().expect("properties");
    let support = |name: &str| {
        properties
            .iter()
            .find(|property| property["name"] == name)
            .unwrap_or_else(|| panic!("{name} is listed"))
            .clone()
    };
    assert_eq!(support("color")["support"], "supported");
    assert_eq!(support("float")["support"], "ignored");
    assert_eq!(support("float")["by"], "layout");
    // CSS.supports and @supports say no to what layout or paint ignores.
    assert_eq!(support("float")["cssSupports"], false);
    assert_eq!(support("color")["cssSupports"], true);
    assert_eq!(support("mask-image")["support"], "dropped");
    assert_eq!(support("mask-image")["cssSupports"], false);
    let display = support("display");
    assert_eq!(display["support"], "exceptions");
    assert_eq!(display["gaps"][0]["values"], "keywords");
    assert_eq!(display["gaps"][0]["list"][0], "table-caption");
    assert_eq!(display["gaps"][0]["consumer"], "layout");
    assert_eq!(display["cssSupports"], true);
}
